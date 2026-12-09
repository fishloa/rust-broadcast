//! Spec-only MP4RA codes: syntax-table vectors, byte-exact round trips and
//! typed short-input errors. No fixture is used or implied: every byte here
//! is derived from the specification transcription named on each type.
//!
//! The generic sample-entry dispatch is exercised as well, so an entry
//! cannot be typed in its own module but left opaque in `stsd`.

use broadcast_core::{Parse, ParseWith, Serialize};
use isobmff::atsc_event::{EventDeliveryEnvelope, EventInformationBox};
use isobmff::coverage::mp4ra::SPEC_ONLY;
use isobmff::error::Error;
use isobmff::hint::{
    ReceivedCryptoContextIdBox, ReceivedCryptoIpVersion, RtpEntryChild, RtpSampleEntry,
};
use isobmff::metadata::id3::{Id3v2Box, Id3v2Data};
use isobmff::metadata::udta::{Udta, UdtaChild};
use isobmff::oma_drm::{ContentIdBox, OmaUriBox, UriBoxKind};
use isobmff::onvif_export::{CorrectStartTimeBox, SurveillanceExportBox};
use isobmff::watermark::WMPaceInfoBox;
use std::panic::{AssertUnwindSafe, catch_unwind};

fn boxed(code: [u8; 4], body: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + body.len()).expect("test box fits u32");
    let mut out = size.to_be_bytes().to_vec();
    out.extend_from_slice(&code);
    out.extend_from_slice(body);
    out
}

fn full(version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut out = vec![version];
    out.extend_from_slice(&flags.to_be_bytes()[1..]);
    out.extend_from_slice(body);
    out
}

fn round_trip<'a, T>(bytes: &'a [u8]) -> T
where
    T: Parse<'a, Error = Error> + Serialize<Error = Error>,
{
    let parsed = T::parse(bytes).expect("spec-only vector parses");
    let mut out = vec![0u8; parsed.serialized_len()];
    let written = parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(&out[..written], bytes, "byte-exact round trip");
    parsed
}

