use broadcast_core::error::InvalidField;
use broadcast_core::{Parse, Serialize};
use mpeg_ps::private_stream::{
    LpcmDynamicRange, LpcmParameters, LpcmQuantization, LpcmSampleFrequency, PrivateStream1Header,
    SUBSTREAM_HEADER_LEN, SubstreamId,
};
use mpeg_ps::{Error, program_stream};

const PRIVATE_STREAM_1: u8 = 0xBD;

fn headers(name: &str) -> Vec<(PrivateStream1Header, Vec<u8>)> {
    let data = test_fixtures::read(name);
    let scan = program_stream::scan_packs(&data);
    assert!(scan.skipped.is_empty());
    let mut out = Vec::new();
    for pack in &scan.packs {
        for pes in &pack.pes_packets {
            if pes.stream_id.get() != PRIVATE_STREAM_1 {
                continue;
            }
            let header = PrivateStream1Header::parse(pes.payload).expect("header");
            let len = header.serialized_len();
            out.push((header, pes.payload[..len].to_vec()));
        }
    }
    assert!(!out.is_empty(), "{name} carries no private_stream_1");
    out
}

fn assert_round_trips(name: &str) -> Vec<PrivateStream1Header> {
    headers(name)
        .into_iter()
        .map(|(header, wire)| {
            assert_eq!(header.try_to_bytes().expect("serialize"), wire, "{name}");
            assert_eq!(PrivateStream1Header::parse(&wire).expect("reparse"), header);
            header
        })
        .collect()
}

#[test]
fn ac3_and_dts_headers_round_trip_on_a_real_file() {
    let all = assert_round_trips("ps/ffmpeg-ac3-dts.ps");
    assert!(all.iter().any(|h| h.substream_id == SubstreamId::Ac3(0)));
    assert!(all.iter().any(|h| h.substream_id == SubstreamId::Dts(0)));
    for h in &all {
        assert_eq!(h.lpcm, None);
        assert_eq!(h.serialized_len(), SUBSTREAM_HEADER_LEN);
    }
    let first_dts = all
        .iter()
        .find(|h| h.substream_id == SubstreamId::Dts(0))
        .expect("dts");
    assert_eq!(first_dts.number_of_frame_headers, 1);
    assert_eq!(first_dts.first_access_unit_pointer, 1);
    assert_eq!(first_dts.first_access_unit_offset(), 0);
}

#[test]
fn two_ac3_substreams_round_trip_on_a_real_file() {
    let all = assert_round_trips("ps/ffmpeg-mpeg2video-2xac3.ps");
    assert!(all.iter().any(|h| h.substream_id == SubstreamId::Ac3(0)));
    assert!(all.iter().any(|h| h.substream_id == SubstreamId::Ac3(1)));
}

#[test]
fn lpcm_headers_round_trip_on_a_real_file() {
    let all = assert_round_trips("ps/ffmpeg-mpeg2video-lpcm.ps");
    let first = all.first().expect("header");
    assert_eq!(first.substream_id, SubstreamId::Lpcm(0));
    assert_eq!(first.number_of_frame_headers, 7);
    assert_eq!(first.first_access_unit_pointer, 4);
    assert_eq!(first.first_access_unit_offset(), 0);
    let lpcm = first.lpcm.expect("lpcm parameters");
    assert_eq!(lpcm.quantization, LpcmQuantization::Bits16);
    assert_eq!(lpcm.sample_frequency, LpcmSampleFrequency::Hz48000);
    assert_eq!(lpcm.channels, 2);
    assert_eq!(lpcm.frame_number, 12);
    assert!(!lpcm.emphasis && !lpcm.mute);
    assert_eq!(lpcm.dynamic_range, LpcmDynamicRange { x: 4, y: 0 });
}

#[test]
fn the_pointer_is_read_big_endian() {
    let (parsed, rest) = PrivateStream1Header::split(&[0x80, 1, 0x01, 0x23]).expect("header");
    assert_eq!(parsed.first_access_unit_pointer, 0x0123);
    assert!(rest.is_empty());
}

#[test]
fn a_payload_shorter_than_the_header_is_refused() {
    for payload in [&[][..], &[0x80], &[0x80, 1], &[0x80, 1, 2]] {
        assert!(matches!(
            PrivateStream1Header::parse(payload),
            Err(Error::BufferTooShort(_))
        ));
    }
    assert!(matches!(
        PrivateStream1Header::parse(&[0xA0, 1, 0, 4, 0, 0]),
        Err(Error::BufferTooShort(_))
    ));
}

fn header(id: u8, frames: u8, pointer: u16) -> PrivateStream1Header {
    PrivateStream1Header {
        substream_id: SubstreamId::from_wire(id),
        number_of_frame_headers: frames,
        first_access_unit_pointer: pointer,
        lpcm: None,
    }
}

#[test]
fn is_consistent_truth_table() {
    for (frames, pointer, body_len, want) in [
        (1u8, 0u16, 0usize, false),
        (0, 0, 0, true),
        (1, 1, 0, true),
        (1, 2, 0, false),
        (0, 1, 0, true),
        (0, 0, 5, true),
        (1, 6, 5, true),
        (1, 7, 5, false),
        (0, 6, 5, true),
        (0, 7, 5, false),
    ] {
        assert_eq!(
            header(0x80, frames, pointer).is_consistent(body_len + SUBSTREAM_HEADER_LEN),
            want,
            "frames={frames} pointer={pointer} body_len={body_len}"
        );
    }
    assert!(header(0x80, 0, 0).is_consistent(0));
    assert!(header(0x80, 0, 0).is_consistent(3));
    assert!(!header(0x80, 1, 0).is_consistent(3));
}

