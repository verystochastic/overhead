//! Turns `/v1/flights` query parameters into the area to search.
//!
//! lat/lon win over zip; with neither, the caller gets a 400 that lists the options.

use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::zip;

pub const DEFAULT_RADIUS_NM: f64 = 25.0;
pub const MAX_RADIUS_NM: f64 = 100.0;

/// Raw query parameters, kept as strings so that bad values produce our JSON errors.
#[derive(Debug, Default, Deserialize)]
pub struct ListParams {
    pub lat: Option<String>,
    pub lon: Option<String>,
    pub radius_nm: Option<String>,
    pub zip: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CenterFrom {
    Latlon,
    Zip,
}

/// The area that was searched, echoed back to the caller.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct SearchArea {
    pub center: Center,
    pub center_from: CenterFrom,
    /// The ZIP code used, when the centre came from one.
    pub zip: Option<String>,
    pub radius_nm: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Center {
    pub lat: f64,
    pub lon: f64,
}

const LOCATION_HELP: &str = "give a centre as lat and lon (decimal degrees, e.g. \
lat=40.64&lon=-73.78) or as a 5-digit US zip (e.g. zip=10001); radius_nm is optional \
(default 25, max 100). If both are given, lat/lon is used.";

fn present(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn parse_coord(name: &str, raw: &str, limit: f64) -> Result<f64, ApiError> {
    raw.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && v.abs() <= limit)
        .ok_or_else(|| {
            ApiError::bad_request(
                "invalid_coordinates",
                format!("{name} must be a number between -{limit} and {limit}, got {raw:?}"),
            )
        })
}

pub fn resolve(params: &ListParams) -> Result<SearchArea, ApiError> {
    let radius_nm = match present(&params.radius_nm) {
        None => DEFAULT_RADIUS_NM,
        Some(raw) => raw
            .parse::<f64>()
            .ok()
            .filter(|r| r.is_finite() && *r > 0.0 && *r <= MAX_RADIUS_NM)
            .ok_or_else(|| {
                ApiError::bad_request(
                    "invalid_radius",
                    format!(
                        "radius_nm must be greater than 0 and at most {MAX_RADIUS_NM}, got {raw:?}"
                    ),
                )
            })?,
    };

    match (present(&params.lat), present(&params.lon)) {
        (Some(lat), Some(lon)) => {
            let center = Center {
                lat: parse_coord("lat", lat, 90.0)?,
                lon: parse_coord("lon", lon, 180.0)?,
            };
            return Ok(SearchArea {
                center,
                center_from: CenterFrom::Latlon,
                zip: None,
                radius_nm,
            });
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(ApiError::bad_request(
                "incomplete_coordinates",
                format!("lat and lon must be given together; {LOCATION_HELP}"),
            ));
        }
        (None, None) => {}
    }

    let Some(z) = present(&params.zip) else {
        return Err(ApiError::bad_request(
            "missing_location",
            format!("no search area: {LOCATION_HELP}"),
        ));
    };
    if !zip::is_valid_zip(z) {
        return Err(ApiError::bad_request(
            "invalid_zip",
            format!("zip must be a 5-digit US ZIP code, got {z:?}"),
        ));
    }
    let (lat, lon) = zip::lookup(z).ok_or_else(|| {
        ApiError::not_found(
            "unknown_zip",
            format!(
                "ZIP code {z} is not in the US Census ZCTA table; try a nearby ZIP or use lat/lon"
            ),
        )
    })?;
    Ok(SearchArea {
        center: Center { lat, lon },
        center_from: CenterFrom::Zip,
        zip: Some(z.to_string()),
        radius_nm,
    })
}
