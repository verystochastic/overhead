//! Offline US ZIP code to coordinates lookup.
//!
//! The table is the US Census Bureau 2024 Gazetteer ZCTA file (ZIP Code Tabulation
//! Areas, public domain), reduced to `zip,lat,lon` of each area's internal point and
//! compiled into the binary. ZCTAs approximate USPS ZIP codes: ZIPs that only serve
//! PO boxes or single buildings may have no ZCTA and are reported as unknown.

use std::collections::HashMap;
use std::sync::OnceLock;

static ZCTA_CSV: &str = include_str!("../data/zcta.csv");

fn table() -> &'static HashMap<&'static str, (f64, f64)> {
    static TABLE: OnceLock<HashMap<&'static str, (f64, f64)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        ZCTA_CSV
            .lines()
            .filter_map(|line| {
                let mut parts = line.split(',');
                let zip = parts.next()?;
                let lat = parts.next()?.parse().ok()?;
                let lon = parts.next()?.parse().ok()?;
                Some((zip, (lat, lon)))
            })
            .collect()
    })
}

/// True for a 5-digit string. ZIP+4 and other forms are not accepted.
pub fn is_valid_zip(zip: &str) -> bool {
    zip.len() == 5 && zip.bytes().all(|b| b.is_ascii_digit())
}

/// The centre (latitude, longitude) of a 5-digit ZIP code, if the table has it.
pub fn lookup(zip: &str) -> Option<(f64, f64)> {
    if !is_valid_zip(zip) {
        return None;
    }
    table().get(zip).copied()
}

/// Number of ZIP codes in the bundled table.
pub fn table_len() -> usize {
    table().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_zips_resolve_to_their_area() {
        let (lat, lon) = lookup("10001").expect("Manhattan");
        assert!(
            (lat - 40.75).abs() < 0.05 && (lon + 74.0).abs() < 0.05,
            "{lat},{lon}"
        );
        let (lat, lon) = lookup("90210").expect("Beverly Hills");
        assert!(
            (lat - 34.10).abs() < 0.05 && (lon + 118.41).abs() < 0.05,
            "{lat},{lon}"
        );
        // Leading zeros are kept: Puerto Rico.
        assert!(lookup("00601").is_some());
    }

    #[test]
    fn table_is_complete() {
        assert!(table_len() > 33_000, "only {} rows", table_len());
    }

    #[test]
    fn malformed_and_unknown_zips_are_none() {
        for z in ["", "1234", "123456", "1000a", "10001-1234", " 10001"] {
            assert!(!is_valid_zip(z), "{z:?}");
            assert!(lookup(z).is_none(), "{z:?}");
        }
        assert!(is_valid_zip("00000"));
        assert!(lookup("00000").is_none());
    }
}
