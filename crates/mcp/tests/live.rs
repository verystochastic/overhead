//! Drives the server through a real MCP client over an in-memory transport,
//! against a real SurrealDB. Skipped unless OVERHEAD_TEST_SURREAL is set:
//!
//! ```sh
//! surreal start memory --bind 127.0.0.1:8124 --user root --pass root
//! OVERHEAD_TEST_SURREAL=127.0.0.1:8124 cargo test -p overhead-mcp --test live
//! ```

use adsb::Snapshot;
use chrono::{Duration, Utc};
use overhead_mcp::OverheadServer;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{json, Value};
use store::Store;
use track::Tracker;

mod common;

fn snapshot(at_ms: i64, aircraft: Value) -> Snapshot {
    serde_json::from_value(json!({ "now": at_ms, "ac": aircraft })).unwrap()
}

async fn call(client: &RunningService<RoleClient, ()>, name: &'static str, args: Value) -> CallToolResult {
    let mut params = CallToolRequestParams::new(name);
    if let Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    client.call_tool(params).await.unwrap()
}

fn ok(result: &CallToolResult) -> &Value {
    assert_ne!(result.is_error, Some(true), "tool failed: {:?}", result.content);
    result.structured_content.as_ref().expect("structured content")
}

#[tokio::test]
async fn tools_over_mcp() {
    let Ok(url) = std::env::var("OVERHEAD_TEST_SURREAL") else {
        eprintln!("OVERHEAD_TEST_SURREAL not set; skipping");
        return;
    };
    let db = format!("mcp_{}", Utc::now().timestamp_nanos_opt().unwrap());
    let store = Store::connect(&url, "root", "root", "overhead_test", &db).await.unwrap();
    store.setup().await.unwrap();

    // Two aircraft seen ten minutes ago: an airliner and a military helicopter.
    let t0 = (Utc::now() - Duration::minutes(10)).timestamp_millis();
    let airliner = |alt: i32, dst: f64| {
        json!({
            "hex": "a30460", "flight": "ASA1324 ", "r": "N294AK", "t": "B739",
            "desc": "BOEING 737-900", "ownOp": "ALASKA AIRLINES INC", "alt_baro": alt,
            "lat": 47.49, "lon": -122.31, "dst": dst, "seen_pos": 0.0
        })
    };
    let helo = json!({
        "hex": "ae1234", "flight": "PAT21", "t": "H60", "dbFlags": 1,
        "alt_baro": 800, "lat": 47.45, "lon": -122.25, "dst": 3.0, "seen_pos": 0.0
    });
    let mut tracker = Tracker::new(Duration::seconds(300));
    for snap in [
        snapshot(t0, json!([airliner(5000, 10.0), helo])),
        snapshot(t0 + 10_000, json!([airliner(4000, 6.0)])),
        snapshot(t0 + 20_000, json!([airliner(3000, 2.0)])),
    ] {
        let update = tracker.observe(&snap);
        store.record(&snap, &update).await.unwrap();
    }
    store.close_passes(&tracker.flush()).await.unwrap();

    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        let server = OverheadServer::new(Some(store), common::live_service()).serve(server_io).await.unwrap();
        server.waiting().await.unwrap();
    });
    let client = ().serve(client_io).await.unwrap();

    let info = client.peer_info().expect("server info");
    assert_eq!(info.server_info.as_ref().unwrap().name, "overhead-mcp");
    assert!(info.instructions.as_deref().unwrap().contains("receiver's location"));
    assert_eq!(client.list_all_tools().await.unwrap().len(), 7);

    let stats = call(&client, "stats", json!({})).await;
    assert_eq!(ok(&stats)["passes"], 2);

    let recent = call(&client, "recent_passes", json!({ "hours": 1 })).await;
    let recent = ok(&recent);
    assert_eq!(recent["count"], 2);
    let airliner_pass = recent["passes"].as_array().unwrap().iter().find(|p| p["hex"] == "a30460").unwrap();
    assert_eq!(airliner_pass["closest_nm"], 2.0);
    let pass_id = airliner_pass["id"].as_str().unwrap().to_string();

    let military = call(&client, "recent_passes", json!({ "hours": 1, "military_only": true })).await;
    let military = ok(&military);
    assert_eq!(military["count"], 1);
    assert_eq!(military["passes"][0]["hex"], "ae1234");

    // The helicopter came within 3.0 nm, the airliner 2.0 nm.
    let near = call(&client, "recent_passes", json!({ "hours": 1, "within_nm": 2.5 })).await;
    let near = ok(&near);
    assert_eq!(near["count"], 1);
    assert_eq!(near["passes"][0]["hex"], "a30460");
    let bad_distance = call(&client, "recent_passes", json!({ "within_nm": 0 })).await;
    assert_eq!(bad_distance.is_error, Some(true));

    let profile = call(&client, "aircraft", json!({ "id": "n294ak" })).await;
    let profile = ok(&profile);
    assert_eq!(profile["found"], true);
    assert_eq!(profile["aircraft"]["type_code"], "B739");
    assert_eq!(profile["aircraft"]["passes"], 1);

    let missing = call(&client, "aircraft", json!({ "id": "N0NE" })).await;
    assert_eq!(ok(&missing)["found"], false);

    let track = call(&client, "pass_track", json!({ "pass_id": pass_id })).await;
    assert_eq!(ok(&track)["points"].as_array().unwrap().len(), 3);

    let visitors = call(&client, "frequent_visitors", json!({ "days": 1 })).await;
    assert_eq!(ok(&visitors)["visitors"].as_array().unwrap().len(), 2);

    // Bad input comes back as a tool error the model can read, not a protocol failure.
    let bad = call(&client, "recent_passes", json!({ "hours": 0 })).await;
    assert_eq!(bad.is_error, Some(true));

    client.cancel().await.unwrap();
}
