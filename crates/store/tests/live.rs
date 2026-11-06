//! Runs against a real SurrealDB. Skipped unless OVERHEAD_TEST_SURREAL is set:
//!
//! ```sh
//! surreal start memory --bind 127.0.0.1:8124 --user root --pass root
//! OVERHEAD_TEST_SURREAL=127.0.0.1:8124 cargo test -p store --test live
//! ```

use adsb::Snapshot;
use chrono::{Duration, TimeZone, Utc};
use serde_json::json;
use store::Store;
use track::Tracker;

fn snapshot(at_ms: i64, aircraft: serde_json::Value) -> Snapshot {
    serde_json::from_value(json!({ "now": at_ms, "ac": aircraft })).unwrap()
}

#[tokio::test]
async fn records_and_reads_back() {
    let Ok(url) = std::env::var("OVERHEAD_TEST_SURREAL") else {
        eprintln!("OVERHEAD_TEST_SURREAL not set; skipping");
        return;
    };
    let db = format!("test_{}", Utc::now().timestamp_nanos_opt().unwrap());
    let store = Store::connect(&url, "root", "root", "overhead_test", &db)
        .await
        .unwrap();
    store.setup().await.unwrap();

    let t0 = Utc
        .with_ymd_and_hms(2026, 11, 6, 15, 0, 0)
        .unwrap()
        .timestamp_millis();
    let airliner = |alt: i32, dst: f64| {
        json!({
            "hex": "a30460", "flight": "ASA1324 ", "r": "N294AK", "t": "B739",
            "desc": "BOEING 737-900", "ownOp": "ALASKA AIRLINES INC", "alt_baro": alt,
            "lat": 47.49, "lon": -122.31, "dst": dst, "seen_pos": 0.0, "squawk": "7215"
        })
    };
    let private = json!({
        "hex": "a00001", "r": "N100XX", "t": "PC12", "dbFlags": 8,
        "ownOp": "EXAMPLE PRIVATE OWNER LLC", "alt_baro": "ground",
        "lat": 47.49, "lon": -122.21, "dst": 4.5, "seen_pos": 0.0
    });
    // A later report with no registration or owner must not erase what we knew.
    let sparse = json!({ "hex": "a30460", "alt_baro": 3000, "lat": 47.5, "lon": -122.3, "dst": 2.0, "seen_pos": 0.0 });

    let mut tracker = Tracker::new(Duration::seconds(300));
    for snap in [
        snapshot(t0, json!([airliner(5000, 10.0), private])),
        snapshot(t0 + 10_000, json!([airliner(4000, 6.0)])),
        snapshot(t0 + 20_000, json!([sparse])),
    ] {
        let update = tracker.observe(&snap);
        store.record(&snap, &update).await.unwrap();
    }
    store.close_passes(&tracker.flush()).await.unwrap();

    let stats = store.stats().await.unwrap();
    assert_eq!((stats.aircraft, stats.passes, stats.positions), (2, 2, 4));
    assert_eq!(
        stats.first_position.as_deref(),
        Some("2026-11-06T15:00:00Z")
    );

    let since = Utc.timestamp_millis_opt(t0).unwrap() - Duration::hours(1);
    let passes = store.passes_since(since, None, 10).await.unwrap();
    assert_eq!(passes.len(), 2);
    // The airliner came within 2.0 nm, the private aircraft 4.5 nm.
    let near = store.passes_since(since, Some(3.0), 10).await.unwrap();
    assert_eq!(near.len(), 1);
    assert_eq!(near[0].hex, "a30460");
    let near_visitors = store.frequent_visitors(since, Some(3.0), 10).await.unwrap();
    assert_eq!(near_visitors.len(), 1);
    assert_eq!(store.frequent_visitors(since, None, 10).await.unwrap().len(), 2);

    let a = passes.iter().find(|p| p.hex == "a30460").unwrap();
    assert_eq!(
        a.registration.as_deref(),
        Some("N294AK"),
        "sparse report kept metadata"
    );
    assert_eq!(a.owner_operator.as_deref(), Some("ALASKA AIRLINES INC"));
    assert_eq!(a.positions, 3);
    assert_eq!(a.closest_nm, Some(2.0));
    assert_eq!((a.min_alt_ft, a.max_alt_ft), (Some(3000), Some(5000)));
    assert_eq!(a.first_seen, "2026-11-06T15:00:00Z");
    assert_eq!(a.last_seen, "2026-11-06T15:00:20Z");

    let p = passes.iter().find(|p| p.hex == "a00001").unwrap();
    assert!(p.privacy);
    assert_eq!(p.owner_operator, None, "LADD owner is never exposed");
}