fn truncated_is_typed_error<'a, T>(bytes: &'a [u8], what: &'static str)
where
    T: Parse<'a, Error = Error>,
{
    let short = &bytes[..bytes.len() - 1];
    let result = catch_unwind(AssertUnwindSafe(|| T::parse(short)));
    assert!(result.is_ok(), "{what}: truncated input panicked");
    assert!(result.unwrap().is_err(), "{what}: truncated input parsed");
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_cstr(out: &mut Vec<u8>, value: &[u8]) {
    out.extend_from_slice(value);
    out.push(0);
}

#[test]
fn id32_box_uses_packed_language_and_opaque_id3_data() {
    let mut body = full(0, 0, &[0, 0]);
    body[4..6].copy_from_slice(&0xFFFF_u16.to_be_bytes());
    let id3 = b"ID3\x04\x00\x00\x00\x00\x00\x0F";
    let bytes = boxed(*b"ID32", &[body.as_slice(), id3.as_slice()].concat());
    let parsed: Id3v2Box = round_trip(&bytes);
    assert_eq!(parsed.version, 0);
    assert_eq!(parsed.flags, 0);
    assert_eq!(parsed.pad, 1);
    assert_eq!(parsed.language, [0x1F; 3]);
    assert_eq!(parsed.language_code(), [0x7F; 3]);
    assert_eq!(parsed.data, Id3v2Data::new(id3));
    truncated_is_typed_error::<Id3v2Box>(&bytes, "ID32");
}

#[test]
fn oma_ccid_uses_the_udta_content_id_layout() {
    let content_id: Vec<u8> = (0..u16::MAX).map(|index| (index & 0xFF) as u8).collect();
    let mut body = full(0x07, 0x12_3456, &[]);
    push_u16(&mut body, u16::MAX);
    body.extend_from_slice(&content_id);
    let bytes = boxed(*b"ccid", &body);
    let parsed: ContentIdBox = round_trip(&bytes);
    assert_eq!(parsed.version, 0x07);
    assert_eq!(parsed.flags, 0x12_3456);
    assert_eq!(parsed.content_id.len(), usize::from(u16::MAX));
    assert_eq!(parsed.content_id, content_id);
    truncated_is_typed_error::<ContentIdBox>(&bytes, "OMA ccid");
}

#[test]
fn oma_cvru_and_lrcu_carry_their_uri_to_the_end() {
    for (code, kind, uri) in [
        (*b"cvru", UriBoxKind::Cover, &b"urn:cover:art"[..]),
        (*b"lrcu", UriBoxKind::Lyrics, &b"urn:lyrics:text"[..]),
    ] {
        let bytes = boxed(code, &full(0x09, 0x00_00FF, uri));
        let parsed: OmaUriBox = round_trip(&bytes);
        assert_eq!(parsed.kind, kind);
        assert_eq!(parsed.version, 0x09);
        assert_eq!(parsed.flags, 0xFF);
        assert_eq!(parsed.uri, uri);
        truncated_is_typed_error::<OmaUriBox>(&bytes, kind.name());
    }
}

#[test]
fn iso_ccid_uses_the_srtp_hint_layout_even_for_ipv6() {
    let mut body = Vec::new();
    push_u16(&mut body, u16::MAX);
    body.push(6);
    push_u64(&mut body, u64::MAX);
    let bytes = boxed(*b"ccid", &body);
    let parsed: ReceivedCryptoContextIdBox = round_trip(&bytes);
    assert_eq!(parsed.dest_port, u16::MAX);
    assert_eq!(parsed.ip_version, ReceivedCryptoIpVersion::V6);
    assert_eq!(parsed.dest_ip, u64::MAX);
    assert_eq!(parsed.ip_version.name(), "6");
    truncated_is_typed_error::<ReceivedCryptoContextIdBox>(&bytes, "ISO ccid");
}

#[test]
fn onvif_suep_and_cstb_carry_every_field() {
    let mut body = full(1, 0, &[]);
    push_cstr(&mut body, b"unit-7");
    push_cstr(&mut body, b"https://example.test/unit");
    push_cstr(&mut body, b"00:11:22:33:44:55");
    push_u64(&mut body, u64::MAX);
    push_cstr(&mut body, b"operator-9");
    push_u32(&mut body, 2);
    for (track_id, suffix) in [(u16::MAX, b"A".as_slice()), (0x1234, b"B".as_slice())] {
        push_u16(&mut body, track_id);
        push_cstr(&mut body, &[b"source", suffix].concat());
        push_cstr(&mut body, &[b"source-url", suffix].concat());
        push_cstr(&mut body, &[b"source-mac", suffix].concat());
        push_cstr(&mut body, &[b"source-line", suffix].concat());
    }
    let bytes = boxed(*b"suep", &body);
    let suep: SurveillanceExportBox = round_trip(&bytes);
    assert_eq!(suep.version, 1);
    assert_eq!(suep.flags, 0);
    assert_eq!(suep.export_unit_name, b"unit-7");
    assert_eq!(suep.export_unit_url, b"https://example.test/unit");
    assert_eq!(suep.export_unit_mac, b"00:11:22:33:44:55");
    assert_eq!(suep.export_unit_time, u64::MAX);
    assert_eq!(suep.export_operator, b"operator-9");
    assert_eq!(suep.entries.len(), 2);
    assert_eq!(suep.entries[0].track_id, u16::MAX);
    assert_eq!(suep.entries[0].source_name, b"sourceA");
    assert_eq!(suep.entries[1].track_id, 0x1234);
    assert_eq!(suep.entries[1].source_line, b"source-lineB");
    truncated_is_typed_error::<SurveillanceExportBox>(&bytes, "suep");

    let mut cstb_body = Vec::new();
    push_u32(&mut cstb_body, 2);
    push_u32(&mut cstb_body, u32::MAX);
    push_u64(&mut cstb_body, u64::MAX);
    push_u32(&mut cstb_body, 0xAABBCCDD);
    push_u64(&mut cstb_body, 0x0123_4567_89AB_CDEF);
    let cstb_bytes = boxed(*b"cstb", &cstb_body);
    let cstb: CorrectStartTimeBox = round_trip(&cstb_bytes);
    assert_eq!(cstb.entries.len(), 2);
    assert_eq!(cstb.entries[0].track_id, u32::MAX);
    assert_eq!(cstb.entries[0].start_time, u64::MAX);
    assert_eq!(cstb.entries[1].track_id, 0xAABBCCDD);
    assert_eq!(cstb.entries[1].start_time, 0x0123_4567_89AB_CDEF);
    truncated_is_typed_error::<CorrectStartTimeBox>(&cstb_bytes, "cstb");
}

#[test]
fn atsc_evti_and_its_delivery_wrapper_carry_every_field() {
    let mut body = full(0, 0, &[]);
    push_cstr(&mut body, b"urn:atsc:event:scheme");
    push_cstr(&mut body, b"event-value");
    push_u32(&mut body, u32::MAX);
    push_u32(&mut body, 0xAABBCCDD);
    push_u32(&mut body, 0x01234567);
    push_u32(&mut body, 0x89ABCDEF);
    body.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    let bytes = boxed(*b"evti", &body);
    let event: EventInformationBox = round_trip(&bytes);
    assert_eq!(event.version, 0);
    assert_eq!(event.flags, 0);
    assert_eq!(event.scheme_id_uri, b"urn:atsc:event:scheme");
    assert_eq!(event.value, b"event-value");
    assert_eq!(event.timescale, u32::MAX);
    assert_eq!(event.event_id, 0xAABBCCDD);
    assert_eq!(event.presentation_time_delta, 0x01234567);
    assert_eq!(event.duration, 0x89ABCDEF);
    assert_eq!(event.event_data, [0xDE, 0xAD, 0xBE, 0xEF]);
    truncated_is_typed_error::<EventInformationBox>(&bytes, "evti");

    let mut envelope = Vec::new();
    push_u32(&mut envelope, 7);
    envelope.extend_from_slice(b"asset-9");
    push_u32(&mut envelope, u32::MAX);
    envelope.extend_from_slice(&bytes);
    let wrapped: EventDeliveryEnvelope = round_trip(&envelope);
    assert_eq!(wrapped.asset_id, b"asset-9");
    assert_eq!(wrapped.mpu_sequence_number, u32::MAX);
    assert_eq!(wrapped.event, event);
    truncated_is_typed_error::<EventDeliveryEnvelope>(&envelope, "Table 4.5 wrapper");
}

#[test]
fn wmpi_preserves_all_packed_bits_at_their_maximum() {
    let body = [0xFF, 0xFE, 0xFF, 0xFF, 0xFF];
    let bytes = boxed(*b"wmpi", &body);
    let parsed: WMPaceInfoBox = round_trip(&bytes);
    assert_eq!(parsed.version, 0xFF);
    assert_eq!(parsed.variant, 0xFE);
    assert!(parsed.emulation_1);
    assert_eq!(parsed.position, 0x7FFF);
    assert!(parsed.emulation_2);
    assert!(parsed.firstpart);
    assert!(parsed.lastpart);
    assert_eq!(parsed.reserved, 0x1F);
    truncated_is_typed_error::<WMPaceInfoBox>(&bytes, "wmpi");
}

#[test]
fn cuvv_carries_the_version_map_and_reserved_words() {
    let mut body = Vec::new();
    push_u16(&mut body, 0xFFFF);
    push_u16(&mut body, 0x0004);
    push_u16(&mut body, 0x0008);
    for _ in 0..4 {
        push_u32(&mut body, u32::MAX);
    }
    let bytes = boxed(*b"cuvv", &body);
    let parsed = isobmff::hdr_vivid::CuvaConfigurationBox::parse(&bytes).expect("cuvv parses");
    assert_eq!(parsed.cuva_version_map, 0xFFFF);
    assert_eq!(parsed.terminal_provide_code, 0x0004);
    assert_eq!(parsed.terminal_provide_oriented_code, 0x0008);
    assert_eq!(parsed.reserved, [u32::MAX; 4]);
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, bytes);
    truncated_is_typed_error::<isobmff::hdr_vivid::CuvaConfigurationBox>(&bytes, "cuvv");
}

