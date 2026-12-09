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

/// Cumulative body offsets just after each named field of `evti`.
fn evti_boundaries() -> [(&'static str, usize); 10] {
    let scheme = b"urn:atsc:event".len() + 1;
    let value = b"value".len() + 1;
    let mut at = 0;
    let mut out = [("placeholder", 0); 10];
    let mut index = 0;
    let mut put = |name: &'static str, size: usize, out: &mut [(&'static str, usize); 10]| {
        at += size;
        out[index] = (name, at);
        index += 1;
    };
    put("version_and_flags", 4, &mut out);
    put("scheme_id_uri", scheme, &mut out);
    put("value", value, &mut out);
    put("timescale", 4, &mut out);
    put("event_id", 4, &mut out);
    put("presentation_time_delta", 4, &mut out);
    out[index] = ("event_data", at + 4 + 2);
    out
}

/// Cumulative body offsets just after each named field of `suep`.
fn suep_boundaries() -> [(&'static str, usize); 10] {
    let mut at = 0;
    let mut out = [("placeholder", 0); 10];
    let mut index = 0;
    let mut put = |name: &'static str, size: usize, out: &mut [(&'static str, usize); 10]| {
        at += size;
        out[index] = (name, at);
        index += 1;
    };
    put("version_and_flags", 4, &mut out);
    put("ExportUnitName", b"unit".len() + 1, &mut out);
    put("ExportUnitURL", b"url".len() + 1, &mut out);
    put("ExportUnitMAC", b"mac".len() + 1, &mut out);
    put("ExportUnitTime", 8, &mut out);
    put("ExportOperator", b"operator".len() + 1, &mut out);
    put("entry_count", 4, &mut out);
    put("entry_TrackID", 2, &mut out);
    put("entry_SourceName", b"name".len() + 1, &mut out);
    out[index] = ("entry_SourceURL", at + b"url".len() + 1);
    out
}

