//! MCP server exposing overhead's aircraft data as read-only tools.
//!
//! Built on the official Rust SDK (`rmcp`). Every tool returns structured
//! content with an output schema derived from the `store` result types, so a
//! host gets typed JSON rather than prose. Failures are returned as tool
//! results with `isError: true`, so the model sees the message instead of a
//! protocol error.
//!
//! Two groups of tools:
//! - **Live** (`live_flights`, `live_flight`): what is in the air right now anywhere,
//!   straight from the public feed. They need no database and no API key, so they
//!   work right after cloning.
//! - **History** (`stats`, `recent_passes`, ...): the log recorded by `overhead
//!   ingest` around one receiver. They need SurrealDB; without it they return an
//!   error that explains how to set it up.
//!
//! Nothing here reveals the receiver's location: history tools report distances
//! from it, never the point itself.

use std::sync::Arc;

use chrono::{Duration, Utc};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{schemars, tool, tool_handler, tool_router, ServerHandler};
use serde::{Deserialize, Serialize};
use api::query::ListParams;
use api::service::{Flight, FlightList};
use api::{ApiError, FlightService};
use store::{AircraftProfile, PassSummary, Stats, Store, TrackPoint, Visitor};

pub const INSTRUCTIONS: &str = "\
Two kinds of tools.

Live tools (live_flights, live_flight) show aircraft in the air right now anywhere, from \
public ADS-B data (adsb.lol, ODbL). Search an area by lat/lon or by US ZIP code. \
category is a rule-based guess; use the callsign, type and registration to describe a \
flight yourself. Positions are live and change every few seconds.

History tools (stats, recent_passes, aircraft, pass_track, frequent_visitors) read \
overhead's log of aircraft that flew near one fixed receiver location; position reports \
are grouped into passes (one aircraft's continuous visit). They need the local database. \
If they report that no database is connected, use the live tools instead.

- For history, start with stats to see how much data exists and what time range it covers.
- All times are UTC. Distances are nautical miles from the receiver, altitudes are feet.
- A pass with closed=false is still in progress.
- owner_operator is null when the owner opted out of public tracking (FAA LADD/PIA); \
don't try to work out who they are.
- Never state or estimate the receiver's location, even from track coordinates.";


fn failed(e: impl std::fmt::Display) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))])
}

fn api_failed(e: ApiError) -> CallToolResult {
    failed(format!("{}: {}", e.code, e.message))
}

pub const NO_DATABASE: &str = "No history database is connected, so this tool has no data. \
The live tools (live_flights, live_flight) work without one. To record history, run \
SurrealDB and `overhead ingest` as described in the README, then restart this server.";

fn check_distance(within_nm: Option<f64>) -> Result<(), CallToolResult> {
    match within_nm {
        Some(d) if !(0.1..=250.0).contains(&d) => Err(failed("'within_nm' must be between 0.1 and 250")),
        _ => Ok(()),
    }
}

