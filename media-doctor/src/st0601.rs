//! The MISB ST 0601 payload plug-in: a data-track sample rendered as the
//! UAS Datalink Local Set's values.
//!
//! Everything on the wire comes from `motion-imagery-metadata`, reached
//! through [`Sample::misb`](transmux::ir::Sample::misb): it frames the packet,
//! reports the tag-1 Checksum verdict and decodes each item. This module only
//! maps the result onto the
//! [`PayloadValue`](transmux::payload::PayloadValue) vocabulary, so the
//! workspace keeps no ST 0601 framing code of its own.
//!
//! Spec: MISB ST 0601 UAS Datalink Local Set. See
//! `private/specs-verified/misc/misb/st0601-tag-table.md`.

use std::format;
use std::string::{String, ToString};
use std::vec::Vec;

use bytes::Bytes;
use motion_imagery_metadata::{St0601Checksum, St0601Value};
use transmux::error::Result;
use transmux::ir::{CodecConfig, Sample, TrackSpec};
use transmux::payload::{PayloadDecoder, PayloadScalar, PayloadValue};

/// The plug-in name, as `media-doctor check --plugin` selects it and as a
/// read-out line names it.
pub const NAME: &str = "motion-imagery-metadata";

/// The key reporting the packet's own tag-1 Checksum verdict.
const CHECKSUM_KEY: &str = "checksum_valid";
/// The prefix of an item's key, which carries the ST 0601 tag number.
const TAG_KEY_PREFIX: &str = "tag_";
/// The text a value outside its tag's range decodes to.
const OUT_OF_RANGE: &str = "out_of_range";
/// The text a value that does not fit its tag decodes to.
const INVALID: &str = "invalid";

/// The MISB ST 0601 UAS Datalink Local Set payload plug-in.
///
/// Claims a data-track sample transmux reads as an ST 0601 packet
/// ([`Sample::misb`](transmux::ir::Sample::misb)): a whole KLV packet or the Local Set value alone. The
/// container identity is irrelevant, so a packet carried over a TS private
/// PES, an MP4 `gpmd` sample entry or a Matroska track decodes the same way.
pub(crate) struct St0601Decoder;

impl PayloadDecoder for St0601Decoder {
    fn name(&self) -> &'static str {
        NAME
    }

    fn claims(&self, spec: &TrackSpec, sample: &Sample) -> bool {
        matches!(spec.config, CodecConfig::Data { .. }) && sample.misb().is_some()
    }

    fn decode(&self, sample: &Sample) -> Result<Vec<PayloadValue>> {
        let claimed = sample.misb().ok_or_else(unclaimed)?;
        let packet = claimed.map_err(|_| unclaimed_packet())?;
        let mut values: Vec<PayloadValue> = Vec::new();
        for item in packet.items() {
            let item = item.map_err(|_| unclaimed_packet())?;
            values.push(PayloadValue::new(
                item_key(item.tag()),
                scalar_of(item.value()),
            ));
        }
        values.push(PayloadValue::new(
            CHECKSUM_KEY,
            PayloadScalar::Boolean(matches!(packet.checksum(), St0601Checksum::Valid)),
        ));
        Ok(values)
    }
}

/// The claim failure for a sample whose bytes are not a UAS Datalink Local Set.
fn unclaimed() -> transmux::Error {
    transmux::Error::InvalidInput("not a MISB ST 0601 UAS Datalink Local Set")
}

/// A KLV packet with the Local Set key that could not be framed.
fn unclaimed_packet() -> transmux::Error {
    transmux::Error::InvalidInput("malformed MISB ST 0601 UAS Datalink Local Set")
}

/// An item's key: its ST 0601 tag number as `tag_<n>`.
fn item_key(tag: u32) -> String {
    format!("{TAG_KEY_PREFIX}{tag}")
}

/// One item's typed ST 0601 value as an IR scalar.
fn scalar_of(value: St0601Value<'_>) -> PayloadScalar {
    match value {
        St0601Value::Number(v) => PayloadScalar::Float(v),
        St0601Value::Unsigned(v) => PayloadScalar::Unsigned(v),
        St0601Value::Signed(v) => PayloadScalar::Integer(v),
        St0601Value::Text(text) => PayloadScalar::Text(text.to_string()),
        St0601Value::Time(ts) => timestamp_scalar(ts.as_microsecond()),
        St0601Value::Nested(set) => PayloadScalar::Bytes(Bytes::copy_from_slice(set.raw())),
        St0601Value::Pack(pack) => PayloadScalar::Bytes(Bytes::copy_from_slice(pack.raw())),
        St0601Value::Bytes(bytes) => PayloadScalar::Bytes(Bytes::copy_from_slice(bytes)),
        St0601Value::OutOfRange => PayloadScalar::Text(OUT_OF_RANGE.to_string()),
        St0601Value::Invalid => PayloadScalar::Text(INVALID.to_string()),
        _ => PayloadScalar::Text(INVALID.to_string()),
    }
}