fn assert_named_boundaries<R>(
    label: &str,
    bytes: &[u8],
    boundaries: &[(&str, usize)],
    parse: impl Fn(&[u8]) -> Result<R, Error>,
) {
    for (name, cut) in boundaries {
        if 8 + cut >= bytes.len() {
            continue;
        }
        let mut candidate = vec![0u8; 4];
        candidate.extend_from_slice(&bytes[4..8]);
        candidate.extend_from_slice(bytes.get(8..8 + cut).unwrap_or_default());
        let size = u32::try_from(candidate.len()).expect("test box fits u32");
        candidate[..4].copy_from_slice(&size.to_be_bytes());
        let result = catch_unwind(AssertUnwindSafe(|| parse(&candidate)));
        assert!(result.is_ok(), "{label}: cut after {name} panicked");
        assert!(result.unwrap().is_err(), "{label}: cut after {name} parsed");
    }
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
    assert_eq!(parsed.data(), Id3v2Data::new(payload));
    assert_named_boundaries("ID32", &id32, &[("version", 1), ("flags", 4)], |bytes| {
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
    assert_eq!(parsed.version(), 0x07);
    assert_eq!(parsed.content_id(), content);
    assert_named_boundaries(
        "OMA ccid",
        &ccid,
        &[
            ("version", 1),
            ("flags", 4),
            ("content_id length", 6),
            ("content_id", 6 + content.len()),
        ],
        |bytes| <ContentIdBox as Parse>::parse(bytes),
    );

    for (code, kind) in [
        (*b"cvru", UriBoxKind::Cover),
        (*b"lrcu", UriBoxKind::Lyrics),
    ] {
        let bytes = boxed(code, &full(0x09, 0xFF, b"urn:oma:uri"));
        let parsed: OmaUriBox = round_trip(&bytes);
        assert_eq!(parsed.kind(), kind);
        assert_eq!(parsed.uri(), b"urn:oma:uri");
        assert_named_boundaries(
            "OMA URI",
            &bytes,
            &[("version", 1), ("uri", 4 + b"urn:oma:uri".len())],
            |bytes| <OmaUriBox as Parse>::parse(bytes),
        );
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
    assert_eq!(parsed.dest_port(), 5000);
    assert_eq!(parsed.ip_version(), ReceivedCryptoIpVersion::V4);
    assert_eq!(parsed.dest_ip(), ReceivedCryptoDestination::V4(0x0102_0304));
    assert_named_boundaries(
        "ISO ccid IPv4",
        &bytes,
        &[("dest_port", 2), ("ip_version", 3), ("dest_ip", 7)],
        |bytes| <ReceivedCryptoContextIdBox as Parse>::parse(bytes),
    );

    let mut ipv6 = Vec::new();
    push_u16(&mut ipv6, u16::MAX);
    ipv6.push(6);
    push_u64(&mut ipv6, u64::MAX);
    let six = boxed(*b"ccid", &ipv6);
    let parsed: ReceivedCryptoContextIdBox = round_trip(&six);
    assert_eq!(parsed.dest_ip(), ReceivedCryptoDestination::V6(u64::MAX));

    let mut good_entry = vec![0u8; 16];
    good_entry.extend_from_slice(&bytes);
    let entry = RtpSampleEntry::parse_box(&boxed(*b"rsrp", &good_entry)).expect("rsrp");
    assert!(entry.children().iter().any(|child| matches!(
        child,
        RtpEntryChild::ReceivedCryptoContextId(id)
            if id.dest_ip() == ReceivedCryptoDestination::V4(0x0102_0304)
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
    assert_eq!(parsed.export_unit_time(), u64::MAX);
    assert_eq!(parsed.entries()[0].track_id(), u16::MAX);
    assert_named_boundaries("suep", &suep, &suep_boundaries(), |bytes| {
        <SurveillanceExportBox as Parse>::parse(bytes)
    });

    let mut cstb_body = Vec::new();
    push_u32(&mut cstb_body, 1);
    push_u32(&mut cstb_body, u32::MAX);
    push_u64(&mut cstb_body, 0x0123_4567_89AB_CDEF);
    let cstb = boxed(*b"cstb", &cstb_body);
    let parsed = CorrectStartTimeBox::parse(&cstb).expect("cstb");
    assert_eq!(parsed.entries()[0].start_time(), 0x0123_4567_89AB_CDEF);
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, cstb);
    assert_named_boundaries(
        "cstb",
        &cstb,
        &[("entry_count", 4), ("track_ID", 8), ("start_time", 16)],
        |bytes| <CorrectStartTimeBox as Parse>::parse(bytes),
    );

    let meta_body = [&[0, 0, 0, 0][..], suep.as_slice(), cstb.as_slice()].concat();
    let meta_bytes = boxed(*b"meta", &meta_body);
    let meta = Meta::parse_with(&meta_bytes, &test_harness::isobmff_limits()).expect("meta");
    assert_eq!(meta.flavor, MetaFlavor::Iso);
    assert_eq!(
        meta.surveillance_export().unwrap().entries()[0].track_id(),
        u16::MAX
    );
    assert_eq!(meta.correct_start_time().unwrap().entries().len(), 1);
    let mut out = vec![0u8; meta.serialized_len()];
    meta.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, meta_bytes);

    let sinf = boxed(*b"sinf", &cstb);
    let parsed = isobmff::cenc::ProtectionSchemeInfoBox::parse(&sinf).expect("sinf");
    assert_eq!(
        parsed.correct_start_time.as_ref().unwrap().entries().len(),
        1
    );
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
    assert_eq!(parsed.timescale(), 0);
    assert_eq!(parsed.event_data(), [0xDE, 0xAD]);
    assert_named_boundaries("evti", &evti, &evti_boundaries(), |bytes| {
        <EventInformationBox as Parse>::parse(bytes)
    });

    let mut envelope = Vec::new();
    push_u32(&mut envelope, 5);
    envelope.extend_from_slice(b"asset");
    push_u32(&mut envelope, u32::MAX);
    envelope.extend_from_slice(&evti);
    let wrapped: EventDeliveryEnvelope = round_trip(&envelope);
    assert_eq!(wrapped.asset_id(), b"asset");
    assert_eq!(wrapped.event().timescale(), 0);

    let wmpi = boxed(*b"wmpi", &[0xFF, 0xFE, 0xFF, 0xFF, 0x1F]);
    let parsed: WMPaceInfoBox = round_trip(&wmpi);
    assert_eq!(parsed.position(), 0x7FFF);
    assert_eq!(parsed.reserved(), 0x1F);
    assert_named_boundaries(
        "wmpi",
        &wmpi,
        &[
            ("version", 1),
            ("variant", 2),
            ("emulation_1/position", 4),
            ("tail bit fields", 5),
        ],
        |bytes| <WMPaceInfoBox as Parse>::parse(bytes),
    );

    let ftyp = boxed(*b"ftyp", &[b"iso5".as_slice(), &[0, 0, 0, 0]].concat());
    let reader = drive_reader(&[ftyp, evti, wmpi].concat());
    assert_eq!(
        prelude_values(reader.pending_prelude()),
        [("evti", u64::from(u32::MAX)), ("wmpi", 0x7FFF)]
    );
}

fn prelude_values(prelude: &[isobmff::reader::FragmentPrelude]) -> Vec<(&'static str, u64)> {
    prelude
        .iter()
        .map(|entry| match entry {
            isobmff::reader::FragmentPrelude::EventInformation(evti) => {
                (entry.name(), u64::from(evti.event_id()))
            }
            isobmff::reader::FragmentPrelude::WatermarkPaceInfo(wmpi) => {
                (entry.name(), u64::from(wmpi.position()))
            }
            _ => unreachable!("only evti and wmpi are prelude entries"),
        })
        .collect()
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
    assert_eq!(parsed.reserved(), [u32::MAX; 4]);
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, cuvv);
    assert_named_boundaries(
        "cuvv",
        &cuvv,
        &[
            ("cuva_version_map", 2),
            ("terminal_provide_code", 4),
            ("terminal_provide_oriented_code", 6),
            ("reserved[0]", 10),
            ("reserved[1]", 14),
            ("reserved[2]", 18),
            ("reserved[3]", 22),
        ],
        |bytes| <CuvvConfigurationBox as Parse>::parse(bytes),
    );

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
            if config.cuva_version_map() == 0xFFFF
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
                UdtaChild::OmaContentId(id) if id.content_id() == b"cid"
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
    assert_eq!(parsed.reserved_6(), &[0x11; 6]);
    assert_eq!(parsed.reserved_8(), &[0x22; 8]);
    assert_eq!(parsed.reserved_4(), &[0x33; 4]);
    assert_eq!(parsed.samplesize(), 0x0FF0);
    assert_eq!(parsed.samplerate_fraction(), 1);
    assert_eq!(parsed.specific_box().unwrap().unwrap().vendor(), 0xAABBCCDD);
    assert_named_boundaries(
        "g719",
        &entry,
        &[
            ("reserved[6]", 6),
            ("data_reference_index", 8),
            ("reserved[8]", 16),
            ("channelcount", 18),
            ("samplesize", 20),
            ("reserved[4]", 24),
            ("samplerate", 26),
        ],
        |bytes| <isobmff::g719::G719SampleEntry as Parse>::parse(bytes),
    );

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
    let isobmff::avs3_audio::Ca3Config::GeneralBitrate(ga) = config.config() else {
        panic!("audio_codec_id did not select the GA config");
    };
    assert_eq!(ga.sampling_frequency_index, 2);
    assert_eq!(ga.nn_type, 1);
    assert_eq!(ga.total_bitrate, 320);
    assert_eq!(ga.resolution, 2);
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, entry, "av3a serializes byte-for-byte");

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

#[test]
fn malformed_specialised_children_leave_their_parents_typed_and_byte_exact() {
    let good_ilst = boxed(*b"ilst", &[]);
    let bad_suep = boxed(*b"suep", &[0, 0, 0, 0]);
    let meta_bytes = boxed(
        *b"meta",
        &[&[0, 0, 0, 0][..], bad_suep.as_slice(), good_ilst.as_slice()].concat(),
    );
    let meta = Meta::parse_with(&meta_bytes, &test_harness::isobmff_limits()).expect("meta");
    assert!(
        matches!(meta.children.first(), Some(MetaChild::Opaque(opaque)) if opaque.box_type == *b"suep")
    );
    assert!(matches!(meta.children.get(1), Some(MetaChild::Ilst(_))));
    assert_eq!(meta.surveillance_export(), None);
    let mut out = vec![0u8; meta.serialized_len()];
    meta.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, meta_bytes);

    let bad_ccid = boxed(*b"ccid", &full(0, 0, &[]));
    let good_ccid_bytes = {
        let mut body = full(0, 0, &[]);
        push_u16(&mut body, 3);
        body.extend_from_slice(b"cid");
        boxed(*b"ccid", &body)
    };
    let udta_bytes = boxed(
        *b"udta",
        &[bad_ccid.as_slice(), good_ccid_bytes.as_slice()].concat(),
    );
    let udta = isobmff::metadata::Udta::parse_with(&udta_bytes, &test_harness::isobmff_limits())
        .expect("udta");
    assert!(matches!(udta.children.first(), Some(UdtaChild::Opaque(_))));
    assert!(matches!(
        udta.children.get(1),
        Some(UdtaChild::OmaContentId(_))
    ));
    let mut out = vec![0u8; udta.serialized_len()];
    udta.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, udta_bytes);

    let bad_cstb = boxed(*b"cstb", &[0, 0]);
    let good_cstb = boxed(*b"cstb", &[0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2]);
    let sinf_bytes = boxed(
        *b"sinf",
        &[bad_cstb.as_slice(), good_cstb.as_slice()].concat(),
    );
    let sinf = isobmff::cenc::ProtectionSchemeInfoBox::parse(&sinf_bytes).expect("sinf");
    assert!(sinf.correct_start_time.is_some());
    let mut out = vec![0u8; sinf.serialized_len()];
    sinf.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, sinf_bytes);

    let mdri_bytes = boxed(*b"mdri", &udta_bytes);
    let mdri = MutableDrmInformationBox::parse(&mdri_bytes).expect("mdri");
    let MutableDrmChild::UserData(parsed_udta) = &mdri.children()[0] else {
        panic!("udta child missing");
    };
    assert!(matches!(
        parsed_udta.children.first(),
        Some(UdtaChild::Opaque(_))
    ));
    assert!(matches!(
        parsed_udta.children.get(1),
        Some(UdtaChild::OmaContentId(_))
    ));
    let mut out = vec![0u8; mdri.serialized_len()];
    mdri.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, mdri_bytes);

    let mut entry_body = vec![0u8; 16];
    let bad_iso_ccid = boxed(*b"ccid", &[0x13, 0x88, 5]);
    let good_iso_ccid = boxed(*b"ccid", &[0x13, 0x88, 4, 0x01, 0x02, 0x03, 0x04]);
    entry_body.extend_from_slice(&bad_iso_ccid);
    entry_body.extend_from_slice(&good_iso_ccid);
    let rsrp = boxed(*b"rsrp", &entry_body);
    let entry = RtpSampleEntry::parse_box(&rsrp).expect("rsrp");
    assert!(entry.children().iter().any(|child| matches!(
        child,
        RtpEntryChild::ReceivedCryptoContextId(id)
            if id.dest_ip() == ReceivedCryptoDestination::V4(0x0102_0304)
    )));
    assert!(
        entry
            .children()
            .iter()
            .any(|child| matches!(child, RtpEntryChild::Opaque(_)))
    );
    let mut out = vec![0u8; entry.serialized_len()];
    entry.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, rsrp);
}

