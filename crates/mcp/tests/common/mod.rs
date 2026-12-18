//! A fake live feed for MCP tests: no network.

use std::sync::Arc;
use std::time::Duration;

use adsb::{Area, Snapshot, Source};
use api::{Config, FlightService};
use async_trait::async_trait;
use serde_json::json;

pub struct FakeFeed;

fn snapshot(filter: impl Fn(&str) -> bool) -> Snapshot {
    let ac: Vec<_> = [
        json!({ "hex": "a1b2c3", "flight": "UPS2961 ", "r": "N123UP", "t": "B763",
                "category": "A5", "lat": 40.7, "lon": -74.0, "alt_baro": 12000,
                "gs": 310.0, "track": 90.0, "seen_pos": 1.0, "dst": 3.0 }),
        json!({ "hex": "a00001", "flight": "N100XX", "t": "C172", "category": "A1",
                "lat": 40.8, "lon": -74.1, "alt_baro": 2500, "seen_pos": 1.0, "dst": 6.0 }),
    ]
    .into_iter()
    .filter(|a| filter(a["hex"].as_str().unwrap()))
    .collect();
    serde_json::from_value(json!({ "now": 1_797_600_000_000_i64, "ac": ac })).unwrap()
}

#[async_trait]
impl Source for FakeFeed {
    async fn fetch(&self, _area: Area) -> anyhow::Result<Snapshot> {
        Ok(snapshot(|_| true))
    }
    async fn fetch_hex(&self, hex: &str) -> anyhow::Result<Snapshot> {
        Ok(snapshot(|h| h == hex))
    }
    fn name(&self) -> &'static str {
        "fake"
    }
    fn min_interval(&self) -> Duration {
        Duration::ZERO
    }
}

#[allow(dead_code)] // used by some test binaries only
pub fn live_service() -> Arc<FlightService> {
    Arc::new(FlightService::new(
        Arc::new(FakeFeed),
        None,
        Config::default(),
    ))
}