#[test]
fn substream_ids_classify_and_round_trip() {
    for id in 0..=u8::MAX {
        let classified = SubstreamId::from_wire(id);
        assert_eq!(classified.to_wire().expect("wire"), id);
    }
    assert_eq!(SubstreamId::from_wire(0x20), SubstreamId::Subpicture(0));
    assert_eq!(SubstreamId::from_wire(0x87), SubstreamId::Ac3(7));
    assert_eq!(SubstreamId::from_wire(0x88), SubstreamId::Dts(0));
    assert_eq!(SubstreamId::from_wire(0xA7), SubstreamId::Lpcm(7));
    assert_eq!(SubstreamId::from_wire(0x90), SubstreamId::Reserved(0x90));
    assert_eq!(SubstreamId::Dts(0).to_string(), "DTS");
    assert_eq!(SubstreamId::Reserved(0x90).to_string(), "reserved(0x90)");
}

#[test]
fn an_unrepresentable_header_is_refused_not_masked() {
    let mut buf = [0_u8; 8];
    let bad_number = PrivateStream1Header {
        substream_id: SubstreamId::Ac3(8),
        ..header(0x80, 0, 0)
    };
    let aliased = PrivateStream1Header {
        substream_id: SubstreamId::Reserved(0x80),
        ..header(0x80, 0, 0)
    };
    for bad in [bad_number, aliased] {
        assert!(matches!(
            bad.serialize_into(&mut buf),
            Err(Error::InvalidField(InvalidField {
                field: "sub_stream_id",
                ..
            }))
        ));
    }

    let missing = PrivateStream1Header {
        substream_id: SubstreamId::Lpcm(0),
        ..header(0xA0, 0, 0)
    };
    assert!(matches!(
        missing.serialize_into(&mut buf),
        Err(Error::InvalidField(InvalidField { field: "lpcm", .. }))
    ));

    let extra = PrivateStream1Header {
        lpcm: Some(sample_lpcm()),
        ..header(0x80, 0, 0)
    };
    assert!(extra.serialize_into(&mut buf).is_err());
    assert!(matches!(
        header(0x80, 0, 0).serialize_into(&mut buf[..3]),
        Err(Error::OutputBufferTooSmall(_))
    ));
}

fn sample_lpcm() -> LpcmParameters {
    LpcmParameters {
        emphasis: true,
        mute: true,
        frame_reserved: 1,
        frame_number: 19,
        quantization: LpcmQuantization::Bits24,
        sample_frequency: LpcmSampleFrequency::Hz96000,
        format_reserved: 1,
        channels: 8,
        dynamic_range: LpcmDynamicRange { x: 7, y: 31 },
    }
}

#[test]
fn every_lpcm_field_survives_a_round_trip() {
    let h = PrivateStream1Header {
        substream_id: SubstreamId::Lpcm(3),
        lpcm: Some(sample_lpcm()),
        ..header(0xA3, 2, 5)
    };
    let wire = h.try_to_bytes().expect("serialize");
    assert_eq!(wire, [0xA3, 2, 0, 5, 0xF3, 0x9F, 0xFF]);
    assert_eq!(PrivateStream1Header::parse(&wire).expect("parse"), h);
}

#[test]
fn lpcm_fields_that_overflow_their_width_are_refused() {
    let mut buf = [0_u8; 7];
    for tweak in [
        |p: &mut LpcmParameters| p.frame_number = 32,
        |p: &mut LpcmParameters| p.channels = 9,
        |p: &mut LpcmParameters| p.channels = 0,
        |p: &mut LpcmParameters| p.dynamic_range.x = 8,
        |p: &mut LpcmParameters| p.dynamic_range.y = 32,
        |p: &mut LpcmParameters| p.frame_reserved = 2,
        |p: &mut LpcmParameters| p.quantization = LpcmQuantization::Reserved(0),
        |p: &mut LpcmParameters| p.sample_frequency = LpcmSampleFrequency::Reserved(1),
    ] {
        let mut lpcm = sample_lpcm();
        tweak(&mut lpcm);
        let h = PrivateStream1Header {
            substream_id: SubstreamId::Lpcm(0),
            lpcm: Some(lpcm),
            ..header(0xA0, 0, 0)
        };
        assert!(h.serialize_into(&mut buf).is_err(), "{lpcm:?}");
    }
}

#[test]
fn reserved_lpcm_codes_round_trip() {
    let wire = [0xA0, 0, 0, 0, 0x00, 0xE7, 0x00];
    let h = PrivateStream1Header::parse(&wire).expect("parse");
    let lpcm = h.lpcm.expect("lpcm");
    assert_eq!(lpcm.quantization, LpcmQuantization::Reserved(3));
    assert_eq!(lpcm.sample_frequency, LpcmSampleFrequency::Reserved(2));
    assert_eq!(h.try_to_bytes().expect("serialize"), wire);
}
