//! Turns a stream of snapshots into deduplicated positions and *passes*.
//!
//! A pass is one continuous visit by one aircraft: it starts with the first position
//! heard and ends once the aircraft has been silent for longer than the gap
//! threshold. Pure logic, no I/O, so it is easy to test and to benchmark.
//!
//! Aircraft flying low, or light aircraft and helicopters, drop below the
//! receivers' coverage for minutes at a time (circuits, touch-and-goes, hospital
//! pads). They get a longer gap so one training sortie stays one pass.

use std::collections::HashMap;

use adsb::Snapshot;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

/// One deduplicated position report.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Position {
    pub pass_id: String,
    pub hex: String,
    pub at: DateTime<Utc>,
    pub lat: f64,
    pub lon: f64,
    pub alt_ft: Option<i32>,
    pub on_ground: bool,
    pub gs_kt: Option<f64>,
    pub track_deg: Option<f64>,
    pub baro_rate_fpm: Option<i32>,
    pub squawk: Option<String>,
    pub callsign: Option<String>,
    pub distance_nm: Option<f64>,
}

/// One continuous visit by one aircraft.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pass {
    pub id: String,
    pub hex: String,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    /// Every distinct callsign used during the pass, in order first heard.
    pub callsigns: Vec<String>,
    /// Every distinct squawk code, in order first heard.
    pub squawks: Vec<String>,
    pub closest_nm: Option<f64>,
    pub min_alt_ft: Option<i32>,
    pub max_alt_ft: Option<i32>,
    pub seen_on_ground: bool,
    pub emergency: bool,
    pub positions: u32,
}

impl Pass {
    pub fn duration(&self) -> Duration {
        self.last_seen - self.first_seen
    }
}

/// What one snapshot changed.
#[derive(Debug, Default)]
pub struct Update {
    /// New positions, at most one per aircraft per snapshot.
    pub positions: Vec<Position>,
    /// Passes that gained a position in this snapshot, with their latest state.
    pub active: Vec<Pass>,
    /// Passes that ended because the aircraft went quiet for longer than the gap.
    pub closed: Vec<Pass>,
}

/// Light (A1), rotorcraft (A7), glider (B1), ultralight (B4) and UAV (B6).
const LOW_COVERAGE_CATEGORIES: &[&str] = &["A1", "A7", "B1", "B4", "B6"];

/// Default altitude below which an aircraft counts as low.
pub const DEFAULT_LOW_ALT_FT: i32 = 3000;

struct OpenPass {
    pass: Pass,
    /// Last heard low, on the ground, or a light/rotorcraft category: may vanish
    /// from coverage for a while and come back, so it gets `low_gap`.
    low: bool,
}

pub struct Tracker {
    gap: Duration,
    low_gap: Duration,
    low_alt_ft: i32,
    open: HashMap<String, OpenPass>,
}

impl Tracker {
    /// `gap`: how long an aircraft can go unheard before its pass is closed.
    /// Every aircraft gets the same gap; see [`Tracker::with_low_gap`].
    pub fn new(gap: Duration) -> Self {
        Self::with_low_gap(gap, gap, DEFAULT_LOW_ALT_FT)
    }

    /// Like [`Tracker::new`], but aircraft last heard below `low_alt_ft`, on the
    /// ground, or in a light/rotorcraft category get `low_gap` instead of `gap`.
    pub fn with_low_gap(gap: Duration, low_gap: Duration, low_alt_ft: i32) -> Self {
        Self {
            gap,
            low_gap: low_gap.max(gap),
            low_alt_ft,
            open: HashMap::new(),
        }
    }

    fn gap_for(&self, open: &OpenPass) -> Duration {
        if open.low {
            self.low_gap
        } else {
            self.gap
        }
    }

    fn is_low(&self, ac: &adsb::Aircraft) -> bool {
        ac.on_ground()
            || ac.altitude_ft().is_some_and(|a| a < self.low_alt_ft)
            || ac
                .category
                .as_deref()
                .is_some_and(|c| LOW_COVERAGE_CATEGORIES.contains(&c))
    }

    pub fn open_passes(&self) -> usize {
        self.open.len()
    }

