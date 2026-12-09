//! Spec-only MP4RA codes: syntax-table vectors, parent-level dispatch proofs,
//! byte-exact round trips and field-boundary truncation errors.
//!
//! No fixture is used: every byte is derived from the specification
//! transcription named on each type.

use broadcast_core::{Parse, ParseWith, Serialize};
use isobmff::atsc_event::{EventDeliveryEnvelope, EventInformationBox};
use isobmff::coverage::mp4ra::SPEC_ONLY;
use isobmff::error::Error;
use isobmff::hdr_vivid::{CUVV, CuvvConfigurationBox};
use isobmff::hint::{
    ReceivedCryptoContextIdBox, ReceivedCryptoDestination, ReceivedCryptoIpVersion, RtpEntryChild,
    RtpSampleEntry,
};
use isobmff::metadata::id3::{Id3v2Box, Id3v2Data};
use isobmff::metadata::udta::UdtaChild;
use isobmff::metadata::{Meta, MetaChild, MetaFlavor};
use isobmff::oma_drm::{
    ContentIdBox, MutableDrmChild, MutableDrmInformationBox, OmaUriBox, UriBoxKind,
};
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

/// Cut a box body at each field boundary and repair the declared box size, so
/// the field parser rather than the generic size check has to reject the cut.
fn assert_field_boundary_errors<R>(
    label: &str,
    bytes: &[u8],
    cuts: &[usize],
    parse: impl Fn(&[u8]) -> Result<R, Error>,
) {
    for cut in cuts {
        let mut short = (8 + cut) as u32;
        let mut candidate = short.to_be_bytes().to_vec();
        candidate.extend_from_slice(&bytes[4..8]);
        candidate.extend_from_slice(bytes.get(8..8 + cut).unwrap_or_default());
        short = u32::try_from(candidate.len()).unwrap_or(u32::MAX);
        candidate[..4].copy_from_slice(&short.to_be_bytes());
        let result = catch_unwind(AssertUnwindSafe(|| parse(&candidate)));
        assert!(result.is_ok(), "{label}: cut {cut} panicked");
        assert!(result.unwrap().is_err(), "{label}: cut {cut} parsed");
    }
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
fn id32_is_reached_through_meta_and_uses_a_real_iso_code() {
    let payload = b"ID3\x04\0\0\0\0\0\0";
    let mut body = full(0, 0, &[]);
    body.extend_from_slice(&0x15C7_u16.to_be_bytes());
    body.extend_from_slice(payload);
    let id32 = boxed(*b"ID32", &body);
    let parsed: Id3v2Box = round_trip(&id32);
    assert_eq!(parsed.language_code(), *b"eng");
    assert_eq!(parsed.data, Id3v2Data::new(payload));
    assert_field_boundary_errors("ID32", &id32, &[0, 1, 2, 3, 4, 5], |bytes| {
        Id3v2Box::parse(bytes).map(|_| ())
    });

    let meta = boxed(*b"meta", &[&[0, 0, 0, 0][..], id32.as_slice()].concat());
    let parsed = Meta::parse_with(&meta, &test_harness::isobmff_limits()).expect("meta");
    assert!(matches!(
        parsed.children.first(),
        Some(MetaChild::Id3v2(id3)) if id3.language_code() == *b"eng"
    ));
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, meta);
}

#[test]
fn oma_uri_and_content_id_round_trip() {
    let content: Vec<u8> = (0..u16::MAX).map(|index| (index & 0xFF) as u8).collect();
    let mut body = full(0x07, 0x12_3456, &[]);
    push_u16(&mut body, u16::MAX);
    body.extend_from_slice(&content);
    let ccid = boxed(*b"ccid", &body);
    let parsed: ContentIdBox = round_trip(&ccid);
    assert_eq!(parsed.version, 0x07);
    assert_eq!(parsed.content_id, content);
    assert_field_boundary_errors("OMA ccid", &ccid, &[0, 1, 2, 3, 4, 5], |bytes| {
        <ContentIdBox as Parse>::parse(bytes)
    });

    for (code, kind) in [
        (*b"cvru", UriBoxKind::Cover),
        (*b"lrcu", UriBoxKind::Lyrics),
    ] {
        let bytes = boxed(code, &full(0x09, 0xFF, b"urn:oma:uri"));
        let parsed: OmaUriBox = round_trip(&bytes);
        assert_eq!(parsed.kind, kind);
        assert_eq!(parsed.uri, b"urn:oma:uri");
        assert_field_boundary_errors("OMA URI", &bytes, &[0, 1, 2, 3], |bytes| {
            <OmaUriBox as Parse>::parse(bytes)
        });
    }
}