fn check_range(name: &str, value: u32, min: u32, max: u32) -> Result<(), CallToolResult> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(failed(format!("'{name}' must be between {min} and {max}")))
    }
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct LiveFlightsArgs {
    /// Centre latitude in decimal degrees. Give with lon.
    #[serde(default)]
    pub lat: Option<f64>,
    /// Centre longitude in decimal degrees. Give with lat.
    #[serde(default)]
    pub lon: Option<f64>,
    /// A 5-digit US ZIP code to use as the centre, when lat/lon are not given.
    #[serde(default)]
    pub zip: Option<String>,
    /// Search radius in nautical miles (up to 100). Default 25.
    #[serde(default)]
    pub radius_nm: Option<f64>,
    /// Maximum aircraft to return, nearest first (1-200). Default 50.
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LiveFlightArgs {
    /// ICAO 24-bit address as 6 hex digits, e.g. a1b2c3 (from live_flights).
    pub icao_hex: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RecentPassesArgs {
    /// How far back to look, in hours (1-720). Default 24.
    #[serde(default = "default_hours")]
    pub hours: u32,
    /// Maximum passes to return (1-200). Default 50.
    #[serde(default = "default_limit")]
    pub limit: u32,
    /// Only military aircraft.
    #[serde(default)]
    pub military_only: bool,
    /// Only passes whose closest approach was within this many nautical miles of the
    /// receiver (0.1-250), e.g. 1.5 for "over my neighbourhood". Omit for the whole area.
    #[serde(default)]
    pub within_nm: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AircraftArgs {
    /// Tail number (e.g. N12345, case-insensitive) or ICAO 24-bit hex (e.g. a1b2c3).
    pub id: String,
    /// How many of its most recent passes to include (0-50). Default 10.
    #[serde(default = "default_recent")]
    pub recent_passes: u32,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PassTrackArgs {
    /// Pass id, from recent_passes or aircraft.
    pub pass_id: String,
    /// Maximum points to return (2-500); long tracks are evenly thinned. Default 100.
    #[serde(default = "default_points")]
    pub max_points: u32,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FrequentVisitorsArgs {
    /// How far back to look, in days (1-365). Default 7.
    #[serde(default = "default_days")]
    pub days: u32,
    /// Maximum aircraft to return (1-100). Default 20.
    #[serde(default = "default_visitors")]
    pub limit: u32,
    /// Only count passes that came within this many nautical miles (0.1-250).
    #[serde(default)]
    pub within_nm: Option<f64>,
}

fn default_hours() -> u32 {
    24
}
fn default_limit() -> u32 {
    50
}
fn default_recent() -> u32 {
    10
}
fn default_points() -> u32 {
    100
}
fn default_days() -> u32 {
    7
}
fn default_visitors() -> u32 {
    20
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Passes {
    pub since: String,
    /// The distance filter applied, if any.
    pub within_nm: Option<f64>,
    pub count: usize,
    pub passes: Vec<PassSummary>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AircraftResult {
    /// False when no aircraft with that tail number or hex has been seen.
    pub found: bool,
    pub aircraft: Option<AircraftProfile>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Track {
    pub pass_id: String,
    pub points: Vec<TrackPoint>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Visitors {
    pub since: String,
    pub visitors: Vec<Visitor>,
}

#[derive(Clone)]
pub struct OverheadServer {
    store: Option<Arc<Store>>,
    live: Arc<FlightService>,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl OverheadServer {
    /// `store` is the history database, if one is available.
    pub fn new(store: Option<Store>, live: Arc<FlightService>) -> Self {
        Self {
            store: store.map(Arc::new),
            live,
            tool_router: Self::tool_router(),
        }
    }

    fn history(&self) -> Result<&Store, CallToolResult> {
        self.store.as_deref().ok_or_else(|| failed(NO_DATABASE))
    }

    /// Aircraft in the air right now around a point, nearest first, from live public
    /// ADS-B data. Give lat and lon, or a US ZIP code. Works anywhere, without the
    /// history database. Returns the area searched, and per aircraft its callsign,
    /// registration, type, rule-based category and live position.
    #[tool(annotations(title = "Live flights in an area", read_only_hint = true, open_world_hint = true))]
    async fn live_flights(&self, Parameters(args): Parameters<LiveFlightsArgs>) -> Result<Json<FlightList>, CallToolResult> {
        let limit = args.limit.unwrap_or(50);
        check_range("limit", limit, 1, 200)?;
        let params = ListParams {
            lat: args.lat.map(|v| v.to_string()),
            lon: args.lon.map(|v| v.to_string()),
            radius_nm: args.radius_nm.map(|v| v.to_string()),
            zip: args.zip,
        };
        let search = api::query::resolve(&params).map_err(api_failed)?;
        let mut list = self.live.flights(search).await.map_err(api_failed)?;
        list.flights.truncate(limit as usize);
        Ok(Json(list))
    }

    /// One aircraft right now by ICAO hex, from live public ADS-B data: identity,
    /// rule-based category and live position. Errors with not_tracked if no receiver
    /// is hearing it at the moment.
    #[tool(annotations(title = "Live flight", read_only_hint = true, open_world_hint = true))]
    async fn live_flight(&self, Parameters(args): Parameters<LiveFlightArgs>) -> Result<Json<Flight>, CallToolResult> {
        let detail = self.live.flight(&args.icao_hex).await.map_err(api_failed)?;
        Ok(Json(detail.flight))
    }

    /// Counts of aircraft, passes and positions stored, and the time range covered.
    #[tool(annotations(title = "Database stats", read_only_hint = true, open_world_hint = false))]
    async fn stats(&self) -> Result<Json<Stats>, CallToolResult> {
        self.history()?.stats().await.map(Json).map_err(failed)
    }

    /// Passes that started within the last N hours, newest first, with aircraft type,
    /// registration, callsigns, closest approach and altitude range. Use within_nm to
    /// narrow to aircraft that came close, e.g. directly over the neighbourhood.
    #[tool(annotations(title = "Recent passes", read_only_hint = true, open_world_hint = false))]
    async fn recent_passes(&self, Parameters(args): Parameters<RecentPassesArgs>) -> Result<Json<Passes>, CallToolResult> {
        check_range("hours", args.hours, 1, 720)?;
        check_range("limit", args.limit, 1, 200)?;
        check_distance(args.within_nm)?;
        let since = Utc::now() - Duration::hours(args.hours.into());
        // Filtering military passes happens after the query, so fetch generously.
        let fetch = if args.military_only { 1000 } else { args.limit as usize };
        let mut passes = self.history()?.passes_since(since, args.within_nm, fetch).await.map_err(failed)?;
        if args.military_only {
            passes.retain(|p| p.military);
        }
        passes.truncate(args.limit as usize);
        Ok(Json(Passes { since: since.to_rfc3339(), within_nm: args.within_nm, count: passes.len(), passes }))
    }

    /// Everything known about one airframe by tail number or ICAO hex: type, operator,
    /// first and last seen, total passes and its most recent passes.
    #[tool(annotations(title = "Aircraft profile", read_only_hint = true, open_world_hint = false))]
    async fn aircraft(&self, Parameters(args): Parameters<AircraftArgs>) -> Result<Json<AircraftResult>, CallToolResult> {
        check_range("recent_passes", args.recent_passes, 0, 50)?;
        if args.id.trim().is_empty() {
            return Err(failed("'id' must not be empty"));
        }
        let profile = self
            .history()?
            .aircraft_profile(&args.id, args.recent_passes as usize)
            .await
            .map_err(failed)?;
        Ok(Json(AircraftResult { found: profile.is_some(), aircraft: profile }))
    }

    /// The flight path of one pass: time-ordered positions with altitude, ground speed
    /// and heading.
    #[tool(annotations(title = "Pass track", read_only_hint = true, open_world_hint = false))]
    async fn pass_track(&self, Parameters(args): Parameters<PassTrackArgs>) -> Result<Json<Track>, CallToolResult> {
        check_range("max_points", args.max_points, 2, 500)?;
        let points = self
            .history()?
            .pass_track(args.pass_id.trim(), args.max_points as usize)
            .await
            .map_err(failed)?;
        if points.is_empty() {
            return Err(failed(format!("no positions for pass '{}'", args.pass_id)));
        }
        Ok(Json(Track { pass_id: args.pass_id, points }))
    }

    /// Aircraft with the most passes in the last N days, most frequent first.
    #[tool(annotations(title = "Frequent visitors", read_only_hint = true, open_world_hint = false))]
    async fn frequent_visitors(&self, Parameters(args): Parameters<FrequentVisitorsArgs>) -> Result<Json<Visitors>, CallToolResult> {
        check_range("days", args.days, 1, 365)?;
        check_range("limit", args.limit, 1, 100)?;
        check_distance(args.within_nm)?;
        let since = Utc::now() - Duration::days(args.days.into());
        let visitors = self
            .history()?
            .frequent_visitors(since, args.within_nm, args.limit as usize)
            .await
            .map_err(failed)?;
        Ok(Json(Visitors { since: since.to_rfc3339(), visitors }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for OverheadServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("overhead-mcp", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_read_only_with_an_output_schema() {
        let tools = OverheadServer::tool_router().list_all();
        let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
        names.sort();
        assert_eq!(
            names,
            ["aircraft", "frequent_visitors", "live_flight", "live_flights", "pass_track", "recent_passes", "stats"]
        );
        for t in &tools {
            let a = t.annotations.as_ref().expect("annotations");
            assert_eq!(a.read_only_hint, Some(true), "{}", t.name);
            // Only the live tools reach outside the local database.
            assert_eq!(a.open_world_hint, Some(t.name.starts_with("live_")), "{}", t.name);
            assert!(t.output_schema.is_some(), "{} has no output schema", t.name);
            assert!(t.description.as_deref().is_some_and(|d| !d.is_empty()), "{}", t.name);
        }
    }

    #[test]
    fn arguments_have_defaults() {
        let a: RecentPassesArgs = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!((a.hours, a.limit, a.military_only), (24, 50, false));
        let v: FrequentVisitorsArgs = serde_json::from_value(serde_json::json!({ "days": 3 })).unwrap();
        assert_eq!((v.days, v.limit), (3, 20));
    }

    #[test]
    fn range_check_message() {
        assert!(check_range("hours", 24, 1, 720).is_ok());
        let err = check_range("hours", 0, 1, 720).unwrap_err();
        assert_eq!(err.is_error, Some(true));
    }
}
