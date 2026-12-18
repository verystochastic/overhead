//! End-to-end tests of the HTTP API with a fake feed and a fake classifier.
//! No network and no API key needed.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adsb::{Area, Snapshot, Source};
use anyhow::{bail, Result};
use api::category::Category;
use api::classify::{Classifier, Facts, Verdict};
use api::{router, Config, FlightService};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, TimeZone, Utc};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

// ---------- fakes ----------

/// Serves whatever aircraft JSON it holds, for both area and hex queries.
struct FakeSource {
    aircraft: Mutex<Vec<Value>>,
    areas: Mutex<Vec<(f64, f64, f64)>>,
    calls: AtomicUsize,
    fail: bool,
}

impl FakeSource {
    fn new(aircraft: Vec<Value>) -> Arc<Self> {
        Arc::new(Self {
            aircraft: Mutex::new(aircraft),
            areas: Mutex::new(vec![]),
            calls: AtomicUsize::new(0),
            fail: false,
        })
    }

    fn set(&self, aircraft: Vec<Value>) {
        *self.aircraft.lock().unwrap() = aircraft;
    }

    fn snapshot(&self, filter: impl Fn(&Value) -> bool) -> Snapshot {
        let ac: Vec<Value> = self
            .aircraft
            .lock()
            .unwrap()
            .iter()
            .filter(|a| filter(a))
            .cloned()
            .collect();
        serde_json::from_value(json!({ "now": 1_797_600_000_000_i64, "ac": ac })).unwrap()
    }
}

#[async_trait]
impl Source for FakeSource {
    async fn fetch(&self, area: Area) -> Result<Snapshot> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            bail!("feed down");
        }
        self.areas
            .lock()
            .unwrap()
            .push((area.lat, area.lon, area.radius_nm));
        Ok(self.snapshot(|_| true))
    }

    async fn fetch_hex(&self, hex: &str) -> Result<Snapshot> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            bail!("feed down");
        }
        Ok(self.snapshot(|a| a["hex"].as_str() == Some(hex)))
    }

    fn name(&self) -> &'static str {
        "fake"
    }

    fn min_interval(&self) -> Duration {
        Duration::ZERO
    }
}

/// Counts calls, so tests can prove the cache keeps requests away from Claude.
struct CountingClassifier {
    calls: AtomicUsize,
    delay: Duration,
    fail: bool,
}

impl CountingClassifier {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            delay: Duration::ZERO,
            fail: false,
        })
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Classifier for CountingClassifier {
    async fn classify(&self, facts: &Facts) -> Result<Verdict> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        if self.fail {
            bail!("model unavailable");
        }
        Ok(Verdict {
            category: Category::Cargo,
            summary: format!(
                "Likely a cargo flight, callsign {}.",
                facts.callsign.as_deref().unwrap_or("unknown")
            ),
        })
    }
}

// ---------- helpers ----------

fn ups(callsign: &str, lat: f64) -> Value {
    json!({
        "hex": "a1b2c3", "flight": format!("{callsign:<8}"), "r": "N123UP", "t": "B763",
        "category": "A5", "lat": lat, "lon": -84.5, "alt_baro": 12000, "gs": 310.5,
        "track": 90.0, "seen_pos": 1.5, "dst": 8.0
    })
}

fn cessna() -> Value {
    json!({
        "hex": "a00001", "flight": "N100XX", "r": "N100XX", "t": "C172",
        "category": "A1", "lat": 39.1, "lon": -84.4, "alt_baro": "ground", "gs": 0.0,
        "seen_pos": 0.5, "dst": 2.0
    })
}

fn private_jet() -> Value {
    // LADD-flagged: must never be served.
    json!({ "hex": "a99999", "flight": "N1PV", "t": "GLF6", "dbFlags": 8,
            "lat": 39.0, "lon": -84.0, "dst": 1.0 })
}

struct Harness {
    app: axum::Router,
    source: Arc<FakeSource>,
    classifier: Arc<CountingClassifier>,
    now: Arc<Mutex<DateTime<Utc>>>,
}

