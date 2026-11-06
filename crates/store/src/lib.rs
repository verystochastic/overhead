//! SurrealDB storage for aircraft, passes and positions.
//!
//! Tables:
//! - `aircraft:<hex>`: one row per airframe, holding the latest known metadata
//! - `pass:<id>`: one row per visit, linked to its aircraft
//! - `position`: every deduplicated position report, linked to its pass
//!
//! All times are stored as SurrealDB `datetime`, so time-window queries are indexed
//! comparisons rather than string tricks.

use adsb::{Aircraft, Snapshot};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use surrealdb::engine::remote::ws::{Client, Ws};
use surrealdb::opt::auth::Root;
use surrealdb::Surreal;
use track::{Pass, Update};

pub struct Store {
    db: Surreal<Client>,
}

const SCHEMA: &str = "
DEFINE TABLE OVERWRITE aircraft SCHEMAFULL;
DEFINE FIELD OVERWRITE hex            ON aircraft TYPE string;
-- Metadata keeps the latest non-empty value; a sparse report never erases what we knew.
DEFINE FIELD OVERWRITE registration   ON aircraft TYPE option<string> VALUE $value ?? $before;
DEFINE FIELD OVERWRITE type_code      ON aircraft TYPE option<string> VALUE $value ?? $before;
DEFINE FIELD OVERWRITE description    ON aircraft TYPE option<string> VALUE $value ?? $before;
DEFINE FIELD OVERWRITE owner_operator ON aircraft TYPE option<string> VALUE $value ?? $before;
DEFINE FIELD OVERWRITE year           ON aircraft TYPE option<string> VALUE $value ?? $before;
DEFINE FIELD OVERWRITE category       ON aircraft TYPE option<string> VALUE $value ?? $before;
DEFINE FIELD OVERWRITE flags          ON aircraft TYPE int;
DEFINE FIELD OVERWRITE military       ON aircraft TYPE bool;
DEFINE FIELD OVERWRITE privacy        ON aircraft TYPE bool;
DEFINE FIELD OVERWRITE first_seen     ON aircraft TYPE datetime VALUE $before ?? $value;
DEFINE FIELD OVERWRITE last_seen      ON aircraft TYPE datetime;
DEFINE INDEX OVERWRITE aircraft_registration ON aircraft FIELDS registration;
DEFINE INDEX OVERWRITE aircraft_last_seen    ON aircraft FIELDS last_seen;

DEFINE TABLE OVERWRITE pass SCHEMAFULL;
DEFINE FIELD OVERWRITE aircraft       ON pass TYPE record<aircraft>;
DEFINE FIELD OVERWRITE hex            ON pass TYPE string;
DEFINE FIELD OVERWRITE first_seen     ON pass TYPE datetime;
DEFINE FIELD OVERWRITE last_seen      ON pass TYPE datetime;
DEFINE FIELD OVERWRITE callsigns      ON pass TYPE array<string>;
DEFINE FIELD OVERWRITE squawks        ON pass TYPE array<string>;
DEFINE FIELD OVERWRITE closest_nm     ON pass TYPE option<float>;
DEFINE FIELD OVERWRITE min_alt_ft     ON pass TYPE option<int>;
DEFINE FIELD OVERWRITE max_alt_ft     ON pass TYPE option<int>;
DEFINE FIELD OVERWRITE seen_on_ground ON pass TYPE bool;
DEFINE FIELD OVERWRITE emergency      ON pass TYPE bool;
DEFINE FIELD OVERWRITE positions      ON pass TYPE int;
DEFINE FIELD OVERWRITE closed         ON pass TYPE bool;
DEFINE INDEX OVERWRITE pass_first_seen ON pass FIELDS first_seen;
DEFINE INDEX OVERWRITE pass_hex        ON pass FIELDS hex;

