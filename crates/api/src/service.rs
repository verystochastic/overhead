//! The flight service: live data from a [`Source`], categories from the rules, and
//! summaries from the cached classifier. HTTP handlers only translate to and from it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use adsb::{Aircraft, Area, Snapshot, Source};
use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::cache::{Classification, ClassificationCache};
use crate::category::{categorize, Category};
use crate::classify::{Classifier, Facts};
use crate::error::ApiError;
use crate::query::SearchArea;

pub const SOURCE: &str = "overhead";

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct Position {
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// Barometric altitude. Null on the ground or when unknown.
    pub altitude_ft: Option<i32>,
    pub on_ground: bool,
    pub ground_speed_kt: Option<f64>,
    /// Track over the ground, degrees true.
    pub heading: Option<f64>,
}

/// One aircraft as `/v1/flights` returns it.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct Flight {
    pub icao_hex: String,
    pub callsign: Option<String>,
    pub registration: Option<String>,
    /// ICAO type designator, e.g. B738.
    pub aircraft_type: Option<String>,
    pub operator: Option<String>,
    pub category: Category,
    pub position: Position,
    /// When Claude classified this aircraft; null if it has not been classified.
    pub classified_at: Option<DateTime<Utc>>,
    pub last_seen: DateTime<Utc>,
    pub source: &'static str,
}

/// One aircraft as `/v1/flights/{icao_hex}` returns it.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct FlightDetail {
    #[serde(flatten)]
    pub flight: Flight,
    /// One or two sentences from Claude; null if classification is unavailable.
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct FlightList {
    pub source: &'static str,
    /// Time of the live snapshot the list was built from.
    pub as_of: DateTime<Utc>,
    pub search: SearchArea,
    pub count: usize,
    pub flights: Vec<Flight>,
}

pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

pub struct Config {
    /// How long a classification is reused.
    pub classification_ttl: chrono::Duration,
    /// How long an area snapshot is reused, to spare the upstream feed.
    pub area_ttl: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            classification_ttl: chrono::Duration::hours(6),
            area_ttl: Duration::from_secs(5),
        }
    }
}

type AreaKey = (i64, i64, i64);

pub struct FlightService {
    source: Arc<dyn Source>,
    classifier: Option<Arc<dyn Classifier>>,
    cache: ClassificationCache,
    area_ttl: Duration,
    areas: Mutex<HashMap<AreaKey, (Instant, Arc<Snapshot>)>>,
    /// Time of the last upstream request, to keep to the provider's rate limit.
    gate: tokio::sync::Mutex<Option<Instant>>,
    clock: Clock,
}

/// A 6-hex-digit ICAO address, lowercased.
pub fn normalize_hex(raw: &str) -> Option<String> {
    let hex = raw.trim().to_ascii_lowercase();
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hex)
}

impl FlightService {
    pub fn new(
        source: Arc<dyn Source>,
        classifier: Option<Arc<dyn Classifier>>,
        config: Config,
    ) -> Self {
        Self {
            source,
            classifier,
            cache: ClassificationCache::new(config.classification_ttl),
            area_ttl: config.area_ttl,
            areas: Mutex::new(HashMap::new()),
            gate: tokio::sync::Mutex::new(None),
            clock: Arc::new(Utc::now),
        }
    }

