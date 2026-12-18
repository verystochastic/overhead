//! Rule-based flight category.
//!
//! Every aircraft gets a category from these rules, with no model call, so listing
//! hundreds of aircraft stays cheap. The single-flight endpoint may refine it with
//! Claude's classification.

use adsb::Aircraft;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Commercial,
    Military,
    GeneralAviation,
    Cargo,
    Unknown,
}

impl Category {
    pub const ALL: [&'static str; 5] = [
        "commercial",
        "military",
        "general_aviation",
        "cargo",
        "unknown",
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Category::Commercial => "commercial",
            Category::Military => "military",
            Category::GeneralAviation => "general_aviation",
            Category::Cargo => "cargo",
            Category::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "commercial" => Some(Category::Commercial),
            "military" => Some(Category::Military),
            "general_aviation" => Some(Category::GeneralAviation),
            "cargo" => Some(Category::Cargo),
            "unknown" => Some(Category::Unknown),
            _ => None,
        }
    }
}

/// ICAO airline designators of mainly-cargo operators.
const CARGO_AIRLINES: &[&str] = &[
    "FDX", // FedEx
    "UPS", // UPS Airlines
    "GTI", // Atlas Air
    "ABX", // ABX Air
    "ATN", // Air Transport International
    "CKS", // Kalitta Air
    "PAC", // Polar Air Cargo
    "CLX", // Cargolux
    "BOX", // AeroLogic
    "DHK", // DHL Air UK
    "DHX", // DHL International
    "BCS", // European Air Transport (DHL)
    "GEC", // Lufthansa Cargo
    "CAO", // Air China Cargo
    "CKK", // China Cargo Airlines
    "ABW", // AirBridgeCargo
    "CJT", // Cargojet
    "WGN", // Western Global
    "NCR", // National Airlines
    "KYE", // Sky Lease Cargo
    "SOO", // Southern Air
    "AJT", // Amerijet
    "MTN", // Mountain Air Cargo
    "WIG", // Wiggins Airways
];

/// Words in an operator name that mark a cargo operator.
const CARGO_OPERATOR_WORDS: &[&str] = &["CARGO", "FREIGHT", "FEDERAL EXPRESS", "UNITED PARCEL"];

/// An ICAO airline-style callsign: three letters then a flight number, e.g. `DAL1234`.
fn airline_prefix(callsign: &str) -> Option<&str> {
    let bytes = callsign.as_bytes();
    if bytes.len() < 4 || bytes.len() > 7 {
        return None;
    }
    let (prefix, number) = callsign.split_at(3);
    let prefix_ok = prefix.bytes().all(|b| b.is_ascii_uppercase());
    let number_ok =
        number.as_bytes()[0].is_ascii_digit() && number.bytes().all(|b| b.is_ascii_alphanumeric());
    (prefix_ok && number_ok).then_some(prefix)
}

pub fn categorize(ac: &Aircraft) -> Category {
    if ac.flags.military() {
        return Category::Military;
    }
    let operator = ac
        .owner_operator
        .as_deref()
        .unwrap_or("")
        .to_ascii_uppercase();
    if CARGO_OPERATOR_WORDS.iter().any(|w| operator.contains(w)) {
        return Category::Cargo;
    }
    if let Some(prefix) = ac.flight.as_deref().and_then(airline_prefix) {
        if CARGO_AIRLINES.contains(&prefix) {
            return Category::Cargo;
        }
        return Category::Commercial;
    }
    // Emitter categories: A1 light, A2 small, A7 rotorcraft, B1 glider,
    // B2 lighter-than-air, B4 ultralight, B6 drone.
    match ac.category.as_deref() {
        Some("A1" | "A2" | "A7" | "B1" | "B2" | "B4" | "B6") => Category::GeneralAviation,
        _ => Category::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ac(flight: Option<&str>, category: Option<&str>, flags: u32) -> Aircraft {
        serde_json::from_value(serde_json::json!({
            "hex": "abc123",
            "flight": flight,
            "category": category,
            "dbFlags": flags,
        }))
        .unwrap()
    }

    #[test]
    fn rules() {
        assert_eq!(
            categorize(&ac(Some("RCH123"), Some("A5"), 1)),
            Category::Military
        );
        assert_eq!(
            categorize(&ac(Some("FDX1234"), Some("A5"), 0)),
            Category::Cargo
        );
        assert_eq!(
            categorize(&ac(Some("UPS2"), Some("A5"), 0)),
            Category::Cargo
        );
        assert_eq!(
            categorize(&ac(Some("DAL1234"), Some("A3"), 0)),
            Category::Commercial
        );
        assert_eq!(
            categorize(&ac(Some("MXY101"), Some("A3"), 0)),
            Category::Commercial
        );
        assert_eq!(
            categorize(&ac(Some("N12345"), Some("A1"), 0)),
            Category::GeneralAviation
        );
        assert_eq!(
            categorize(&ac(None, Some("A7"), 0)),
            Category::GeneralAviation
        );
        assert_eq!(categorize(&ac(None, None, 0)), Category::Unknown);
        assert_eq!(
            categorize(&ac(Some("N12345"), Some("A3"), 0)),
            Category::Unknown
        );
    }

    #[test]
    fn operator_name_marks_cargo() {
        let mut a = ac(Some("N123FE"), Some("A3"), 0);
        a.owner_operator = Some("Federal Express Corp".into());
        assert_eq!(categorize(&a), Category::Cargo);
    }
}