#[test]
fn hvc1_carries_a_typed_cuvv_configuration() {
    let mut cuvv_body = Vec::new();
    push_u16(&mut cuvv_body, 9);
    push_u16(&mut cuvv_body, 4);
    push_u16(&mut cuvv_body, 8);
    for _ in 0..4 {
        push_u32(&mut cuvv_body, 1);
    }
    let cuvv = boxed(CUVV, &cuvv_body);
    let mut visual = vec![0u8; 78];
    visual[6..8].copy_from_slice(&1u16.to_be_bytes());
    let mut hvcc_body = vec![0u8; 23];
    hvcc_body[0] = 1;
    let hvcc = boxed(*b"hvcC", &hvcc_body);
    let hvc1 = boxed(
        *b"hvc1",
        &[visual.as_slice(), hvcc.as_slice(), cuvv.as_slice()].concat(),
    );
    let parsed = isobmff::sample_entries::HEVCSampleEntry::bare_parse(&hvc1).expect("hvc1");
    let config = parsed.cuvv_configuration().expect("cuvv typed");
    assert_eq!(config.cuva_version_map(), 9);
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, hvc1);
}

#[test]
fn id3_language_rejects_reserved_and_out_of_range_codes() {
    use isobmff::metadata::id3::Id3Language;
    assert!(Id3Language::new([5, 14, 7]).is_ok());
    for codes in [[0, 1, 1], [27, 1, 1], [1, 31, 1], [1, 1, 30]] {
        assert!(
            Id3Language::new(codes).is_err(),
            "{codes:?} must be refused"
        );
    }
}