#[test]
fn iso_ccid_is_typed_for_both_ip_versions_and_stays_opaque_when_malformed() {
    let mut ipv4 = Vec::new();
    push_u16(&mut ipv4, 5000);
    ipv4.push(4);
    push_u32(&mut ipv4, 0x0102_0304);
    let bytes = boxed(*b"ccid", &ipv4);
    let parsed: ReceivedCryptoContextIdBox = round_trip(&bytes);
    assert_eq!(parsed.dest_port, 5000);
    assert_eq!(parsed.ip_version, ReceivedCryptoIpVersion::V4);
    assert_eq!(parsed.dest_ip, ReceivedCryptoDestination::V4(0x0102_0304));
    assert_field_boundary_errors("ISO ccid IPv4", &bytes, &[0, 1, 2, 3, 4, 5, 6], |bytes| {
        <ReceivedCryptoContextIdBox as Parse>::parse(bytes)
    });

    let mut ipv6 = Vec::new();
    push_u16(&mut ipv6, u16::MAX);
    ipv6.push(6);
    push_u64(&mut ipv6, u64::MAX);
    let six = boxed(*b"ccid", &ipv6);
    let parsed: ReceivedCryptoContextIdBox = round_trip(&six);
    assert_eq!(parsed.dest_ip, ReceivedCryptoDestination::V6(u64::MAX));

    let mut good_entry = vec![0u8; 16];
    good_entry.extend_from_slice(&bytes);
    let entry = RtpSampleEntry::parse_box(&boxed(*b"rsrp", &good_entry)).expect("rsrp");
    assert!(entry.children().iter().any(|child| matches!(
        child,
        RtpEntryChild::ReceivedCryptoContextId(id)
            if id.dest_ip == ReceivedCryptoDestination::V4(0x0102_0304)
    )));

    let mut malformed = vec![0u8; 16];
    malformed.extend_from_slice(&boxed(*b"ccid", &[0x13, 0x88, 5, 0, 0, 0, 1]));
    let entry =
        RtpSampleEntry::parse_box(&boxed(*b"rsrp", &malformed)).expect("rsrp stays readable");
    assert!(
        entry
            .children()
            .iter()
            .any(|child| matches!(child, RtpEntryChild::Opaque(_)))
    );
}

#[test]
fn onvif_boxes_are_reached_from_meta_and_sinf() {
    let mut suep_body = full(1, 0, &[]);
    push_cstr(&mut suep_body, b"unit");
    push_cstr(&mut suep_body, b"url");
    push_cstr(&mut suep_body, b"mac");
    push_u64(&mut suep_body, u64::MAX);
    push_cstr(&mut suep_body, b"operator");
    push_u32(&mut suep_body, 1);
    push_u16(&mut suep_body, u16::MAX);
    for name in [b"name".as_slice(), b"url", b"mac", b"line"] {
        push_cstr(&mut suep_body, name);
    }
    let suep = boxed(*b"suep", &suep_body);
    let parsed: SurveillanceExportBox = round_trip(&suep);
    assert_eq!(parsed.export_unit_time, u64::MAX);
    assert_eq!(parsed.entries[0].track_id, u16::MAX);
    assert_field_boundary_errors("suep", &suep, &[0, 1, 2, 3, 4, 8, 16], |bytes| {
        <SurveillanceExportBox as Parse>::parse(bytes)
    });

    let mut cstb_body = Vec::new();
    push_u32(&mut cstb_body, 1);
    push_u32(&mut cstb_body, u32::MAX);
    push_u64(&mut cstb_body, 0x0123_4567_89AB_CDEF);
    let cstb = boxed(*b"cstb", &cstb_body);
    let parsed = CorrectStartTimeBox::parse(&cstb).expect("cstb");
    assert_eq!(parsed.entries[0].start_time, 0x0123_4567_89AB_CDEF);
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, cstb);
    assert_field_boundary_errors("cstb", &cstb, &[0, 1, 2, 3, 4, 8], |bytes| {
        <CorrectStartTimeBox as Parse>::parse(bytes)
    });

    let meta_body = [&[0, 0, 0, 0][..], suep.as_slice(), cstb.as_slice()].concat();
    let meta_bytes = boxed(*b"meta", &meta_body);
    let meta = Meta::parse_with(&meta_bytes, &test_harness::isobmff_limits()).expect("meta");
    assert_eq!(meta.flavor, MetaFlavor::Iso);
    assert_eq!(
        meta.surveillance_export().unwrap().entries[0].track_id,
        u16::MAX
    );
    assert_eq!(meta.correct_start_time().unwrap().entries.len(), 1);
    let mut out = vec![0u8; meta.serialized_len()];
    meta.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, meta_bytes);

    let sinf = boxed(*b"sinf", &cstb);
    let parsed = isobmff::cenc::ProtectionSchemeInfoBox::parse(&sinf).expect("sinf");
    assert_eq!(parsed.correct_start_time.as_ref().unwrap().entries.len(), 1);
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, sinf);
}

