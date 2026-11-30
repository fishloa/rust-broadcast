//! The MISB ST 0601 payload plug-in: a data-track sample rendered as the
//! UAS Datalink Local Set's values.
//!
//! Everything on the wire is the third-party `misb` crate's: it splits the
//! sample into KLV units, parses the UAS Datalink Local Set (checking its
//! tag-1 Checksum), and decodes each item. This module only maps the result
//! onto the [`PayloadValue`](crate::payload::PayloadValue) vocabulary, so the
//! workspace keeps no ST 0601 framing code of its own.
//!
//! Spec: MISB ST 0601 UAS Datalink Local Set. See
//! `private/specs-verified/misc/misb/st0601-tag-table.md`.

use std::format;
use std::string::{String, ToString};
use std::vec::Vec;

use bytes::Bytes;
use misb::klv;
use misb::st0601::{Packet, Value};
use transmux::error::Result;
use transmux::ir::{CodecConfig, Sample, TrackSpec};
use transmux::payload::{PayloadDecoder, PayloadScalar, PayloadValue};

/// The plug-in name, as `media-doctor check --plugin` selects it and as a
/// read-out line names it.
pub const NAME: &str = "motion-imagery-metadata";

/// The key reporting whether the packet's own tag-1 Checksum matched.
const CHECKSUM_KEY: &str = "checksum_valid";
/// The prefix of an item's key, which carries the ST 0601 tag number.
const TAG_KEY_PREFIX: &str = "tag_";
/// The text a value outside its tag's range decodes to.
const OUT_OF_RANGE: &str = "out_of_range";
/// The text a value that does not fit its tag decodes to.
const INVALID: &str = "invalid";

/// The MISB ST 0601 UAS Datalink Local Set payload plug-in.
///
/// Claims a sample of any `CodecConfig::Data` track whose bytes start with the
/// UAS Datalink Local Set Universal Label; the container identity is
/// irrelevant, so a KLV packet carried over a TS private PES, an MP4 `gpmd`
/// sample entry or a Matroska track decodes the same way.
pub struct St0601Decoder;

impl PayloadDecoder for St0601Decoder {
    fn name(&self) -> &'static str {
        NAME
    }

    fn claims(&self, spec: &TrackSpec, sample: &Sample) -> bool {
        matches!(spec.config, CodecConfig::Data { .. })
            && sample.data.starts_with(&misb::st0601::KEY)
    }

    fn decode(&self, sample: &Sample) -> Result<Vec<PayloadValue>> {
        let packet = sample_packet(sample.data.as_ref())?;
        let mut values: Vec<PayloadValue> = Vec::new();
        for item in packet.items() {
            // Every length in the packet was bounded by the parse above, so an
            // item that still fails is outside this plug-in's claims.
            let item = item.map_err(|_| unclaimed())?;
            values.push(PayloadValue::new(item_key(item.tag), scalar_of(&item)));
        }
        values.push(PayloadValue::new(
            CHECKSUM_KEY,
            PayloadScalar::Boolean(Packet::parse(sample.data.as_ref()).is_ok()),
        ));
        Ok(values)
    }
}

/// The sample's UAS Datalink Local Set, found among the KLV units it carries
/// (a sample may carry more than one) and parsed without a checksum verdict
/// (which is reported as a value, not a decode failure).
fn sample_packet<'a>(data: &'a [u8]) -> Result<Packet<'a>> {
    klv::split(data)
        .find(|unit| unit.key == &misb::st0601::KEY)
        .and_then(|unit| {
            Packet::parse_unverified(unit.raw)
                .ok()
                .map(|(packet, _)| packet)
        })
        .ok_or_else(unclaimed)
}

/// The claim failure for a sample whose bytes are not a UAS Datalink Local Set.
fn unclaimed() -> transmux::Error {
    transmux::Error::InvalidInput("not a MISB ST 0601 UAS Datalink Local Set")
}

/// An item's key: its ST 0601 tag number as `tag_<n>`.
fn item_key(tag: u32) -> String {
    format!("{TAG_KEY_PREFIX}{tag}")
}

/// One item's typed ST 0601 value as an IR scalar.
fn scalar_of(item: &misb::st0601::Item<'_>) -> PayloadScalar {
    match item.value() {
        Value::Float(v) => PayloadScalar::Float(v),
        Value::Uint(v) => PayloadScalar::Unsigned(v),
        Value::Int(v) => PayloadScalar::Integer(v),
        Value::Text(text) => PayloadScalar::Text(text.to_string()),
        Value::Time(micros) => PayloadScalar::Timestamp(micros),
        Value::Security(set) => PayloadScalar::Bytes(Bytes::copy_from_slice(set.body())),
        Value::Vmti(set) => PayloadScalar::Bytes(Bytes::copy_from_slice(set.body())),
        Value::Bytes(bytes) => PayloadScalar::Bytes(Bytes::copy_from_slice(bytes)),
        Value::OutOfRange => PayloadScalar::Text(OUT_OF_RANGE.to_string()),
        Value::Invalid => PayloadScalar::Text(INVALID.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use broadcast_core::timescale::Timescale;
    use transmux::ir::{DataIdentity, TrackId};

    use super::*;

    const WHO: &str = "media_doctor::st0601";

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
            CodecConfig::Vp8 {
                width: 16,
                height: 16,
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
        let mut builder = misb::st0601::Builder::new(micros);
        builder
            .text(misb::st0601::Tag::MissionId, "TRAINING 4")
            .expect("a mission id fits");
        let sample = Sample::timed(Bytes::from(builder.finish()), 0, 0, None);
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
}