    pub fn observe(&mut self, snap: &Snapshot) -> Update {
        let mut update = Update::default();

        for ac in &snap.aircraft {
            let (Some(at), Some(lat), Some(lon)) = (ac.position_time(snap.at), ac.lat, ac.lon)
            else {
                continue;
            };
            // The aggregator keeps aircraft in the feed for a while after their last
            // position. Anything older than the gap is history, not a live sighting.
            if snap.at - at > self.gap {
                continue;
            }

            if let Some(open) = self.open.get(&ac.hex) {
                if at <= open.pass.last_seen {
                    continue; // Same report as the last poll.
                }
                if at - open.pass.last_seen > self.gap_for(open) {
                    update.closed.push(self.open.remove(&ac.hex).unwrap().pass);
                }
            }

            let low = self.is_low(ac);
            let open = self.open.entry(ac.hex.clone()).or_insert_with(|| OpenPass {
                low,
                pass: Pass {
                    id: new_pass_id(&ac.hex, at),
                    hex: ac.hex.clone(),
                    first_seen: at,
                    last_seen: at,
                    callsigns: Vec::new(),
                    squawks: Vec::new(),
                    closest_nm: None,
                    min_alt_ft: None,
                    max_alt_ft: None,
                    seen_on_ground: false,
                    emergency: false,
                    positions: 0,
                },
            });
            open.low = low;
            let pass = &mut open.pass;

            pass.last_seen = at;
            pass.positions += 1;
            push_distinct(&mut pass.callsigns, ac.flight.as_deref());
            push_distinct(&mut pass.squawks, ac.squawk.as_deref());
            pass.closest_nm = min_opt(pass.closest_nm, ac.distance_nm);
            if let Some(alt) = ac.altitude_ft() {
                pass.min_alt_ft = Some(pass.min_alt_ft.map_or(alt, |m| m.min(alt)));
                pass.max_alt_ft = Some(pass.max_alt_ft.map_or(alt, |m| m.max(alt)));
            }
            pass.seen_on_ground |= ac.on_ground();
            pass.emergency |= ac.is_emergency();

            update.positions.push(Position {
                pass_id: pass.id.clone(),
                hex: ac.hex.clone(),
                at,
                lat,
                lon,
                alt_ft: ac.altitude_ft(),
                on_ground: ac.on_ground(),
                gs_kt: ac.gs,
                track_deg: ac.track,
                baro_rate_fpm: ac.baro_rate,
                squawk: ac.squawk.clone(),
                callsign: ac.flight.clone(),
                distance_nm: ac.distance_nm,
            });
            update.active.push(pass.clone());
        }

        let expired: Vec<String> = self
            .open
            .iter()
            .filter(|(_, o)| snap.at - o.pass.last_seen > self.gap_for(o))
            .map(|(hex, _)| hex.clone())
            .collect();
        for hex in expired {
            update.closed.push(self.open.remove(&hex).unwrap().pass);
        }

        update
    }

    /// Close every open pass, e.g. on shutdown.
    pub fn flush(&mut self) -> Vec<Pass> {
        self.open.drain().map(|(_, o)| o.pass).collect()
    }
}

/// Readable and unique: the hex plus the start time, e.g. `a30460_20261106T150242Z`.
/// A non-ICAO `~` prefix is replaced so the id is safe as a database record key.
fn new_pass_id(hex: &str, at: DateTime<Utc>) -> String {
    format!(
        "{}_{}",
        hex.replace('~', "x"),
        at.format("%Y%m%dT%H%M%S%.3fZ")
    )
    .replace('.', "")
}

fn push_distinct(list: &mut Vec<String>, value: Option<&str>) {
    if let Some(v) = value {
        if !list.iter().any(|x| x == v) {
            list.push(v.to_string());
        }
    }
}

