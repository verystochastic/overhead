//! Typed model of the readsb/tar1090 JSON format, which adsb.fi and adsb.lol both serve.
//!
//! The feed is loosely typed: fields come and go per aircraft, and `alt_baro` is either a
//! number or the string `"ground"`. Everything except `hex` is optional, and the odd
//! shapes are turned into Rust types here so the rest of the system never sees raw JSON.

use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Deserializer, Serialize};

/// One API response: every aircraft in range at a single moment.
#[derive(Debug, Clone, Deserialize)]
pub struct Snapshot {
    /// Server time of the snapshot, in milliseconds since the Unix epoch.
    #[serde(rename = "now", deserialize_with = "epoch_millis")]
    pub at: DateTime<Utc>,
    #[serde(rename = "ac", default)]
    pub aircraft: Vec<Aircraft>,
}

/// The state of one aircraft as last heard by the network.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Aircraft {
    /// 24-bit ICAO transponder address as hex. Stable per airframe, so it is the primary key.
    /// A leading `~` marks a non-ICAO (TIS-B) address.
    pub hex: String,
    /// Callsign as broadcast, e.g. `ASA1324`. The feed pads it with spaces; this is trimmed.
    #[serde(default, deserialize_with = "trimmed")]
    pub flight: Option<String>,
    /// Registration (tail number), from the aggregator's aircraft database.
    #[serde(rename = "r", default)]
    pub registration: Option<String>,
    /// ICAO type designator, e.g. `B739`.
    #[serde(rename = "t", default)]
    pub type_code: Option<String>,
    /// Human-readable type, e.g. `BOEING 737-900`. adsb.fi only.
    #[serde(rename = "desc", default)]
    pub description: Option<String>,
    /// Registered owner or operator. adsb.fi only. Suppress for LADD/PIA aircraft.
    #[serde(rename = "ownOp", default)]
    pub owner_operator: Option<String>,
    /// Year of manufacture. adsb.fi only.
    #[serde(default)]
    pub year: Option<String>,
    /// Emitter category, e.g. `A3` (large) or `A7` (rotorcraft).
    #[serde(default)]
    pub category: Option<String>,
    #[serde(rename = "dbFlags", default)]
    pub flags: Flags,

    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    #[serde(default)]
    pub alt_baro: Option<Altitude>,
    /// Ground speed, knots.
    #[serde(default)]
    pub gs: Option<f64>,
    /// Track over ground, degrees true.
    #[serde(default)]
    pub track: Option<f64>,
    /// Vertical rate from barometric altitude, feet per minute.
    #[serde(default)]
    pub baro_rate: Option<i32>,
    #[serde(default)]
    pub squawk: Option<String>,
    #[serde(default)]
    pub emergency: Option<String>,
    /// Distance from the query point, nautical miles. Present on point/radius queries.
    #[serde(rename = "dst", default)]
    pub distance_nm: Option<f64>,
    /// Seconds since the position was last updated.
    #[serde(default)]
    pub seen_pos: Option<f64>,
}

impl Aircraft {
    /// When the current position was received, if there is one.
    pub fn position_time(&self, snapshot_at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let age = self.seen_pos?;
        self.lat?;
        self.lon?;
        Some(snapshot_at - chrono::Duration::milliseconds((age * 1000.0).round() as i64))
    }

    /// Altitude in feet, or `None` if on the ground or unknown.
    pub fn altitude_ft(&self) -> Option<i32> {
        match self.alt_baro {
            Some(Altitude::Feet(ft)) => Some(ft),
            _ => None,
        }
    }

    pub fn on_ground(&self) -> bool {
        matches!(self.alt_baro, Some(Altitude::Ground))
    }

    /// True for emergency squawks (7500 hijack, 7600 radio failure, 7700 general)
    /// or any declared emergency status other than `none`.
    pub fn is_emergency(&self) -> bool {
        matches!(self.squawk.as_deref(), Some("7500" | "7600" | "7700"))
            || self.emergency.as_deref().is_some_and(|e| e != "none")
    }
}

/// Barometric altitude: a number of feet, or the literal `"ground"`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Altitude {
    Feet(i32),
    Ground,
}

impl<'de> Deserialize<'de> for Altitude {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Num(f64),
            Text(String),
        }
        match Raw::deserialize(d)? {
            Raw::Num(n) => Ok(Altitude::Feet(n.round() as i32)),
            Raw::Text(s) if s == "ground" => Ok(Altitude::Ground),
            Raw::Text(s) => Err(serde::de::Error::custom(format!(
                "unexpected alt_baro {s:?}"
            ))),
        }
    }
}

/// The aggregator's `dbFlags` bitmask.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Flags(pub u32);

impl Flags {
    pub const MILITARY: u32 = 1;
    pub const INTERESTING: u32 = 2;
    /// FAA Privacy ICAO Address programme.
    pub const PIA: u32 = 4;
    /// FAA Limiting Aircraft Data Displayed programme.
    pub const LADD: u32 = 8;

    pub fn military(self) -> bool {
        self.0 & Self::MILITARY != 0
    }
    pub fn interesting(self) -> bool {
        self.0 & Self::INTERESTING != 0
    }
    /// The owner asked for this aircraft not to be publicly identified (LADD or PIA).
    /// Owner and operator details must not be shown for it.
    pub fn privacy_requested(self) -> bool {
        self.0 & (Self::PIA | Self::LADD) != 0
    }
}

fn epoch_millis<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<Utc>, D::Error> {
    let ms = f64::deserialize(d)? as i64;
    Utc.timestamp_millis_opt(ms)
        .single()
        .ok_or_else(|| serde::de::Error::custom(format!("timestamp out of range: {ms}")))
}

fn trimmed<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty()))
}
