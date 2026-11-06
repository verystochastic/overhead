use adsb::{Altitude, Snapshot};

const FIXTURE: &str = include_str!("fixtures/adsbfi_point.json");

#[test]
fn parses_real_response_shape() {
    let snap: Snapshot = serde_json::from_str(FIXTURE).unwrap();
    assert_eq!(snap.aircraft.len(), 5);
    assert_eq!(snap.at.timestamp_millis(), 1793978562002);

    let airliner = &snap.aircraft[0];
    assert_eq!(
        airliner.flight.as_deref(),
        Some("ASA1324"),
        "callsign padding is trimmed"
    );
    assert_eq!(airliner.registration.as_deref(), Some("N294AK"));
    assert_eq!(airliner.alt_baro, Some(Altitude::Feet(850)));
    assert!(!airliner.flags.privacy_requested());
    let t = airliner.position_time(snap.at).unwrap();
    assert_eq!((snap.at - t).num_milliseconds(), 357);
}

#[test]
fn ground_altitude_and_privacy_flags() {
    let snap: Snapshot = serde_json::from_str(FIXTURE).unwrap();
    let private = &snap.aircraft[1];
    assert!(private.on_ground());
    assert_eq!(private.altitude_ft(), None);
    assert!(private.flags.privacy_requested());
    assert!(!private.flags.military());
}

#[test]
fn military_and_emergency() {
    let snap: Snapshot = serde_json::from_str(FIXTURE).unwrap();
    let c17 = &snap.aircraft[2];
    assert!(c17.flags.military());
    assert!(c17.is_emergency());
    assert!(!snap.aircraft[0].is_emergency());
}

#[test]
fn sparse_records_parse() {
    let snap: Snapshot = serde_json::from_str(FIXTURE).unwrap();
    let tisb = &snap.aircraft[3];
    assert!(tisb.hex.starts_with('~'));
    assert_eq!(tisb.registration, None);
    let no_position = &snap.aircraft[4];
    assert_eq!(no_position.position_time(snap.at), None);
}

#[test]
fn rejects_unknown_altitude_text() {
    let bad = r#"{"now": 0, "ac": [{"hex": "abc", "alt_baro": "high"}]}"#;
    assert!(serde_json::from_str::<Snapshot>(bad).is_err());
}

#[test]
fn empty_area_has_no_aircraft_field() {
    let snap: Snapshot = serde_json::from_str(r#"{"now": 1, "msg": "No error"}"#).unwrap();
    assert!(snap.aircraft.is_empty());
}
