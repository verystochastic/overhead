//! What someone gets right after cloning: no SurrealDB, no API key. The live tools must
//! work and the history tools must explain what is missing. Runs over a real MCP
//! client and an in-memory transport, with a fake feed (no network).

use overhead_mcp::{OverheadServer, NO_DATABASE};
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{json, Value};

mod common;

async fn client() -> RunningService<RoleClient, ()> {
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        let server = OverheadServer::new(None, common::live_service())
            .serve(server_io)
            .await
            .unwrap();
        server.waiting().await.unwrap();
    });
    ().serve(client_io).await.unwrap()
}

async fn call(
    client: &RunningService<RoleClient, ()>,
    name: &'static str,
    args: Value,
) -> CallToolResult {
    let mut params = CallToolRequestParams::new(name);
    if let Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    client.call_tool(params).await.unwrap()
}

fn text(result: &CallToolResult) -> String {
    serde_json::to_string(&result.content).unwrap()
}

#[tokio::test]
async fn starts_and_lists_every_tool_without_a_database() {
    let client = client().await;
    let tools = client.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 7);
    let instructions = client.peer_info().unwrap().instructions.clone().unwrap();
    assert!(instructions.contains("live_flights"));
}

#[tokio::test]
async fn live_flights_by_zip_and_by_lat_lon() {
    let client = client().await;

    let r = call(
        &client,
        "live_flights",
        json!({ "zip": "10001", "radius_nm": 10 }),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let body = r.structured_content.unwrap();
    assert_eq!(body["search"]["center_from"], "zip");
    assert_eq!(body["search"]["radius_nm"], 10.0);
    assert_eq!(body["count"], 2);
    assert_eq!(body["flights"][0]["icao_hex"], "a1b2c3"); // nearest first
    assert_eq!(body["flights"][0]["category"], "cargo");

    let r = call(
        &client,
        "live_flights",
        json!({ "lat": 40.64, "lon": -73.78, "limit": 1 }),
    )
    .await;
    let body = r.structured_content.unwrap();
    assert_eq!(
        body["search"]["center"],
        json!({ "lat": 40.64, "lon": -73.78 })
    );
    assert_eq!(body["flights"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn live_flights_without_a_location_explains_the_options() {
    let client = client().await;
    let r = call(&client, "live_flights", json!({})).await;
    assert_eq!(r.is_error, Some(true));
    let msg = text(&r);
    assert!(
        msg.contains("missing_location") && msg.contains("zip"),
        "{msg}"
    );
}

#[tokio::test]
async fn live_flight_by_hex() {
    let client = client().await;
    let r = call(&client, "live_flight", json!({ "icao_hex": "A1B2C3" })).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let body = r.structured_content.unwrap();
    assert_eq!(body["callsign"], "UPS2961");
    assert_eq!(body["position"]["altitude_ft"], 12000);

    let r = call(&client, "live_flight", json!({ "icao_hex": "abcdef" })).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("not_tracked"));
}

#[tokio::test]
async fn history_tools_explain_that_there_is_no_database() {
    let client = client().await;
    for (name, args) in [
        ("stats", json!({})),
        ("recent_passes", json!({})),
        ("aircraft", json!({ "id": "N123UP" })),
        ("pass_track", json!({ "pass_id": "x" })),
        ("frequent_visitors", json!({})),
    ] {
        let r = call(&client, name, args).await;
        assert_eq!(r.is_error, Some(true), "{name}");
        assert!(
            text(&r).contains(&NO_DATABASE[..40]),
            "{name}: {}",
            text(&r)
        );
    }
}