DEFINE TABLE OVERWRITE position SCHEMAFULL;
DEFINE FIELD OVERWRITE pass           ON position TYPE record<pass>;
DEFINE FIELD OVERWRITE hex            ON position TYPE string;
DEFINE FIELD OVERWRITE at             ON position TYPE datetime;
DEFINE FIELD OVERWRITE lat            ON position TYPE float;
DEFINE FIELD OVERWRITE lon            ON position TYPE float;
DEFINE FIELD OVERWRITE alt_ft         ON position TYPE option<int>;
DEFINE FIELD OVERWRITE on_ground      ON position TYPE bool;
DEFINE FIELD OVERWRITE gs_kt          ON position TYPE option<float>;
DEFINE FIELD OVERWRITE track_deg      ON position TYPE option<float>;
DEFINE FIELD OVERWRITE baro_rate_fpm  ON position TYPE option<int>;
DEFINE FIELD OVERWRITE squawk         ON position TYPE option<string>;
DEFINE FIELD OVERWRITE callsign       ON position TYPE option<string>;
DEFINE FIELD OVERWRITE distance_nm    ON position TYPE option<float>;
DEFINE INDEX OVERWRITE position_at    ON position FIELDS at;
DEFINE INDEX OVERWRITE position_pass  ON position FIELDS pass;
";

// One round trip per snapshot. Datetimes travel as RFC 3339 strings and are cast here,
// because a field's type check runs before any VALUE clause could convert them.
const RECORD: &str = "
FOR $a IN $aircraft {
    UPSERT type::record('aircraft', $a.key) SET
        hex = $a.hex, registration = $a.registration, type_code = $a.type_code,
        description = $a.description, owner_operator = $a.owner_operator, year = $a.year,
        category = $a.category, flags = $a.flags, military = $a.military, privacy = $a.privacy,
        first_seen = <datetime>$a.seen, last_seen = <datetime>$a.seen;
};
FOR $p IN $passes {
    UPSERT type::record('pass', $p.id) CONTENT {
        aircraft: type::record('aircraft', $p.aircraft_key), hex: $p.hex,
        first_seen: <datetime>$p.first_seen, last_seen: <datetime>$p.last_seen,
        callsigns: $p.callsigns, squawks: $p.squawks, closest_nm: $p.closest_nm,
        min_alt_ft: $p.min_alt_ft, max_alt_ft: $p.max_alt_ft, seen_on_ground: $p.seen_on_ground,
        emergency: $p.emergency, positions: $p.positions, closed: $p.closed,
    };
};
FOR $q IN $positions {
    CREATE position CONTENT {
        pass: type::record('pass', $q.pass_id), hex: $q.hex, at: <datetime>$q.at,
        lat: $q.lat, lon: $q.lon, alt_ft: $q.alt_ft, on_ground: $q.on_ground, gs_kt: $q.gs_kt,
        track_deg: $q.track_deg, baro_rate_fpm: $q.baro_rate_fpm, squawk: $q.squawk,
        callsign: $q.callsign, distance_nm: $q.distance_nm,
    };
};
";

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct Stats {
    pub aircraft: u64,
    pub passes: u64,
    pub positions: u64,
    pub first_position: Option<String>,
    pub last_position: Option<String>,
}

/// A pass joined with its aircraft, with owner details removed where privacy was requested.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct PassSummary {
    pub id: String,
    pub hex: String,
    pub registration: Option<String>,
    pub type_code: Option<String>,
    pub description: Option<String>,
    /// Emitter category, e.g. `A3` (large) or `A7` (rotorcraft).
    pub category: Option<String>,
    /// `None` when the owner opted out of public tracking (FAA LADD/PIA).
    pub owner_operator: Option<String>,
    pub military: bool,
    pub privacy: bool,
    pub first_seen: String,
    pub last_seen: String,
    pub duration_secs: i64,
    /// False while the aircraft is still in range.
    pub closed: bool,
    pub callsigns: Vec<String>,
    pub squawks: Vec<String>,
    pub seen_on_ground: bool,
    pub closest_nm: Option<f64>,
    pub min_alt_ft: Option<i64>,
    pub max_alt_ft: Option<i64>,
    pub emergency: bool,
    pub positions: u64,
}