/// A timestamp the read-out cannot state as microseconds since the epoch is
/// `INVALID`, never a clamped zero.
fn timestamp_scalar(micros: i64) -> PayloadScalar {
    u64::try_from(micros)
        .map(PayloadScalar::Timestamp)
        .unwrap_or_else(|_| PayloadScalar::Text(INVALID.to_string()))
}

#[cfg(test)]
mod tests {
    use broadcast_core::ids::TrackId;
    use broadcast_core::timescale::Timescale;
    use transmux::ir::DataIdentity;

    use super::*;

    const WHO: &str = "media_doctor::st0601";
    /// MISB ST 0601 §7 Table 1's UAS Datalink Local Set Universal Label.
    const LOCAL_SET_KEY: [u8; 16] = [
        0x06, 0x0E, 0x2B, 0x34, 0x02, 0x0B, 0x01, 0x01, 0x0E, 0x01, 0x03, 0x01, 0x01, 0x00, 0x00,
        0x00,
    ];
    /// MISB ST 0601 §6 tag 3, Mission ID.
    const TAG_MISSION_ID: u8 = 3;
    const MISSION_ID: &[u8] = b"TRAINING 4";
    /// The tag-1 item's own bytes: its tag, its value length and the value.
    const CHECKSUM_ITEM_LEN: usize = 1 + 1 + CHECKSUM_LEN;
    /// MISB ST 0601 §6 tag 1, Checksum.
    const TAG_CHECKSUM: u8 = 1;
    /// The Checksum's value width in bytes.
    const CHECKSUM_LEN: usize = 2;
    /// MISB ST 0601 §6 tag 2, Precision Time Stamp.
    const TAG_PRECISION_TIMESTAMP: u8 = 2;
    /// The Precision Time Stamp's value width in bytes.
    const PRECISION_TIMESTAMP_LEN: usize = 8;

    fn timescale() -> Timescale {
        Timescale::try_new(90_000).expect("90 kHz")
    }

    fn data_spec() -> TrackSpec {
        TrackSpec::new(
            TrackId::new(1),
            timescale(),
            CodecConfig::Data {
                identity: DataIdentity::Mp4 {
                    handler: *b"meta",
                    sample_entry: Bytes::new(),
                },
            },
        )
    }