fn min_opt(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adsb::Aircraft;
    use chrono::TimeZone;

    fn t(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000 + secs, 0).unwrap()
    }

    fn ac(hex: &str, alt: i32, dst: f64) -> Aircraft {
        serde_json::from_value(serde_json::json!({
            "hex": hex, "flight": "TEST1   ", "squawk": "1200", "alt_baro": alt,
            "lat": 47.0, "lon": -122.0, "dst": dst, "seen_pos": 0.0
        }))
        .unwrap()
    }

    fn snap(at: i64, aircraft: Vec<Aircraft>) -> Snapshot {
        Snapshot {
            at: t(at),
            aircraft,
        }
    }

    fn tracker() -> Tracker {
        Tracker::new(Duration::seconds(300))
    }

    #[test]
    fn builds_one_pass_from_consecutive_snapshots() {
        let mut tr = tracker();
        tr.observe(&snap(0, vec![ac("abc", 5000, 10.0)]));
        tr.observe(&snap(10, vec![ac("abc", 3000, 4.0)]));
        let u = tr.observe(&snap(20, vec![ac("abc", 4000, 6.0)]));

        assert_eq!(u.positions.len(), 1);
        let p = &u.active[0];
        assert_eq!(p.positions, 3);
        assert_eq!(p.first_seen, t(0));
        assert_eq!(p.last_seen, t(20));
        assert_eq!(p.closest_nm, Some(4.0));
        assert_eq!((p.min_alt_ft, p.max_alt_ft), (Some(3000), Some(5000)));
        assert_eq!(p.callsigns, ["TEST1"]);
        assert_eq!(tr.open_passes(), 1);
    }

    #[test]
    fn repeated_report_is_not_a_new_position() {
        let mut tr = tracker();
        let mut stale = ac("abc", 5000, 10.0);
        tr.observe(&snap(0, vec![stale.clone()]));
        // Ten seconds later the feed still shows the same report, now 10 s old.
        stale.seen_pos = Some(10.0);
        let u = tr.observe(&snap(10, vec![stale]));
        assert!(u.positions.is_empty());
        assert!(u.active.is_empty());
    }

    #[test]
    fn silence_longer_than_gap_closes_the_pass() {
        let mut tr = tracker();
        tr.observe(&snap(0, vec![ac("abc", 5000, 10.0)]));
        assert!(tr.observe(&snap(200, vec![])).closed.is_empty());
        let u = tr.observe(&snap(301, vec![]));
        assert_eq!(u.closed.len(), 1);
        assert_eq!(tr.open_passes(), 0);
    }

    #[test]
    fn return_after_gap_starts_a_new_pass() {
        let mut tr = tracker();
        let first = tr.observe(&snap(0, vec![ac("abc", 5000, 10.0)])).active[0]
            .id
            .clone();
        // Sparse polling: the aircraft reappears after the gap without an empty
        // snapshot in between, so the old pass closes and a new one opens together.
        let u = tr.observe(&snap(400, vec![ac("abc", 5000, 10.0)]));
        assert_eq!(u.closed.len(), 1);
        assert_eq!(u.closed[0].id, first);
        assert_ne!(u.active[0].id, first);
        assert_eq!(u.active[0].positions, 1);
    }

    #[test]
    fn positions_older_than_gap_are_ignored() {
        let mut tr = tracker();
        let mut old = ac("abc", 5000, 10.0);
        old.seen_pos = Some(600.0);
        assert!(tr.observe(&snap(0, vec![old])).positions.is_empty());
    }

    #[test]
    fn aircraft_without_position_are_skipped() {
        let mut tr = tracker();
        let mut no_pos = ac("abc", 5000, 10.0);
        no_pos.lat = None;
        assert!(tr.observe(&snap(0, vec![no_pos])).positions.is_empty());
        assert_eq!(tr.open_passes(), 0);
    }

    #[test]
    fn tracks_emergency_ground_and_distinct_squawks() {
        let mut tr = tracker();
        tr.observe(&snap(0, vec![ac("abc", 5000, 10.0)]));
        let mut squawking = ac("abc", 4000, 8.0);
        squawking.squawk = Some("7700".into());
        tr.observe(&snap(10, vec![squawking]));
        let mut landed = ac("abc", 0, 1.0);
        landed.alt_baro = Some(adsb::Altitude::Ground);
        let p = &tr.observe(&snap(20, vec![landed])).active[0];
        assert!(p.emergency);
        assert!(p.seen_on_ground);
        assert_eq!(p.squawks, ["1200", "7700"]);
        assert_eq!(
            p.min_alt_ft,
            Some(4000),
            "ground reports don't count as altitude"
        );
    }

    fn two_gap_tracker() -> Tracker {
        Tracker::with_low_gap(Duration::seconds(300), Duration::seconds(900), 3000)
    }

    #[test]
    fn low_aircraft_get_the_longer_gap() {
        let mut tr = two_gap_tracker();
        let first = tr.observe(&snap(0, vec![ac("abc", 1500, 2.0)])).active[0]
            .id
            .clone();
        // Ducked below coverage in the circuit for 8 minutes: still the same pass.
        assert!(tr.observe(&snap(480, vec![])).closed.is_empty());
        let u = tr.observe(&snap(490, vec![ac("abc", 1200, 1.0)]));
        assert!(u.closed.is_empty());
        assert_eq!(u.active[0].id, first);
        assert_eq!(u.active[0].positions, 2);
        // Gone for longer than the low gap: closed.
        assert_eq!(tr.observe(&snap(490 + 901, vec![])).closed.len(), 1);
    }

    #[test]
    fn high_aircraft_keep_the_short_gap() {
        let mut tr = two_gap_tracker();
        tr.observe(&snap(0, vec![ac("abc", 35000, 10.0)]));
        assert_eq!(tr.observe(&snap(301, vec![])).closed.len(), 1);
    }

    #[test]
    fn light_category_gets_the_longer_gap_at_any_altitude() {
        let mut tr = two_gap_tracker();
        let mut cessna = ac("abc", 5500, 8.0);
        cessna.category = Some("A1".into());
        tr.observe(&snap(0, vec![cessna]));
        assert!(tr.observe(&snap(600, vec![])).closed.is_empty());
        assert_eq!(tr.observe(&snap(901, vec![])).closed.len(), 1);
    }

    #[test]
    fn low_flag_follows_the_latest_position() {
        let mut tr = two_gap_tracker();
        tr.observe(&snap(0, vec![ac("abc", 1500, 2.0)]));
        // Climbed out to cruise: back on the short gap.
        tr.observe(&snap(10, vec![ac("abc", 9000, 6.0)]));
        assert_eq!(tr.observe(&snap(311, vec![])).closed.len(), 1);
    }

    #[test]
    fn pass_ids_are_safe_record_keys() {
        assert_eq!(new_pass_id("~2a0b1c", t(0)), "x2a0b1c_20270115T080000000Z");
    }

    #[test]
    fn flush_closes_everything() {
        let mut tr = tracker();
        tr.observe(&snap(0, vec![ac("a", 1, 1.0), ac("b", 1, 1.0)]));
        assert_eq!(tr.flush().len(), 2);
        assert_eq!(tr.open_passes(), 0);
    }
}