/// One airframe and what is known about it.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct AircraftProfile {
    pub hex: String,
    pub registration: Option<String>,
    pub type_code: Option<String>,
    pub description: Option<String>,
    /// `None` when the owner opted out of public tracking (FAA LADD/PIA).
    pub owner_operator: Option<String>,
    pub year: Option<String>,
    pub category: Option<String>,
    pub military: bool,
    pub privacy: bool,
    pub first_seen: String,
    pub last_seen: String,
    /// Total passes ever recorded.
    pub passes: u64,
    pub recent_passes: Vec<PassSummary>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct TrackPoint {
    pub at: String,
    pub lat: f64,
    pub lon: f64,
    pub alt_ft: Option<i64>,
    pub on_ground: bool,
    pub gs_kt: Option<f64>,
    pub track_deg: Option<f64>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct Visitor {
    pub hex: String,
    pub registration: Option<String>,
    pub type_code: Option<String>,
    pub description: Option<String>,
    pub owner_operator: Option<String>,
    pub military: bool,
    pub passes: u64,
    pub last_seen: String,
}

impl Store {
    pub async fn connect(url: &str, user: &str, pass: &str, ns: &str, db: &str) -> Result<Self> {
        let conn = Surreal::new::<Ws>(url)
            .await
            .with_context(|| format!("could not connect to SurrealDB at {url}"))?;
        conn.signin(Root {
            username: user.to_string(),
            password: pass.to_string(),
        })
        .await?;
        conn.use_ns(ns).use_db(db).await?;
        Ok(Self { db: conn })
    }

    pub async fn setup(&self) -> Result<()> {
        self.db
            .query(SCHEMA)
            .await?
            .check()
            .context("applying schema")?;
        Ok(())
    }

    /// Store everything one snapshot changed. `closed` passes are written with
    /// `closed = true`; still-open passes are rewritten with their latest state.
    pub async fn record(&self, snap: &Snapshot, update: &Update) -> Result<()> {
        if update.positions.is_empty() && update.closed.is_empty() {
            return Ok(());
        }
        let active_hexes: std::collections::HashSet<&str> =
            update.active.iter().map(|p| p.hex.as_str()).collect();
        let aircraft: Vec<Value> = snap
            .aircraft
            .iter()
            .filter(|a| active_hexes.contains(a.hex.as_str()))
            .map(|a| aircraft_row(a, snap.at))
            .collect();
        let passes: Vec<Value> = update
            .active
            .iter()
            .map(|p| pass_row(p, false))
            .chain(update.closed.iter().map(|p| pass_row(p, true)))
            .collect();
        let positions: Vec<Value> = update
            .positions
            .iter()
            .map(|p| strip_nulls(serde_json::to_value(p).expect("position serialises")))
            .collect();

        self.db
            .query(RECORD)
            .bind(("aircraft", Value::Array(aircraft)))
            .bind(("passes", Value::Array(passes)))
            .bind(("positions", Value::Array(positions)))
            .await?
            .check()
            .context("recording snapshot")?;
        Ok(())
    }

    /// Mark passes closed, e.g. on shutdown.
    pub async fn close_passes(&self, passes: &[Pass]) -> Result<()> {
        let rows: Vec<Value> = passes.iter().map(|p| pass_row(p, true)).collect();
        self.db
            .query("FOR $p IN $passes { UPDATE type::record('pass', $p.id) SET closed = true; };")
            .bind(("passes", Value::Array(rows)))
            .await?
            .check()?;
        Ok(())
    }

    pub async fn stats(&self) -> Result<Stats> {
        let mut res = self
            .db
            .query(
                "RETURN {
                    aircraft: count(SELECT VALUE id FROM aircraft),
                    passes: count(SELECT VALUE id FROM pass),
                    positions: count(SELECT VALUE id FROM position),
                    first_position: <string>(SELECT VALUE at FROM position ORDER BY at ASC LIMIT 1)[0],
                    last_position: <string>(SELECT VALUE at FROM position ORDER BY at DESC LIMIT 1)[0],
                };",
            )
            .await?;
        let v: Option<Value> = res.take(0)?;
        let v = v.unwrap_or_default();
        let time = |k: &str| v[k].as_str().filter(|s| *s != "NONE").map(str::to_string);
        Ok(Stats {
            aircraft: v["aircraft"].as_u64().unwrap_or(0),
            passes: v["passes"].as_u64().unwrap_or(0),
            positions: v["positions"].as_u64().unwrap_or(0),
            first_position: time("first_position"),
            last_position: time("last_position"),
        })
    }

    /// Passes that started at or after `since`, newest first. With `within_nm`, only
    /// passes whose closest approach was at most that far from the receiver.
    pub async fn passes_since(
        &self,
        since: DateTime<Utc>,
        within_nm: Option<f64>,
        limit: usize,
    ) -> Result<Vec<PassSummary>> {
        let condition = if within_nm.is_some() {
            "first_seen >= <datetime>$since AND closest_nm <= $within"
        } else {
            "first_seen >= <datetime>$since"
        };
        self.passes_where(condition, since, None, within_nm, limit).await
    }

    /// The airframe matching a tail number (case-insensitive) or ICAO hex, with its
    /// most recent passes.
    pub async fn aircraft_profile(
        &self,
        id: &str,
        recent: usize,
    ) -> Result<Option<AircraftProfile>> {
        let mut res = self
            .db
            .query(
                "SELECT hex, registration, type_code, description, owner_operator, year,
                        category, military, privacy,
                        <string>first_seen AS first_seen, <string>last_seen AS last_seen,
                        count(SELECT VALUE id FROM pass WHERE aircraft = $parent.id) AS passes
                 FROM aircraft
                 WHERE registration = string::uppercase($id) OR hex = string::lowercase($id)
                 LIMIT 1",
            )
            .bind(("id", id.trim().to_string()))
            .await?;
        let rows: Vec<Value> = res.take(0)?;
        let Some(v) = rows.first() else {
            return Ok(None);
        };
        let s = |k: &str| v[k].as_str().map(str::to_string);
        let privacy = v["privacy"].as_bool().unwrap_or(false);
        let hex = s("hex").context("aircraft row without hex")?;
        let recent_passes = self
            .passes_where("hex = $hex", DateTime::<Utc>::MIN_UTC, Some(&hex), None, recent)
            .await?;
        Ok(Some(AircraftProfile {
            hex,
            registration: s("registration"),
            type_code: s("type_code"),
            description: s("description"),
            owner_operator: if privacy { None } else { s("owner_operator") },
            year: s("year"),
            category: s("category"),
            military: v["military"].as_bool().unwrap_or(false),
            privacy,
            first_seen: s("first_seen").unwrap_or_default(),
            last_seen: s("last_seen").unwrap_or_default(),
            passes: v["passes"].as_u64().unwrap_or(0),
            recent_passes,
        }))
    }

    /// The positions of one pass in time order, evenly thinned to at most `max_points`
    /// so long passes don't flood a caller. The first and last points are always kept.
    pub async fn pass_track(&self, pass_id: &str, max_points: usize) -> Result<Vec<TrackPoint>> {
        let mut res = self
            .db
            .query(
                "SELECT <string>at AS at, lat, lon, alt_ft, on_ground, gs_kt, track_deg
                 FROM position WHERE pass = type::record('pass', $id) ORDER BY at ASC",
            )
            .bind(("id", pass_id.to_string()))
            .await?;
        let rows: Vec<Value> = res.take(0)?;
        let points: Vec<TrackPoint> = rows
            .iter()
            .filter_map(|v| {
                Some(TrackPoint {
                    at: v["at"].as_str()?.to_string(),
                    lat: v["lat"].as_f64()?,
                    lon: v["lon"].as_f64()?,
                    alt_ft: v["alt_ft"].as_i64(),
                    on_ground: v["on_ground"].as_bool().unwrap_or(false),
                    gs_kt: v["gs_kt"].as_f64(),
                    track_deg: v["track_deg"].as_f64(),
                })
            })
            .collect();
        Ok(thin(points, max_points))
    }

    /// Aircraft with the most passes since `since`, most frequent first. With
    /// `within_nm`, only passes that came at most that close count.
    pub async fn frequent_visitors(
        &self,
        since: DateTime<Utc>,
        within_nm: Option<f64>,
        limit: usize,
    ) -> Result<Vec<Visitor>> {
        let distance = if within_nm.is_some() { " AND closest_nm <= $within" } else { "" };
        let mut res = self
            .db
            .query(format!(
                "SELECT hex, count() AS passes, <string>time::max(last_seen) AS last_seen
                 FROM pass WHERE first_seen >= <datetime>$since{distance} GROUP BY hex;"
            ))
            .bind(("since", since.to_rfc3339()))
            .bind(("within", within_nm.unwrap_or_default()))
            .await?;
        let rows: Vec<Value> = res.take(0)?;
        let mut counts: Vec<(String, u64, String)> = rows
            .iter()
            .filter_map(|v| {
                Some((
                    v["hex"].as_str()?.to_string(),
                    v["passes"].as_u64()?,
                    v["last_seen"].as_str().unwrap_or_default().to_string(),
                ))
            })
            .collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
        counts.truncate(limit);

        let mut visitors = Vec::with_capacity(counts.len());
        for (hex, passes, last_seen) in counts {
            let profile = self.aircraft_profile(&hex, 0).await?;
            visitors.push(Visitor {
                registration: profile.as_ref().and_then(|p| p.registration.clone()),
                type_code: profile.as_ref().and_then(|p| p.type_code.clone()),
                description: profile.as_ref().and_then(|p| p.description.clone()),
                owner_operator: profile.as_ref().and_then(|p| p.owner_operator.clone()),
                military: profile.as_ref().is_some_and(|p| p.military),
                hex,
                passes,
                last_seen,
            });
        }
        Ok(visitors)
    }

    async fn passes_where(
        &self,
        condition: &str,
        since: DateTime<Utc>,
        hex: Option<&str>,
        within_nm: Option<f64>,
        limit: usize,
    ) -> Result<Vec<PassSummary>> {
        let query = format!(
            "SELECT meta::id(id) AS id, hex, <string>first_seen AS first_seen,
                    <string>last_seen AS last_seen, callsigns, squawks, closest_nm, min_alt_ft,
                    max_alt_ft, seen_on_ground, emergency, positions, closed,
                    aircraft.registration AS registration, aircraft.type_code AS type_code,
                    aircraft.description AS description, aircraft.category AS category,
                    aircraft.owner_operator AS owner_operator,
                    aircraft.military AS military, aircraft.privacy AS privacy
             FROM pass WHERE {condition}
             ORDER BY first_seen DESC LIMIT $limit"
        );
        let mut res = self
            .db
            .query(query)
            .bind(("since", since.to_rfc3339()))
            .bind(("hex", hex.unwrap_or_default().to_string()))
            .bind(("within", within_nm.unwrap_or_default()))
            .bind(("limit", limit as i64))
            .await?;
        let rows: Vec<Value> = res.take(0)?;
        Ok(rows.iter().filter_map(pass_summary).collect())
    }
}