fn evti_with_event_id(id: u32) -> Vec<u8> {
    let mut body = full(0, 0, &[]);
    push_cstr(&mut body, b"urn:atsc:event");
    push_cstr(&mut body, b"value");
    push_u32(&mut body, 90000);
    push_u32(&mut body, id);
    push_u32(&mut body, 0);
    push_u32(&mut body, 0);
    boxed(*b"evti", &body)
}

fn wmpi_with_position(position: u16) -> Vec<u8> {
    boxed(
        *b"wmpi",
        &[1, 0, (position >> 8) as u8, (position & 0xFF) as u8, 0],
    )
}

fn minimal_fragment(sequence: u32) -> Vec<u8> {
    const DEFAULT_BASE_IS_MOOF: u32 = 0x02_0000;
    const TRUN_DATA_OFFSET_DURATION_SIZE: u32 = 0x301;
    const SAMPLE_DURATION: u32 = 5120;
    const SAMPLE_BYTES: u32 = 4;
    let mfhd = boxed(
        *b"mfhd",
        &[0u32.to_be_bytes(), sequence.to_be_bytes()].concat(),
    );
    let tfhd = boxed(
        *b"tfhd",
        &[DEFAULT_BASE_IS_MOOF.to_be_bytes(), 1u32.to_be_bytes()].concat(),
    );
    let trun = boxed(
        *b"trun",
        &[
            TRUN_DATA_OFFSET_DURATION_SIZE.to_be_bytes(),
            1u32.to_be_bytes(),
            8i32.to_be_bytes(),
            SAMPLE_DURATION.to_be_bytes(),
            SAMPLE_BYTES.to_be_bytes(),
        ]
        .concat(),
    );
    let traf = boxed(*b"traf", &[tfhd.as_slice(), trun.as_slice()].concat());
    [
        boxed(*b"moof", &[mfhd.as_slice(), traf.as_slice()].concat()),
        boxed(*b"mdat", &[0xA5; 4]),
    ]
    .concat()
}

