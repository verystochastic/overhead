//! HTTP JSON API over live ADS-B data.
//!
//! - `GET /v1/flights/{icao_hex}`: one aircraft, live, with a cached Claude summary.
//! - `GET /v1/flights?lat=&lon=&radius_nm=` or `?zip=`: aircraft in an area.
//! - `GET /health`: liveness, never paid.
//!
//! Handlers are thin: they parse the request, call [`FlightService`] and serialise the
//! result. [`v1_routes`] is returned as its own `Router` so a payment layer (for example
//! x402) can be added with `.layer(...)` on the paid routes only:
//!
//! ```ignore
//! let app = api::router_with(svc, |v1| v1.layer(payment_layer));
//! ```

pub mod cache;
pub mod category;
pub mod classify;
pub mod error;
pub mod query;
pub mod service;
pub mod zip;

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderName, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

pub use error::ApiError;
pub use service::{Config, FlightService};

type Svc = Arc<FlightService>;

async fn flight(
    State(svc): State<Svc>,
    Path(icao_hex): Path<String>,
) -> Result<Response, ApiError> {
    Ok(Json(svc.flight(&icao_hex).await?).into_response())
}

async fn flights(
    State(svc): State<Svc>,
    params: Result<Query<query::ListParams>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(params) =
        params.map_err(|e| ApiError::bad_request("invalid_query", e.body_text()))?;
    let search = query::resolve(&params)?;
    Ok(Json(svc.flights(search).await?).into_response())
}

async fn health(State(svc): State<Svc>) -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "provider": svc.source_name(),
        "cached_classifications": svc.cached_classifications(),
    }))
}

async fn not_found() -> ApiError {
    ApiError::not_found(
        "no_such_route",
        "unknown path; see GET /v1/flights and GET /v1/flights/{icao_hex}",
    )
}

/// The paid routes, without state applied, so a caller can layer middleware on them.
pub fn v1_routes() -> Router<Svc> {
    Router::new()
        .route("/v1/flights", get(flights))
        .route("/v1/flights/{icao_hex}", get(flight))
}

/// The whole app, with `wrap_v1` applied to the `/v1` routes only (for example a
/// payment layer).
pub fn router_with(svc: Svc, wrap_v1: impl FnOnce(Router<Svc>) -> Router<Svc>) -> Router {
    let attribution = HeaderValue::from_str(&format!("Live data from {}", svc.source_name()))
        .unwrap_or(HeaderValue::from_static("Live ADS-B data"));
    Router::new()
        .route("/health", get(health))
        .merge(wrap_v1(v1_routes()))
        .fallback(not_found)
        .layer(axum::middleware::map_response(move |mut res: Response| {
            let attribution = attribution.clone();
            async move {
                res.headers_mut()
                    .insert(HeaderName::from_static("x-data-attribution"), attribution);
                res
            }
        }))
        .with_state(svc)
}

pub fn router(svc: Svc) -> Router {
    router_with(svc, |v1| v1)
}