fn audio_entry(code: [u8; 4], extra: &[u8]) -> Vec<u8> {
    let mut body: Vec<u8> = (1..=28u8).collect();
    body[6..8].copy_from_slice(&u16::MAX.to_be_bytes());
    body[16..18].copy_from_slice(&0x00FF_u16.to_be_bytes());
    body[18..20].copy_from_slice(&0x0FF0_u16.to_be_bytes());
    body[24..28].copy_from_slice(&0xFFFF_0000_u32.to_be_bytes());
    body.extend_from_slice(extra);
    boxed(code, &body)
}

#[test]
fn g719_dispatches_to_the_typed_sample_entry_and_d719_config() {
    let mut config_body = Vec::new();
    push_u32(&mut config_body, u32::MAX);
    config_body.push(0xFF);
    let config = boxed(*b"d719", &config_body);
    let parsed_config = isobmff::g719::G719SpecificBox::parse(&config).expect("d719 parses");
    assert_eq!(parsed_config.vendor, u32::MAX);
    assert_eq!(parsed_config.decoder_version, 0xFF);
    let mut out = vec![0u8; parsed_config.serialized_len()];
    parsed_config.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, config);
    truncated_is_typed_error::<isobmff::g719::G719SpecificBox>(&config, "d719");

    let bytes = audio_entry(*b"g719", &config);
    let variant = isobmff::init_segment::sample_entry_variant(&bytes).expect("g719 dispatches");
    let isobmff::init_segment::SampleEntryVariant::G719(entry) = variant else {
        panic!("g719 did not land in the typed variant");
    };
    assert_eq!(entry.data_reference_index(), u16::MAX);
    assert_eq!(entry.channelcount(), 0x00FF);
    assert_eq!(entry.samplesize(), 0x0FF0);
    assert_eq!(entry.samplerate(), 0xFFFF_0000);
    assert_eq!(entry.specific_box(), Some(parsed_config));
    let mut again = vec![0u8; entry.serialized_len()];
    entry.serialize_into(&mut again).expect("serializes");
    assert_eq!(again, bytes);
    truncated_is_typed_error::<isobmff::g719::G719SampleEntry>(&bytes, "g719 entry");
}