#[test]
fn reader_attaches_evti_and_wmpi_to_the_fragment_they_precede() {
    let ftyp = boxed(*b"ftyp", &[b"iso5".as_slice(), &[0, 0, 0, 0]].concat());
    let before_first = [
        evti_with_event_id(1),
        evti_with_event_id(2),
        wmpi_with_position(10),
    ]
    .concat();
    let before_second = [
        evti_with_event_id(3),
        evti_with_event_id(4),
        wmpi_with_position(20),
    ]
    .concat();
    let bytes = [
        ftyp,
        before_first,
        minimal_fragment(1),
        before_second,
        minimal_fragment(2),
    ]
    .concat();

    let mut reader = isobmff::Reader::new(
        isobmff::ReaderConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(bytes.len() as u64)),
    );
    let mut fragments = Vec::new();
    loop {
        match reader.step().expect("step") {
            isobmff::Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = range.end().expect("end").min(bytes.len() as u64) as usize;
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or_default())
                    .expect("supply");
            }
            isobmff::Step::Fragment(_) => fragments.push(prelude_values(reader.fragment_prelude())),
            isobmff::Step::Done => break,
            _ => {}
        }
    }
    assert_eq!(fragments.len(), 2, "two fragments are reported");
    assert_eq!(
        fragments[0].clone(),
        [("evti", 1), ("evti", 2), ("wmpi", 10)]
    );
    assert_eq!(
        fragments[1].clone(),
        [("evti", 3), ("evti", 4), ("wmpi", 20)]
    );
    assert!(reader.pending_prelude().is_empty());
}