/// Evenly sample `points` down to `max`, always keeping the first and last.
fn thin<T>(points: Vec<T>, max: usize) -> Vec<T> {
    let n = points.len();
    match max {
        0 => Vec::new(),
        _ if n <= max => points,
        1 => points.into_iter().take(1).collect(),
        _ => {
            let step = (n - 1) as f64 / (max - 1) as f64;
            let keep: std::collections::HashSet<usize> =
                (0..max).map(|i| (i as f64 * step).round() as usize).collect();
            points
                .into_iter()
                .enumerate()
                .filter(|(i, _)| keep.contains(i))
                .map(|(_, p)| p)
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thin_keeps_ends_and_respects_max() {
        let v: Vec<u32> = (0..100).collect();
        let t = thin(v.clone(), 10);
        assert_eq!(t.len(), 10);
        assert_eq!((t[0], t[9]), (0, 99));
        assert_eq!(thin(v.clone(), 200).len(), 100);
        assert_eq!(thin(v.clone(), 1), [0]);
        assert!(thin(v, 0).is_empty());
    }

    #[test]
    fn duration_from_rfc3339() {
        assert_eq!(seconds_between("2026-11-06T15:00:00Z", "2026-11-06T15:02:30.5Z"), 150);
        assert_eq!(seconds_between("bad", "2026-11-06T15:00:00Z"), 0);
    }
}

fn aircraft_key(hex: &str) -> String {
    hex.replace('~', "x")
}

fn aircraft_row(a: &Aircraft, seen: DateTime<Utc>) -> Value {
    strip_nulls(json!({
        "key": aircraft_key(&a.hex),
        "hex": a.hex,
        "registration": a.registration,
        "type_code": a.type_code,
        "description": a.description,
        // Owners who opted out of public tracking are never stored, not just hidden on read.
        "owner_operator": if a.flags.privacy_requested() { None } else { a.owner_operator.as_deref() },
        "year": a.year,
        "category": a.category,
        "flags": a.flags.0,
        "military": a.flags.military(),
        "privacy": a.flags.privacy_requested(),
        "seen": seen.to_rfc3339(),
    }))
}

fn pass_row(p: &Pass, closed: bool) -> Value {
    let mut v = strip_nulls(serde_json::to_value(p).expect("pass serialises"));
    v["aircraft_key"] = json!(aircraft_key(&p.hex));
    v["closed"] = json!(closed);
    v
}

fn pass_summary(v: &Value) -> Option<PassSummary> {
    let s = |k: &str| v[k].as_str().map(str::to_string);
    let privacy = v["privacy"].as_bool().unwrap_or(false);
    let (first_seen, last_seen) = (s("first_seen")?, s("last_seen")?);
    Some(PassSummary {
        id: s("id")?,
        hex: s("hex")?,
        registration: s("registration"),
        type_code: s("type_code"),
        description: s("description"),
        category: s("category"),
        owner_operator: if privacy { None } else { s("owner_operator") },
        military: v["military"].as_bool().unwrap_or(false),
        privacy,
        duration_secs: seconds_between(&first_seen, &last_seen),
        first_seen,
        last_seen,
        closed: v["closed"].as_bool().unwrap_or(false),
        callsigns: strings(&v["callsigns"]),
        squawks: strings(&v["squawks"]),
        seen_on_ground: v["seen_on_ground"].as_bool().unwrap_or(false),
        closest_nm: v["closest_nm"].as_f64(),
        min_alt_ft: v["min_alt_ft"].as_i64(),
        max_alt_ft: v["max_alt_ft"].as_i64(),
        emergency: v["emergency"].as_bool().unwrap_or(false),
        positions: v["positions"].as_u64().unwrap_or(0),
    })
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn seconds_between(a: &str, b: &str) -> i64 {
    match (DateTime::parse_from_rfc3339(a), DateTime::parse_from_rfc3339(b)) {
        (Ok(a), Ok(b)) => (b - a).num_seconds(),
        _ => 0,
    }
}

/// SurrealDB rejects JSON `null` for `option<T>` fields; a missing key means NONE.
fn strip_nulls(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, strip_nulls(v)))
                .collect(),
        ),
        other => other,
    }
}