fn drive_reader(bytes: &[u8]) -> isobmff::Reader {
    let mut reader = isobmff::Reader::new(
        isobmff::ReaderConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(bytes.len() as u64)),
    );
    loop {
        match reader.step().expect("step") {
            isobmff::Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end().unwrap_or_default()).unwrap_or(start);
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or_default())
                    .expect("supply");
            }
            isobmff::Step::Done => break,
            _ => {}
        }
    }
    reader
}

#[test]
fn atsc_evti_and_wmpi_are_reported_as_typed_top_level_boxes() {
    let mut body = full(0, 0, &[]);
    push_cstr(&mut body, b"urn:atsc:event");
    push_cstr(&mut body, b"value");
    push_u32(&mut body, 0);
    push_u32(&mut body, u32::MAX);
    push_u32(&mut body, 0x01234567);
    push_u32(&mut body, 0x89ABCDEF);
    body.extend_from_slice(&[0xDE, 0xAD]);
    let evti = boxed(*b"evti", &body);
    let parsed: EventInformationBox = round_trip(&evti);
    assert_eq!(parsed.timescale, 0);
    assert_eq!(parsed.event_data, [0xDE, 0xAD]);
    assert_field_boundary_errors(
        "evti",
        &evti,
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 16, 20],
        |bytes| <EventInformationBox as Parse>::parse(bytes),
    );

    let mut envelope = Vec::new();
    push_u32(&mut envelope, 5);
    envelope.extend_from_slice(b"asset");
    push_u32(&mut envelope, u32::MAX);
    envelope.extend_from_slice(&evti);
    let wrapped: EventDeliveryEnvelope = round_trip(&envelope);
    assert_eq!(wrapped.asset_id, b"asset");
    assert_eq!(wrapped.event.timescale, 0);

    let wmpi = boxed(*b"wmpi", &[0xFF, 0xFE, 0xFF, 0xFF, 0x1F]);
    let parsed: WMPaceInfoBox = round_trip(&wmpi);
    assert_eq!(parsed.position, 0x7FFF);
    assert_eq!(parsed.reserved, 0x1F);
    assert_field_boundary_errors("wmpi", &wmpi, &[0, 1, 2, 3, 4], |bytes| {
        <WMPaceInfoBox as Parse>::parse(bytes)
    });

    let ftyp = boxed(*b"ftyp", &[b"iso5".as_slice(), &[0, 0, 0, 0]].concat());
    let reader = drive_reader(&[ftyp, evti, wmpi].concat());
    assert_eq!(reader.event_information().unwrap().event_id, u32::MAX);
    assert_eq!(reader.watermark_pace_info().unwrap().position, 0x7FFF);
}

#[test]
fn cuvv_is_typed_through_a_visual_sample_entry() {
    let mut cuvv_body = Vec::new();
    push_u16(&mut cuvv_body, 0xFFFF);
    push_u16(&mut cuvv_body, 0x0004);
    push_u16(&mut cuvv_body, 0x0008);
    for _ in 0..4 {
        push_u32(&mut cuvv_body, u32::MAX);
    }
    let cuvv = boxed(CUVV, &cuvv_body);
    let parsed = CuvvConfigurationBox::parse(&cuvv).expect("cuvv");
    assert_eq!(parsed.reserved, [u32::MAX; 4]);
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, cuvv);
    assert_field_boundary_errors("cuvv", &cuvv, &[0, 2, 4, 6, 10, 14, 18], |bytes| {
        <CuvvConfigurationBox as Parse>::parse(bytes)
    });

    let mut visual: Vec<u8> = (1..=78u8).collect();
    visual[6..8].copy_from_slice(&u16::MAX.to_be_bytes());
    let av2c = boxed(*b"av2c", &[1, 0, 3, 0xAA, 0xBB, 0xCC]);
    let avst = boxed(
        *b"avst",
        &[visual.as_slice(), av2c.as_slice(), cuvv.as_slice()].concat(),
    );
    let variant = isobmff::init_segment::sample_entry_variant(&avst).expect("avst dispatches");
    let isobmff::init_segment::SampleEntryVariant::AvsVideo(entry) = variant else {
        panic!("avst did not land in the AVS entry variant");
    };
    assert!(entry.children.iter().any(|child| matches!(
        child,
        isobmff::sample_entries::SampleEntryChild::Cuvv(config)
            if config.cuva_version_map == 0xFFFF
    )));
    let mut out = vec![0u8; entry.serialized_len()];
    entry.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, avst);
}