#[test]
fn envelope_rejects_bytes_after_the_event() {
    let mut body = full(0, 0, &[]);
    push_cstr(&mut body, b"urn:x");
    push_cstr(&mut body, b"v");
    push_u32(&mut body, 90000);
    push_u32(&mut body, 1);
    push_u32(&mut body, 0);
    push_u32(&mut body, 0);
    let evti = boxed(*b"evti", &body);
    let mut envelope = Vec::new();
    push_u32(&mut envelope, 5);
    envelope.extend_from_slice(b"asset");
    push_u32(&mut envelope, 3);
    envelope.extend_from_slice(&evti);
    envelope.push(0);
    assert!(EventDeliveryEnvelope::parse(&envelope).is_err());
}

#[test]
fn reader_tolerates_malformed_top_level_evti_and_wmpi() {
    let ftyp = boxed(*b"ftyp", &[b"iso5".as_slice(), &[0, 0, 0, 0]].concat());
    let bytes = [
        ftyp,
        boxed(*b"evti", &[0, 0, 0, 0]),
        evti_with_event_id(9),
        boxed(*b"wmpi", &[1, 0]),
        wmpi_with_position(11),
        minimal_fragment(1),
    ]
    .concat();
    let mut reader = isobmff::Reader::new(
        isobmff::ReaderConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(bytes.len() as u64)),
    );
    let mut damages = Vec::new();
    let mut fragments = Vec::new();
    loop {
        match reader.step().expect("step") {
            isobmff::Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = range.end().expect("end").min(bytes.len() as u64) as usize;
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or_default())
                    .expect("supply");
            }
            isobmff::Step::Damage(damage) => damages.push(damage),
            isobmff::Step::Fragment(_) => fragments.push(prelude_values(reader.fragment_prelude())),
            isobmff::Step::Done => break,
            _ => {}
        }
    }
    assert!(!damages.is_empty(), "malformed typed boxes are reported");
    assert_eq!(fragments.len(), 1);
    assert_eq!(
        fragments[0].clone(),
        [("evti", 9), ("wmpi", 11)],
        "only the well-formed siblings are typed"
    );
}

#[test]
fn a_malformed_cuvv_child_is_carried_opaque_by_hvc1() {
    let mut cuvv_body = Vec::new();
    push_u16(&mut cuvv_body, 9);
    push_u16(&mut cuvv_body, 4);
    let cuvv = boxed(CUVV, &cuvv_body);
    let mut hvcc_body = vec![0u8; 23];
    hvcc_body[0] = 1;
    let hvcc = boxed(*b"hvcC", &hvcc_body);
    let mut visual = vec![0u8; 78];
    visual[6..8].copy_from_slice(&1u16.to_be_bytes());
    let hvc1 = boxed(
        *b"hvc1",
        &[visual.as_slice(), hvcc.as_slice(), cuvv.as_slice()].concat(),
    );
    let parsed = isobmff::sample_entries::HEVCSampleEntry::bare_parse(&hvc1).expect("hvc1");
    assert!(
        parsed.cuvv_configuration().is_none(),
        "bad cuvv stays opaque"
    );
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, hvc1);
}