fn harness_with(source: Arc<FakeSource>, classifier: Arc<CountingClassifier>) -> Harness {
    let now = Arc::new(Mutex::new(
        Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap(),
    ));
    let clock_now = now.clone();
    let svc = FlightService::new(
        source.clone(),
        Some(classifier.clone() as Arc<dyn Classifier>),
        Config {
            area_ttl: Duration::ZERO,
            ..Config::default()
        },
    )
    .with_clock(Arc::new(move || *clock_now.lock().unwrap()));
    Harness {
        app: router(Arc::new(svc)),
        source,
        classifier,
        now,
    }
}

fn harness() -> Harness {
    harness_with(
        FakeSource::new(vec![ups("UPS2961", 39.0), cessna(), private_jet()]),
        CountingClassifier::new(),
    )
}

impl Harness {
    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let res = self
            .app
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        assert_eq!(
            res.headers()
                .get("content-type")
                .map(|v| v.to_str().unwrap()),
            Some("application/json"),
            "{uri}"
        );
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    fn advance(&self, d: chrono::Duration) {
        *self.now.lock().unwrap() += d;
    }
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("no error code in {body}"))
}

// ---------- GET /v1/flights/{icao_hex} ----------

#[tokio::test]
async fn flight_returns_every_field() {
    let h = harness();
    let (status, body) = h.get("/v1/flights/A1B2C3").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["icao_hex"], "a1b2c3");
    assert_eq!(body["callsign"], "UPS2961");
    assert_eq!(body["registration"], "N123UP");
    assert_eq!(body["aircraft_type"], "B763");
    assert_eq!(body["operator"], Value::Null);
    assert_eq!(body["category"], "cargo");
    assert_eq!(body["position"]["lat"], 39.0);
    assert_eq!(body["position"]["lon"], -84.5);
    assert_eq!(body["position"]["altitude_ft"], 12000);
    assert_eq!(body["position"]["ground_speed_kt"], 310.5);
    assert_eq!(body["position"]["heading"], 90.0);
    assert_eq!(body["summary"], "Likely a cargo flight, callsign UPS2961.");
    assert_eq!(body["classified_at"], "2026-12-18T12:00:00Z");
    // now (1797600000000 ms) minus seen_pos 1.5 s, as ISO 8601.
    let last_seen: DateTime<Utc> = body["last_seen"].as_str().unwrap().parse().unwrap();
    assert_eq!(last_seen.timestamp_millis(), 1_797_600_000_000 - 1_500);
    assert_eq!(body["source"], "overhead");
}

#[tokio::test]
async fn flight_not_tracked_is_404_json() {
    let h = harness();
    let (status, body) = h.get("/v1/flights/abcdef").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error_code(&body), "not_tracked");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("abcdef"));
    assert_eq!(h.classifier.calls(), 0);
}

#[tokio::test]
async fn privacy_flagged_aircraft_are_never_served() {
    let h = harness();
    let (status, body) = h.get("/v1/flights/a99999").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (_, list) = h.get("/v1/flights?lat=39&lon=-84.5").await;
    assert!(list["flights"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["icao_hex"] != "a99999"));
}