    /// Replace the clock, for tests.
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    pub fn source_name(&self) -> &'static str {
        self.source.name()
    }

    /// Waits until the provider's minimum interval has passed since the last request.
    async fn wait_turn(&self) {
        let min = self.source.min_interval();
        let mut last = self.gate.lock().await;
        if let Some(at) = *last {
            let ready = at + min;
            let now = Instant::now();
            if ready > now {
                tokio::time::sleep(ready - now).await;
            }
        }
        *last = Some(Instant::now());
    }

    /// One aircraft, live, with its classification.
    pub async fn flight(&self, raw_hex: &str) -> Result<FlightDetail, ApiError> {
        let hex = normalize_hex(raw_hex).ok_or_else(|| {
            ApiError::bad_request(
                "invalid_icao_hex",
                format!("icao_hex must be 6 hexadecimal digits, e.g. a1b2c3; got {raw_hex:?}"),
            )
        })?;
        self.wait_turn().await;
        let snapshot = self
            .source
            .fetch_hex(&hex)
            .await
            .map_err(ApiError::upstream)?;
        let ac = snapshot
            .aircraft
            .iter()
            .find(|a| a.hex.eq_ignore_ascii_case(&hex) && !a.flags.privacy_requested())
            .ok_or_else(|| {
                ApiError::not_found(
                    "not_tracked",
                    format!("aircraft {hex} is not currently being tracked"),
                )
            })?;

        let rules = categorize(ac);
        let classification = match &self.classifier {
            None => None,
            Some(classifier) => {
                let facts = facts(ac, &hex, rules);
                let result = self
                    .cache
                    .get_or_classify(&hex, ac.flight.as_deref(), (self.clock)(), || {
                        classifier.classify(&facts)
                    })
                    .await;
                match result {
                    Ok(c) => Some(c),
                    Err(e) => {
                        tracing::warn!(hex, error = %format!("{e:#}"), "classification failed");
                        None
                    }
                }
            }
        };
        let summary = classification.as_ref().map(|c| c.summary.clone());
        Ok(FlightDetail {
            flight: to_flight(ac, &snapshot, classification.as_ref(), rules),
            summary,
        })
    }

    /// Every aircraft in an area, live. Never calls the classifier; uses a cached
    /// classification when one exists.
    pub async fn flights(&self, search: SearchArea) -> Result<FlightList, ApiError> {
        let snapshot = self.area_snapshot(&search).await?;
        let now = (self.clock)();
        let mut flights: Vec<(Option<f64>, Flight)> = snapshot
            .aircraft
            .iter()
            .filter(|a| !a.flags.privacy_requested() && normalize_hex(&a.hex).is_some())
            .map(|a| {
                let hex = a.hex.to_ascii_lowercase();
                let cached = self.cache.peek(&hex, a.flight.as_deref(), now);
                (
                    a.distance_nm,
                    to_flight(a, &snapshot, cached.as_ref(), categorize(a)),
                )
            })
            .collect();
        flights.sort_by(|a, b| a.0.unwrap_or(f64::MAX).total_cmp(&b.0.unwrap_or(f64::MAX)));
        let flights: Vec<Flight> = flights.into_iter().map(|(_, f)| f).collect();
        Ok(FlightList {
            source: SOURCE,
            as_of: snapshot.at,
            search,
            count: flights.len(),
            flights,
        })
    }

    async fn area_snapshot(&self, search: &SearchArea) -> Result<Arc<Snapshot>, ApiError> {
        let key = (
            (search.center.lat * 1000.0).round() as i64,
            (search.center.lon * 1000.0).round() as i64,
            (search.radius_nm * 10.0).round() as i64,
        );
        if let Some((at, snap)) = self.areas.lock().unwrap().get(&key) {
            if at.elapsed() < self.area_ttl {
                return Ok(snap.clone());
            }
        }
        let area = Area::new(search.center.lat, search.center.lon, search.radius_nm)
            .map_err(|e| ApiError::bad_request("invalid_area", e.to_string()))?;
        self.wait_turn().await;
        let snap = Arc::new(self.source.fetch(area).await.map_err(ApiError::upstream)?);
        let mut areas = self.areas.lock().unwrap();
        let ttl = self.area_ttl;
        areas.retain(|_, (at, _)| at.elapsed() < ttl);
        areas.insert(key, (Instant::now(), snap.clone()));
        Ok(snap)
    }

    pub fn cached_classifications(&self) -> usize {
        self.cache.len()
    }
}

fn facts(ac: &Aircraft, hex: &str, rules: Category) -> Facts {
    Facts {
        icao_hex: hex.to_string(),
        callsign: ac.flight.clone(),
        registration: ac.registration.clone(),
        type_code: ac.type_code.clone(),
        type_description: ac.description.clone(),
        operator: ac.owner_operator.clone(),
        emitter_category: ac.category.clone(),
        military_flag: ac.flags.military(),
        rules_category: rules,
    }
}

fn to_flight(
    ac: &Aircraft,
    snapshot: &Snapshot,
    cached: Option<&Classification>,
    rules: Category,
) -> Flight {
    Flight {
        icao_hex: ac.hex.to_ascii_lowercase(),
        callsign: ac.flight.clone(),
        registration: ac.registration.clone(),
        aircraft_type: ac.type_code.clone(),
        operator: ac.owner_operator.clone(),
        category: cached.map(|c| c.category).unwrap_or(rules),
        position: Position {
            lat: ac.lat,
            lon: ac.lon,
            altitude_ft: ac.altitude_ft(),
            on_ground: ac.on_ground(),
            ground_speed_kt: ac.gs,
            heading: ac.track,
        },
        classified_at: cached.map(|c| c.classified_at),
        last_seen: ac.position_time(snapshot.at).unwrap_or(snapshot.at),
        source: SOURCE,
    }
}