#[test]
fn malformed_spec_only_sample_entries_stay_opaque_beside_typed_siblings() {
    let visual: Vec<u8> = (1..=78u8).collect();
    let av2c = boxed(*b"av2c", &[1, 0, 3, 0xAA, 0xBB, 0xCC]);
    let good_avst = boxed(*b"avst", &[visual.as_slice(), av2c.as_slice()].concat());
    let bad_avs3 = boxed(*b"avs3", &visual);
    let bad_g719 = boxed(*b"g719", &[0u8; 10]);
    let bad_av3a = boxed(*b"av3a", &[0u8; 10]);
    let mut body = full(0, 0, &[]);
    push_u32(&mut body, 4);
    for entry in [&bad_avs3, &bad_g719, &bad_av3a, &good_avst] {
        body.extend_from_slice(entry);
    }
    let stsd = boxed(*b"stsd", &body);

    let parsed =
        isobmff::init_segment::SampleDescriptionBox::parse(&stsd).expect("stsd keeps parsing");
    use isobmff::init_segment::SampleEntryVariant;
    let kinds: Vec<_> = parsed
        .entries
        .iter()
        .map(|entry| match entry {
            SampleEntryVariant::Unknown(opaque) => opaque.box_type,
            SampleEntryVariant::AvsVideo(_) => *b"AVS!",
            _ => *b"????",
        })
        .collect();
    assert_eq!(kinds, [*b"avs3", *b"g719", *b"av3a", *b"AVS!"]);
    let mut out = vec![0u8; parsed.serialized_len()];
    parsed.serialize_into(&mut out).expect("serializes");
    assert_eq!(out, stsd, "the stsd rewrites byte for byte");
}

#[test]
fn the_metadata_view_carries_spec_only_children_as_their_own_bytes() {
    let mut body = full(0, 0, &[]);
    body.extend_from_slice(&0x15C7_u16.to_be_bytes());
    body.extend_from_slice(b"ID3\x04\0\0\0\0\0\0");
    let id32 = boxed(*b"ID32", &body);
    let meta = boxed(*b"meta", &[&[0, 0, 0, 0][..], id32.as_slice()].concat());
    let parsed = Meta::parse_with(&meta, &test_harness::isobmff_limits()).expect("meta");
    let view = isobmff::metadata::Metadata::from_meta(&parsed);
    let carried = view.items.iter().find_map(|item| match item {
        isobmff::metadata::MetadataItem::Opaque(opaque) if opaque.box_type == *b"ID32" => {
            Some(opaque.data.clone())
        }
        _ => None,
    });
    assert_eq!(
        carried.as_deref(),
        Some(&body[..]),
        "ID32 survives the tag view"
    );
}

#[test]
fn checked_constructors_follow_the_spec_defaults_and_bans() {
    assert!(EventInformationBox::new(b"urn:x".to_vec(), b"v".to_vec(), 0, 1).is_err());
    let built =
        EventInformationBox::new(b"urn:x".to_vec(), b"v".to_vec(), 90_000, 1).expect("valid evti");
    let mut bytes = Vec::new();
    built.serialize_append(&mut bytes).expect("serializes");
    assert_eq!(
        EventInformationBox::parse(&bytes).expect("re-parses"),
        built
    );

    let pace = WMPaceInfoBox::new(0, 1);
    assert!(
        pace.emulation_1() && pace.emulation_2(),
        "TS 104 002 5.5.2 sets both"
    );
}