#[tokio::test]
async fn malformed_hex_is_400() {
    let h = harness();
    for bad in ["xyz", "a1b2c", "a1b2c3d4", "zzzzzz"] {
        let (status, body) = h.get(&format!("/v1/flights/{bad}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(error_code(&body), "invalid_icao_hex");
    }
    assert_eq!(h.source.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn feed_failure_is_502_json() {
    let source = Arc::new(FakeSource {
        fail: true,
        ..Arc::into_inner(FakeSource::new(vec![])).unwrap()
    });
    let h = harness_with(source, CountingClassifier::new());
    let (status, body) = h.get("/v1/flights/a1b2c3").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(error_code(&body), "upstream_unavailable");
}

#[tokio::test]
async fn classifier_failure_still_returns_the_flight() {
    let classifier = Arc::new(CountingClassifier {
        fail: true,
        ..Arc::into_inner(CountingClassifier::new()).unwrap()
    });
    let h = harness_with(FakeSource::new(vec![ups("UPS2961", 39.0)]), classifier);
    let (status, body) = h.get("/v1/flights/a1b2c3").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["summary"], Value::Null);
    assert_eq!(body["classified_at"], Value::Null);
    assert_eq!(body["category"], "cargo"); // from the rules: UPS is a cargo airline
                                           // A failure is not cached: the next request tries again.
    h.get("/v1/flights/a1b2c3").await;
    assert_eq!(h.classifier.calls(), 2);
}

// ---------- the classification cache ----------

#[tokio::test]
async fn second_request_does_not_call_claude_again() {
    let h = harness();
    let (_, first) = h.get("/v1/flights/a1b2c3").await;
    assert_eq!(h.classifier.calls(), 1);

    // The aircraft moves; the position must be live, the classification cached.
    h.source.set(vec![ups("UPS2961", 39.5)]);
    h.advance(chrono::Duration::minutes(30));
    let (_, second) = h.get("/v1/flights/a1b2c3").await;

    assert_eq!(
        h.classifier.calls(),
        1,
        "second request must not call Claude"
    );
    assert_eq!(second["summary"], first["summary"]);
    assert_eq!(second["classified_at"], first["classified_at"]);
    assert_eq!(first["position"]["lat"], 39.0);
    assert_eq!(second["position"]["lat"], 39.5);
}

#[tokio::test]
async fn new_callsign_reclassifies() {
    let h = harness();
    h.get("/v1/flights/a1b2c3").await;
    h.source.set(vec![ups("UPS1234", 39.0)]);
    let (_, body) = h.get("/v1/flights/a1b2c3").await;
    assert_eq!(h.classifier.calls(), 2);
    assert_eq!(body["summary"], "Likely a cargo flight, callsign UPS1234.");
}

#[tokio::test]
async fn classification_expires_after_six_hours() {
    let h = harness();
    h.get("/v1/flights/a1b2c3").await;
    h.advance(chrono::Duration::hours(6) - chrono::Duration::seconds(1));
    h.get("/v1/flights/a1b2c3").await;
    assert_eq!(h.classifier.calls(), 1, "still fresh just under 6 hours");
    h.advance(chrono::Duration::seconds(1));
    let (_, body) = h.get("/v1/flights/a1b2c3").await;
    assert_eq!(h.classifier.calls(), 2, "expired at 6 hours");
    assert_eq!(body["classified_at"], "2026-12-18T18:00:00Z");
}

#[tokio::test]
async fn concurrent_requests_share_one_classification() {
    let classifier = Arc::new(CountingClassifier {
        delay: Duration::from_millis(100),
        ..Arc::into_inner(CountingClassifier::new()).unwrap()
    });
    let h = harness_with(FakeSource::new(vec![ups("UPS2961", 39.0)]), classifier);
    let (a, b, c) = tokio::join!(
        h.get("/v1/flights/a1b2c3"),
        h.get("/v1/flights/a1b2c3"),
        h.get("/v1/flights/a1b2c3")
    );
    assert!([a.0, b.0, c.0].iter().all(|s| *s == StatusCode::OK));
    assert_eq!(h.classifier.calls(), 1);
}

// ---------- GET /v1/flights ----------

#[tokio::test]
async fn list_by_lat_lon_echoes_the_area() {
    let h = harness();
    let (status, body) = h.get("/v1/flights?lat=39.05&lon=-84.66&radius_nm=40").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "overhead");
    assert_eq!(
        body["search"]["center"],
        json!({ "lat": 39.05, "lon": -84.66 })
    );
    assert_eq!(body["search"]["center_from"], "latlon");
    assert_eq!(body["search"]["zip"], Value::Null);
    assert_eq!(body["search"]["radius_nm"], 40.0);
    assert_eq!(*h.source.areas.lock().unwrap(), vec![(39.05, -84.66, 40.0)]);

    let flights = body["flights"].as_array().unwrap();
    assert_eq!(body["count"], 2);
    // Sorted nearest first; the LADD aircraft is gone.
    assert_eq!(flights[0]["icao_hex"], "a00001");
    assert_eq!(flights[0]["category"], "general_aviation");
    assert_eq!(flights[0]["position"]["on_ground"], true);
    assert_eq!(flights[1]["icao_hex"], "a1b2c3");
    for f in flights {
        assert!(
            f.get("summary").is_none(),
            "list must not include summary: {f}"
        );
        assert_eq!(f["classified_at"], Value::Null);
        assert_eq!(f["source"], "overhead");
        for key in [
            "callsign",
            "registration",
            "aircraft_type",
            "operator",
            "category",
            "position",
            "last_seen",
        ] {
            assert!(f.get(key).is_some(), "missing {key} in {f}");
        }
    }
    assert_eq!(h.classifier.calls(), 0, "listing never calls Claude");
}

#[tokio::test]
async fn list_by_zip_uses_the_zip_centroid() {
    let h = harness();
    let (status, body) = h.get("/v1/flights?zip=10001").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (lat, lon) = api::zip::lookup("10001").unwrap();
    assert_eq!(body["search"]["center"], json!({ "lat": lat, "lon": lon }));
    assert_eq!(body["search"]["center_from"], "zip");
    assert_eq!(body["search"]["zip"], "10001");
    assert_eq!(body["search"]["radius_nm"], 25.0, "default radius");
}

#[tokio::test]
async fn lat_lon_wins_over_zip() {
    let h = harness();
    let (_, body) = h.get("/v1/flights?zip=10001&lat=34.0&lon=-118.0").await;
    assert_eq!(body["search"]["center_from"], "latlon");
    assert_eq!(
        body["search"]["center"],
        json!({ "lat": 34.0, "lon": -118.0 })
    );
}

#[tokio::test]
async fn list_without_a_location_is_400_with_help() {
    let h = harness();
    let (status, body) = h.get("/v1/flights").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error_code(&body), "missing_location");
    let msg = body["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("lat") && msg.contains("lon") && msg.contains("zip"),
        "{msg}"
    );
    assert_eq!(h.source.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn list_rejects_bad_parameters() {
    let h = harness();
    let cases = [
        (
            "/v1/flights?lat=39",
            StatusCode::BAD_REQUEST,
            "incomplete_coordinates",
        ),
        (
            "/v1/flights?lat=91&lon=0",
            StatusCode::BAD_REQUEST,
            "invalid_coordinates",
        ),
        (
            "/v1/flights?lat=abc&lon=0",
            StatusCode::BAD_REQUEST,
            "invalid_coordinates",
        ),
        (
            "/v1/flights?lat=39&lon=-84&radius_nm=101",
            StatusCode::BAD_REQUEST,
            "invalid_radius",
        ),
        (
            "/v1/flights?lat=39&lon=-84&radius_nm=0",
            StatusCode::BAD_REQUEST,
            "invalid_radius",
        ),
        (
            "/v1/flights?zip=1000",
            StatusCode::BAD_REQUEST,
            "invalid_zip",
        ),
        (
            "/v1/flights?zip=00000",
            StatusCode::NOT_FOUND,
            "unknown_zip",
        ),
    ];
    for (uri, status, code) in cases {
        let (s, body) = h.get(uri).await;
        assert_eq!((s, error_code(&body)), (status, code), "{uri}");
    }
    let (s, body) = h.get("/v1/flights?lat=39&lon=-84&radius_nm=100").await;
    assert_eq!(s, StatusCode::OK, "100 nm is allowed: {body}");
    assert_eq!(h.source.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn list_uses_a_cached_classification_when_there_is_one() {
    let h = harness();
    h.get("/v1/flights/a1b2c3").await;
    let (_, body) = h.get("/v1/flights?lat=39&lon=-84.5").await;
    let ups = body["flights"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["icao_hex"] == "a1b2c3")
        .unwrap();
    assert_eq!(ups["classified_at"], "2026-12-18T12:00:00Z");
    assert_eq!(h.classifier.calls(), 1);
}

#[tokio::test]
async fn unknown_routes_are_json_404() {
    let h = harness();
    let (status, body) = h.get("/v2/nothing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error_code(&body), "no_such_route");
}