#[test]
fn av3a_dispatches_to_the_typed_sample_entry() {
    let config = boxed(*b"dca3", &[0xF0, 0xFF, 0xEE]);
    let bytes = audio_entry(*b"av3a", &config);
    let variant = isobmff::init_segment::sample_entry_variant(&bytes).expect("av3a dispatches");
    let isobmff::init_segment::SampleEntryVariant::Av3a(entry) = variant else {
        panic!("av3a did not land in the typed variant");
    };
    assert_eq!(entry.reserved(), [1, 2, 3, 4, 5, 6]);
    assert_eq!(entry.data_reference_index(), u16::MAX);
    assert_eq!(entry.channelcount(), 0x00FF);
    assert_eq!(entry.samplesize(), 0x0FF0);
    assert_eq!(entry.samplerate(), 0xFFFF_0000);
    assert_eq!(
        entry
            .specific_box()
            .map(|config| config.config.audio_codec_id()),
        Some(0xF)
    );
    let mut again = vec![0u8; entry.serialized_len()];
    entry.serialize_into(&mut again).expect("serializes");
    assert_eq!(again, bytes);
    truncated_is_typed_error::<isobmff::avs3_audio::Av3aSampleEntry>(&bytes, "av3a entry");
}

#[test]
fn avst_dispatches_to_the_typed_visual_sample_entry() {
    let mut fixed: Vec<u8> = (1..=78u8).collect();
    fixed[6..8].copy_from_slice(&u16::MAX.to_be_bytes());
    fixed[24..26].copy_from_slice(&u16::MAX.to_be_bytes());
    fixed[26..28].copy_from_slice(&0x1234_u16.to_be_bytes());
    fixed[28..32].copy_from_slice(&u32::MAX.to_be_bytes());
    fixed[74..76].copy_from_slice(&0xFFFE_u16.to_be_bytes());
    let config = boxed(*b"av2c", &[1, 0, 3, 0xAA, 0xBB, 0xCC]);
    let bytes = boxed(*b"avst", &[fixed.as_slice(), config.as_slice()].concat());
    let variant = isobmff::init_segment::sample_entry_variant(&bytes).expect("avst dispatches");
    let isobmff::init_segment::SampleEntryVariant::Avst(entry) = variant else {
        panic!("avst did not land in the typed variant");
    };
    assert_eq!(entry.visual.data_reference_index, u16::MAX);
    assert_eq!(entry.visual.width, u16::MAX);
    assert_eq!(entry.visual.height, 0x1234);
    assert_eq!(entry.visual.horizontal_resolution, u32::MAX);
    assert_eq!(entry.visual.depth, 0xFFFE);
    assert_eq!(entry.config.sequence_header, [0xAA, 0xBB, 0xCC]);
    truncated_is_typed_error::<isobmff::avs2::Avs2SampleEntry>(&bytes, "avst entry");
}

