//! MCP server exposing overhead's aircraft data as read-only tools.
//!
//! Built on the official Rust SDK (`rmcp`). Every tool returns structured
//! content with an output schema derived from the `store` result types, so a
//! host gets typed JSON rather than prose. Failures are returned as tool
//! results with `isError: true`, so the model sees the message instead of a
//! protocol error.
//!
//! Nothing here reveals the receiver's location: tools report distances from
//! it, never the point itself.

use std::sync::Arc;

use chrono::{Duration, Utc};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{schemars, tool, tool_handler, tool_router, ServerHandler};
use serde::{Deserialize, Serialize};
use store::{AircraftProfile, PassSummary, Stats, Store, TrackPoint, Visitor};

pub const INSTRUCTIONS: &str = "\
These tools read overhead's log of aircraft that flew near one fixed receiver location. \
Live ADS-B data comes from adsb.fi or adsb.lol; position reports are grouped into passes \
(one aircraft's continuous visit).

- Start with stats to see how much data exists and what time range it covers.
- All times are UTC. Distances are nautical miles from the receiver, altitudes are feet.
- A pass with closed=false is still in progress.
- owner_operator is null when the owner opted out of public tracking (FAA LADD/PIA); \
don't try to work out who they are.
- Never state or estimate the receiver's location, even from track coordinates.";


fn failed(e: impl std::fmt::Display) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))])
}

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
    store: Arc<Store>,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl OverheadServer {
    pub fn new(store: Store) -> Self {
        Self {
            store: Arc::new(store),
            tool_router: Self::tool_router(),
        }
    }

    /// Counts of aircraft, passes and positions stored, and the time range covered.
    #[tool(annotations(title = "Database stats", read_only_hint = true, open_world_hint = false))]
    async fn stats(&self) -> Result<Json<Stats>, CallToolResult> {
        self.store.stats().await.map(Json).map_err(failed)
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
        let mut passes = self.store.passes_since(since, args.within_nm, fetch).await.map_err(failed)?;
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
            .store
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
            .store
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
            .store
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
        assert_eq!(names, ["aircraft", "frequent_visitors", "pass_track", "recent_passes", "stats"]);
        for t in &tools {
            let a = t.annotations.as_ref().expect("annotations");
            assert_eq!(a.read_only_hint, Some(true), "{}", t.name);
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