#[test]
fn oma_ccid_is_reached_through_mdri_udta() {
    let mut ccid_body = full(0, 0, &[]);
    push_u16(&mut ccid_body, 3);
    ccid_body.extend_from_slice(b"cid");
    let ccid = boxed(*b"ccid", &ccid_body);
    let udta = boxed(*b"udta", &ccid);
    let mdri = boxed(*b"mdri", &udta);
    let parsed = MutableDrmInformationBox::parse(&mdri).expect("mdri");
    assert!(parsed.children().iter().any(|child| matches!(
        child,
        MutableDrmChild::UserData(udta)
            if udta.children.iter().any(|item| matches!(
                item,
                UdtaChild::OmaContentId(id) if id.content_id == b"cid"
            ))
    )));
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, mdri);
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

#[test]
fn g719_reads_its_own_reserved_words_and_d719_config() {
    let config = boxed(*b"d719", &[0xAA, 0xBB, 0xCC, 0xDD, 0xFF]);
    let mut body = vec![0x11u8; 6];
    push_u16(&mut body, u16::MAX);
    body.extend_from_slice(&[0x22u8; 8]);
    push_u16(&mut body, 0x00FF);
    push_u16(&mut body, 0x0FF0);
    body.extend_from_slice(&[0x33u8; 4]);
    push_u16(&mut body, 0xBB80);
    push_u16(&mut body, 1);
    body.extend_from_slice(&config);
    let entry = boxed(*b"g719", &body);
    let variant = isobmff::init_segment::sample_entry_variant(&entry).expect("g719 dispatches");
    let isobmff::init_segment::SampleEntryVariant::G719(parsed) = variant else {
        panic!("g719 did not land in the typed variant");
    };
    assert_eq!(parsed.reserved_6, [0x11; 6]);
    assert_eq!(parsed.reserved_8, [0x22; 8]);
    assert_eq!(parsed.reserved_4, [0x33; 4]);
    assert_eq!(parsed.samplesize, 0x0FF0);
    assert_eq!(parsed.samplerate_fraction, 1);
    assert_eq!(parsed.specific_box().unwrap().unwrap().vendor, 0xAABBCCDD);
    assert_field_boundary_errors("g719", &entry, &[0, 6, 8, 16, 18, 20, 24, 26], |bytes| {
        <isobmff::g719::G719SampleEntry as Parse>::parse(bytes)
    });

    let malformed = boxed(
        *b"g719",
        &[&body[..28], boxed(*b"d719", &[0; 4]).as_slice()].concat(),
    );
    let parsed = isobmff::g719::G719SampleEntry::parse(&malformed).expect("entry still parses");
    assert!(
        parsed.specific_box().is_err(),
        "malformed d719 is an error, not absent"
    );
}

#[test]
fn av3a_uses_a_typed_ga_config_and_avst_carries_la2c() {
    let dca3 = boxed(*b"dca3", &[0x22, 0x20, 0x04, 0x01, 0x40, 0x80]);
    let mut body: Vec<u8> = (1..=28u8).collect();
    body[6..8].copy_from_slice(&u16::MAX.to_be_bytes());
    body.extend_from_slice(&dca3);
    let entry = boxed(*b"av3a", &body);
    let variant = isobmff::init_segment::sample_entry_variant(&entry).expect("av3a dispatches");
    let isobmff::init_segment::SampleEntryVariant::Av3a(parsed) = variant else {
        panic!("av3a did not land in the typed variant");
    };
    let config = parsed
        .specific_box()
        .expect("dca3 parses")
        .expect("dca3 present");
    let isobmff::avs3_audio::Ca3Config::GeneralBitrate(ga) = config.config else {
        panic!("audio_codec_id did not select the GA config");
    };
    assert_eq!(ga.sampling_frequency_index, 2);
    assert_eq!(ga.nn_type, 1);
    assert_eq!(ga.total_bitrate, 320);
    assert_eq!(ga.resolution, 2);

    let layers =
        isobmff::avs3::LAvsConfigurationBox::new(vec![isobmff::avs3::TemporalLayerInfo::new(
            1,
            isobmff::avs3::AvsFrameRateCode::Fps50,
            5,
            0,
        )]);
    let mut layer_body = vec![0u8; layers.serialized_len()];
    layers
        .serialize_into(&mut layer_body)
        .expect("layers serialize");
    let la2c = boxed(*b"la2c", &layer_body);
    let mut visual: Vec<u8> = (1..=78u8).collect();
    visual[6..8].copy_from_slice(&u16::MAX.to_be_bytes());
    let av2c = boxed(*b"av2c", &[1, 0, 3, 0xAA, 0xBB, 0xCC]);
    let avst = boxed(
        *b"avst",
        &[visual.as_slice(), av2c.as_slice(), la2c.as_slice()].concat(),
    );
    let parsed = isobmff::avs3::AvsVideoSampleEntry::parse_entry(&avst).expect("avst parses");
    assert_eq!(parsed.secondary_layer_config().unwrap().unwrap(), layers);
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, avst);
}