#[test]
fn the_same_ccid_fourcc_selects_the_layout_of_its_parent() {
    let mut oma_body = full(0, 0, &[]);
    push_u16(&mut oma_body, 3);
    oma_body.extend_from_slice(b"oma");
    let oma_ccid = boxed(*b"ccid", &oma_body);
    let udta = boxed(*b"udta", &oma_ccid);
    let parsed = Udta::parse_with(&udta, &test_harness::isobmff_limits()).expect("udta parses");
    assert!(
        parsed
            .children
            .iter()
            .any(|child| matches!(child, UdtaChild::OmaContentId(id) if id.content_id == b"oma")),
        "udta selected the OMA ContentID layout"
    );

    let mut iso_body = Vec::new();
    push_u16(&mut iso_body, 5000);
    iso_body.push(4);
    push_u32(&mut iso_body, 0x0102_0304);
    let iso_ccid = boxed(*b"ccid", &iso_body);
    let mut entry_body = vec![0u8; 16];
    entry_body.extend_from_slice(&iso_ccid);
    let entry = RtpSampleEntry::parse_box(&boxed(*b"rsrp", &entry_body)).expect("rsrp parses");
    assert_eq!(entry.format(), *b"rsrp");
    assert!(
        entry.children().iter().any(|child| matches!(
            child,
            RtpEntryChild::ReceivedCryptoContextId(id)
                if id.dest_port == 5000 && id.dest_ip == 0x0102_0304
        )),
        "the hint entry selected the ISO layout"
    );
}

#[test]
fn every_spec_only_code_is_typed_and_not_proven_by_a_real_file() {
    use isobmff::coverage::TYPED_BOXES;
    use isobmff::coverage::mp4ra::{KNOWN_HANDLERS, TypedKind};
    for code in SPEC_ONLY {
        let typed = TYPED_BOXES.iter().any(|row| row.name == *code)
            || [
                TypedKind::Box,
                TypedKind::SampleEntry,
                TypedKind::SampleEntryBox,
                TypedKind::Handler,
            ]
            .iter()
            .any(|kind| {
                kind.rows().iter().any(|row| row.code == *code)
                    || (*kind == TypedKind::Handler
                        && KNOWN_HANDLERS.iter().any(|row| row.code == *code))
            });
        assert!(typed, "{code} is marked spec-only but not typed");
    }
    let it_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/it");
    for entry in std::fs::read_dir(it_dir).expect("tests/it is readable") {
        let path = entry.expect("readable entry").path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if !(name.contains("fixture") || name == "whole_file_round_trip.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("fixture source is readable");
        for code in SPEC_ONLY {
            assert!(
                !source.contains(&format!("\"{code}\"")),
                "{code} is spec-only but referenced by the real-file test {name}"
            );
        }
    }
}
