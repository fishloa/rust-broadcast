//! The serialised form of a damage report is tool output (JSON events, CLI
//! reports), so it is pinned: enums as `snake_case` tokens, the cause as a
//! tagged structure rather than its message text, ids and ranges as numbers.

use broadcast_core::damage::{Damage, DamageKind, MediaTimeRange, Severity};
use broadcast_core::error::{BufferTooShort, WireError};
use broadcast_core::ids::TrackId;
use broadcast_core::range::ByteRange;

#[test]
fn a_full_damage_report_serialises_to_its_pinned_form() {
    let damage = Damage::new(
        DamageKind::MediaUnitDropped,
        Severity::Degraded,
        "PES packet",
    )
    .with_byte_range(ByteRange::new(1_880, 188))
    .with_track(TrackId::new(3))
    .with_media_time(MediaTimeRange::new(
        broadcast_core::timescale!(90_000),
        900,
        1_800,
    ))
    .with_ordinal(7)
    .with_count(2)
    .with_fourcc(*b"trun")
    .with_cause(WireError::from(BufferTooShort::new(188, 100, "PES packet")))
    .with_recoverable_bytes(true);
    let json = serde_json::to_value(&damage).expect("a damage report serialises");
    assert_eq!(
        json,
        serde_json::json!({
            "kind": "media_unit_dropped",
            "severity": "degraded",
            "location": {
                "byte_range": { "offset": 1880, "len": 188 },
                "track": 3,
                "media_time": { "timescale": 90000, "start": 900, "end": 1800 },
                "ordinal": 7,
                "count": 2
            },
            "what": "PES packet",
            "fourcc": [116, 114, 117, 110],
            "cause": { "kind": "buffer_too_short", "need": 188, "have": 100, "what": "PES packet" },
            "recoverable_bytes": true
        })
    );
}

#[test]
fn a_byte_range_round_trips_through_its_pinned_form() {
    let range = ByteRange::new(1_880, 188);
    let json = serde_json::to_value(range).expect("serialises");
    assert_eq!(json, serde_json::json!({ "offset": 1880, "len": 188 }));
    assert_eq!(
        serde_json::from_value::<ByteRange>(json).expect("reads"),
        range
    );
}