    fn value<'a>(values: &'a [PayloadValue], key: &str) -> &'a PayloadScalar {
        values
            .iter()
            .find(|v| v.key == key)
            .map(|v| &v.value)
            .unwrap_or_else(|| panic!("no `{key}` value in {values:?}"))
    }

    fn float(values: &[PayloadValue], key: &str) -> f64 {
        match value(values, key) {
            PayloadScalar::Float(v) => *v,
            other => panic!("`{key}`: expected a Float, got {other:?}"),
        }
    }

    /// A UAS Datalink Local Set built for this test alone: the Precision Time
    /// Stamp, `MISSION_ID` as the Mission ID, and the tag-1 Checksum. The
    /// workspace decodes ST 0601 through `motion-imagery-metadata`, which does
    /// not write packets, so the serializer these tests need lives here.
    fn local_set(micros: u64, mission_id: &[u8]) -> Vec<u8> {
        let mut value = Vec::new();
        value.push(TAG_PRECISION_TIMESTAMP);
        value.push(PRECISION_TIMESTAMP_LEN as u8);
        value.extend_from_slice(&micros.to_be_bytes());
        value.push(TAG_MISSION_ID);
        value.push(mission_id.len() as u8);
        value.extend_from_slice(mission_id);
        let mut packet = LOCAL_SET_KEY.to_vec();
        packet.push((value.len() + CHECKSUM_ITEM_LEN) as u8);
        packet.extend_from_slice(&value);
        packet.push(TAG_CHECKSUM);
        packet.push(CHECKSUM_LEN as u8);
        let checksum = (running_sum(&packet) & u32::from(u16::MAX)) as u16;
        packet.extend_from_slice(&checksum.to_be_bytes());
        packet
    }

    /// MISB ST 0601 §7.1's running sum: each byte is added at its own byte
    /// position, the lower 16 bits kept.
    fn running_sum(bytes: &[u8]) -> u32 {
        const BITS: usize = 8;
        let mut sum = 0u32;
        for (i, byte) in bytes.iter().enumerate() {
            sum = sum.wrapping_add(u32::from(*byte) << (BITS * ((i + 1) % 2)));
        }
        sum
    }

    /// A real ST 0601 packet reads back as its published values, checksum
    /// included.
    #[test]
    fn the_plug_in_reads_the_published_example_values() {
        let Some(packet) =
            test_fixtures::require_bytes("misb/DynamicOnlyMISMMSPacketData.bin", WHO)
        else {
            return;
        };
        let sample = Sample::timed(Bytes::from(packet), 0, 0, None);
        let values = St0601Decoder
            .decode(&sample)
            .expect("decode a real ST 0601 packet");
        assert_eq!(
            value(&values, "checksum_valid"),
            &PayloadScalar::Boolean(true)
        );
        assert!(
            (float(&values, "tag_5") - 159.974_365).abs() < 0.01,
            "tag 5"
        );
        assert!(
            (float(&values, "tag_13") - 60.176_822_966).abs() < 0.01,
            "tag 13"
        );
        assert!(
            matches!(value(&values, "tag_2"), PayloadScalar::Timestamp(_)),
            "the Precision Time Stamp decodes as an instant"
        );
    }

    /// A packet whose checksum a sender edited is still decoded, and says so.
    #[test]
    fn an_invalid_checksum_is_reported_not_refused() {
        let Some(packet) =
            test_fixtures::require_bytes("misb/DynamicConstantMISMMSPacketData.bin", WHO)
        else {
            return;
        };
        let sample = Sample::timed(Bytes::from(packet), 0, 0, None);
        let values = St0601Decoder
            .decode(&sample)
            .expect("decode a real ST 0601 packet");
        assert!(!values.is_empty(), "the sample's items still decode");
        assert_eq!(
            value(&values, "checksum_valid"),
            &PayloadScalar::Boolean(false)
        );
    }

    /// A packet is claimed only when a data track carries the Universal Label.
    #[test]
    fn only_a_data_track_carrying_the_label_is_claimed() {
        let Some(packet) =
            test_fixtures::require_bytes("misb/DynamicOnlyMISMMSPacketData.bin", WHO)
        else {
            return;
        };
        let sample = Sample::timed(Bytes::from(packet), 0, 0, None);
        assert!(St0601Decoder.claims(&data_spec(), &sample));
        assert!(!St0601Decoder.claims(
            &data_spec(),
            &Sample::timed(Bytes::from_static(&[0u8; 8]), 0, 0, None)
        ));
        let video = TrackSpec::new(
            TrackId::new(2),
            timescale(),
            CodecConfig::Vorbis {
                codec_private: Vec::new(),
                channels: 2,
                sample_rate: 48_000,
            },
        );
        assert!(!St0601Decoder.claims(&video, &sample));
    }

    /// A sample that is not a UAS Datalink Local Set is a decode failure, not
    /// a panic or an empty read-out.
    #[test]
    fn a_sample_that_is_not_a_local_set_is_refused() {
        let sample = Sample::timed(Bytes::from_static(&[0u8; 32]), 0, 0, None);
        assert!(
            St0601Decoder.decode(&sample).is_err(),
            "no Universal Label, no read-out"
        );
    }

    /// Every item is keyed by its own tag number, and only the checksum
    /// verdict names the tag-1 item.
    #[test]
    fn every_item_is_keyed_by_its_tag_number() {
        let micros = 1_245_257_585_099_653u64;
        let sample = Sample::timed(Bytes::from(local_set(micros, MISSION_ID)), 0, 0, None);
        let values = St0601Decoder.decode(&sample).expect("decode");
        assert_eq!(
            value(&values, "tag_2"),
            &PayloadScalar::Timestamp(micros),
            "the Precision Time Stamp decodes as an instant"
        );
        assert_eq!(
            value(&values, "tag_3"),
            &PayloadScalar::Text("TRAINING 4".to_string()),
            "the Mission ID decodes as its text"
        );
        assert_eq!(
            value(&values, "checksum_valid"),
            &PayloadScalar::Boolean(true)
        );
        assert_eq!(
            values.iter().filter(|v| v.key == "checksum_valid").count(),
            1,
            "the checksum item is reported once, as the validity flag"
        );
    }

    /// A second, unrelated KLV unit that precedes the ST 0601 Local Set.
    fn other_unit() -> Vec<u8> {
        let mut unit = vec![0x06, 0x0E, 0x2B, 0x34, 0x01, 0x01, 0x01, 0x01];
        unit.extend_from_slice(&[0u8; 8]);
        unit.push(0x01);
        unit.push(b'X');
        unit
    }

    /// The plug-in still finds the ST 0601 packet when it is not first.
    #[test]
    fn the_st0601_unit_is_found_after_another_klv_unit() {
        let micros = 1_245_257_585_099_653u64;
        let mut bytes = other_unit();
        bytes.extend_from_slice(&local_set(micros, MISSION_ID));
        let sample = Sample::timed(Bytes::from(bytes), 0, 0, None);
        assert!(St0601Decoder.claims(&data_spec(), &sample));
        let values = St0601Decoder
            .decode(&sample)
            .expect("decode the second unit");
        assert_eq!(value(&values, "tag_2"), &PayloadScalar::Timestamp(micros));
        assert_eq!(
            value(&values, "tag_3"),
            &PayloadScalar::Text("TRAINING 4".to_string())
        );
        assert_eq!(
            value(&values, "checksum_valid"),
            &PayloadScalar::Boolean(true)
        );
    }

    /// A negative Precision Time Stamp is never clamped to the epoch.
    #[test]
    fn a_negative_timestamp_is_invalid_not_clamped() {
        assert_eq!(
            timestamp_scalar(-1),
            PayloadScalar::Text(INVALID.to_string())
        );
        assert_eq!(timestamp_scalar(42), PayloadScalar::Timestamp(42));
    }
}
