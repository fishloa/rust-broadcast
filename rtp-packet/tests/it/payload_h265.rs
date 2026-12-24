//! `payload::h265` against the two real RFC 7798 captures in
//! `fixtures/rtp/hevc` (ffmpeg through MediaMTX and GPAC; PROVENANCE there)
//! and the RFC 7798 edge cases.

use broadcast_core::{Parse, Serialize};
use rtp_packet::Error;
use rtp_packet::payload::h265::{
    AggregationPacket, NAL_TYPE_AP, NAL_TYPE_FU, PACI_PHES_MAX, Paci, Payload, PayloadHeader,
    SingleNalUnit, SpropParameterSets, Structure, ap, fmtp, fu, reassemble, reassemble_reporting,
};

const LEN_PREFIX: usize = 2;
const CAPTURE_PACKETS: usize = 189;
const CAPTURE_ACCESS_UNITS: usize = 75;
const SOURCE_ACCESS_UNITS: usize = 75;
const START_CODE: [u8; 3] = [0, 0, 1];

fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x80u8, if marker { 0x80 | 96 } else { 96 }];
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(&ts.to_be_bytes());
    p.extend_from_slice(&[0, 0, 0, 0]);
    p.extend_from_slice(payload);
    p
}

fn rtpdump(name: &str) -> Option<Vec<Vec<u8>>> {
    let dump = test_fixtures::require_bytes(name, "payload_h265")?;
    let mut packets = Vec::new();
    let mut at = 0;
    while at < dump.len() {
        let len = usize::from(u16::from_be_bytes([dump[at], dump[at + 1]]));
        packets.push(dump[at + LEN_PREFIX..at + LEN_PREFIX + len].to_vec());
        at += LEN_PREFIX + len;
    }
    Some(packets)
}

/// The Annex B access units of `source.hevc`: NAL units grouped where a new
/// access unit starts (an AUD, or a VCL NAL unit after a VCL NAL unit, per
/// ITU-T H.265 §7.4.2.4.4).
fn source_access_units() -> Vec<Vec<Vec<u8>>> {
    let Some(bytes) = test_fixtures::require_bytes("rtp/hevc/source.hevc", "payload_h265") else {
        return Vec::new();
    };
    let mut nals: Vec<Vec<u8>> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    let mut at = 0;
    while at + START_CODE.len() <= bytes.len() {
        if bytes[at..at + START_CODE.len()] == START_CODE {
            starts.push(at + START_CODE.len());
            at += START_CODE.len();
        } else {
            at += 1;
        }
    }
    for (n, &start) in starts.iter().enumerate() {
        let mut end = starts
            .get(n + 1)
            .map_or(bytes.len(), |&next| next - START_CODE.len());
        while end > start && bytes[end - 1] == 0 {
            end -= 1;
        }
        if end > start {
            nals.push(bytes[start..end].to_vec());
        }
    }
    let classify = |nal: &Vec<u8>| (nal[0] >> 1) & 0x3f;
    let mut units: Vec<Vec<Vec<u8>>> = Vec::new();
    let mut current: Vec<Vec<u8>> = Vec::new();
    for nal in nals {
        let unit_type = classify(&nal);
        if unit_type < 32 && current.iter().any(|prev| classify(prev) < 32) {
            units.push(core::mem::take(&mut current));
        }
        current.push(nal);
    }
    if !current.is_empty() {
        units.push(current);
    }
    units
}

fn is_vcl(unit_type: u8) -> bool {
    unit_type < 32
}

#[test]
fn both_real_captures_reassemble_to_the_source_access_units() {
    let source = source_access_units();
    assert_eq!(source.len(), SOURCE_ACCESS_UNITS, "source.hevc units");
    for name in [
        "rtp/hevc/ffmpeg-hevc-bframes.rtpdump",
        "rtp/hevc/gpac-hevc-bframes.rtpdump",
    ] {
        let Some(packets) = rtpdump(name) else { return };
        assert_eq!(packets.len(), CAPTURE_PACKETS, "{name}");
        let reassembly = reassemble_reporting(&packets).expect("reassemble");
        assert!(reassembly.damage.is_empty(), "{name}: no damage");
        assert_eq!(reassembly.units.len(), CAPTURE_ACCESS_UNITS, "{name}");
        assert!(reassembly.units[0].is_sync, "{name}: opens on an IRAP");
        let rotations: Vec<usize> = (0..source.len())
            .filter(|&shift| {
                reassembly.units.iter().enumerate().all(|(i, au)| {
                    let want: Vec<&Vec<u8>> = source[(i + shift) % source.len()]
                        .iter()
                        .filter(|n| is_vcl((n[0] >> 1) & 0x3f))
                        .collect();
                    let got: Vec<&Vec<u8>> = au
                        .nals
                        .iter()
                        .filter(|n| is_vcl((n[0] >> 1) & 0x3f))
                        .collect();
                    got == want
                })
            })
            .collect();
        assert_eq!(rotations.len(), 1, "{name}: exactly one rotation matches");
    }
}

/// Three NAL units of different sizes, the longest not last.
fn three_units() -> [Vec<u8>; 3] {
    [
        vec![0x40, 0x01, 0xAA],
        vec![0x42, 0x01, 0xBB, 0xB1, 0xB2],
        vec![0x44, 0x03, 0xCC],
    ]
}

#[test]
fn an_ap_joins_three_units_and_unwraps_back() {
    let units = three_units();
    let payload = ap(&units).expect("AP");
    let by_hand = [
        0x60, 0x01, 0x00, 0x03, 0x40, 0x01, 0xAA, 0x00, 0x05, 0x42, 0x01, 0xBB, 0xB1, 0xB2, 0x00,
        0x03, 0x44, 0x03, 0xCC,
    ];
    assert_eq!(payload, by_hand);
    let aus = reassemble(&[rtp(1, 100, true, &payload)]).expect("reassemble");
    assert_eq!(aus.len(), 1);
    assert_eq!(aus[0].nals, units);
}

/// RFC 7798 §4.4.2: F of any unit, lowest LayerId, lowest TID. The three come
/// from three different units.
#[test]
fn an_ap_header_takes_any_f_and_the_lowest_layer_and_tid() {
    let header = |f, layer, tid| {
        PayloadHeader::new(f, 1, layer, tid)
            .and_then(|h| h.try_to_bytes())
            .expect("header")
    };
    let units = [
        header(false, 40, 5),
        header(true, 45, 4),
        header(false, 50, 2),
    ];
    let payload = ap(&units).expect("AP");
    let got = PayloadHeader::parse(&payload).expect("header");
    assert_eq!(
        got,
        PayloadHeader::new(true, NAL_TYPE_AP, 40, 2).expect("header")
    );
    let clear = ap(&[header(false, 0, 1), header(false, 0, 1)]).expect("AP");
    assert!(!PayloadHeader::parse(&clear).expect("header").forbidden());
}

#[test]
fn the_ap_builder_refuses_what_an_ap_cannot_carry() {
    let nal = vec![0x40u8, 0x01, 1];
    assert!(matches!(ap::<Vec<u8>>(&[]), Err(Error::InvalidValue(_))));
    assert!(matches!(
        ap(core::slice::from_ref(&nal)),
        Err(Error::InvalidValue(_))
    ));
    assert!(matches!(
        ap(&[nal.clone(), vec![0x40]]),
        Err(Error::BufferTooShort(_))
    ));
    let nested = ap(&[nal.clone(), nal.clone()]).expect("AP");
    assert!(matches!(
        ap(&[nal.clone(), nested]),
        Err(Error::InvalidValue(_))
    ));
    let mut longest = vec![0u8; usize::from(u16::MAX)];
    longest[0] = 0x40;
    assert!(ap(&[nal.clone(), longest.clone()]).is_ok());
    longest.push(0);
    assert!(matches!(ap(&[nal, longest]), Err(Error::FieldOverflow(_))));
}

#[test]
fn an_fu_preserves_f_layer_id_and_tid_through_its_fragments() {
    // F 1, Type 19, LayerId 33, TID 3: 1 010011 100001 011.
    let mut nal = vec![0xA7, 0x0B];
    nal.extend((0..30u8).map(|i| i + 0x81));
    let fragments = fu(&nal, 7).expect("fragments");
    // Type 49 in the same header: 1 110001 100001 011; then S/E and FuType 19.
    let heads: Vec<[u8; 3]> = fragments.iter().map(|f| f.head).collect();
    assert_eq!(
        heads,
        [
            [0xE3, 0x0B, 0x93],
            [0xE3, 0x0B, 0x13],
            [0xE3, 0x0B, 0x13],
            [0xE3, 0x0B, 0x13],
            [0xE3, 0x0B, 0x53],
        ]
    );
    let packets: Vec<Vec<u8>> = fragments
        .iter()
        .enumerate()
        .map(|(n, f)| {
            let payload = [&f.head[..], &nal[f.range.clone()]].concat();
            rtp(n as u16, 7, n + 1 == fragments.len(), &payload)
        })
        .collect();
    let aus = reassemble(&packets).expect("reassemble");
    assert_eq!(aus.len(), 1);
    assert_eq!(aus[0].nals, [nal]);
    assert!(aus[0].is_sync, "IDR_W_RADL is an IRAP picture");
}

#[test]
fn the_fu_splitter_refuses_what_an_fu_cannot_carry() {
    let nal = [0x26u8, 0x01, 1, 2, 3, 4];
    assert_eq!(fu(&nal, 3).expect("two fragments").len(), 2);
    for (nal, budget) in [(&nal[..], 4), (&nal[..], 0), (&[0x62, 0x01, 1, 2, 3], 1)] {
        assert!(
            matches!(fu(nal, budget), Err(Error::InvalidValue(_))),
            "{nal:02x?} at {budget}"
        );
    }
    assert!(matches!(fu(&[0x26], 1), Err(Error::BufferTooShort(_))));
}

/// Every payload of both captures parses, serialises back to the same bytes,
/// and a changed field changes them.
#[test]
fn every_capture_payload_round_trips() {
    let mut fragments = 0;
    let mut aggregates = 0;
    for name in [
        "rtp/hevc/ffmpeg-hevc-bframes.rtpdump",
        "rtp/hevc/gpac-hevc-bframes.rtpdump",
    ] {
        let Some(packets) = rtpdump(name) else { return };
        for packet in &packets {
            let payload = rtp_packet::RtpPacket::parse(packet).expect("rtp").payload;
            let parsed = Payload::parse(payload).expect("parse payload");
            assert_eq!(parsed.try_to_bytes().expect("serialize"), payload, "{name}");
            match &parsed {
                Payload::Structure(Structure::Fragment(_)) => fragments += 1,
                Payload::Structure(Structure::Aggregation(ap)) => {
                    aggregates += 1;
                    let fewer = AggregationPacket::new(ap.units()[..2].to_vec()).expect("AP");
                    let changed = Payload::Structure(Structure::Aggregation(fewer));
                    assert_ne!(changed.try_to_bytes().expect("serialize"), payload);
                }
                _ => {}
            }
        }
    }
    assert!(fragments > 0 && aggregates > 0, "FU and AP both seen");
}

/// `F` 1, `Type` 50, `LayerId` 33, `TID` 3, then every PACI field set: `A` 1,
/// `cType` 1, `PHSsize` 2, `F0..2` 101, `Y` 1.
/// `1 110010 100001 011`, `1 000001 00010 101 1`.
const PACI_ALL_FIELDS: [u8; 8] = [0xE5, 0x0B, 0x82, 0x2B, 0x11, 0x22, 0x33, 0x44];

#[test]
fn a_paci_serialises_back_to_the_same_bytes_with_every_field_set() {
    let parsed = Payload::parse(&PACI_ALL_FIELDS).expect("PACI");
    let Payload::Paci(paci) = &parsed else {
        panic!("expected a PACI, got {parsed}");
    };
    assert!(paci.temporal_scalability());
    assert_eq!(paci.phes(), [0x11, 0x22]);
    let Structure::Single(single) = paci.payload() else {
        panic!("expected a single NAL unit");
    };
    assert_eq!(
        single.header(),
        PayloadHeader::new(true, 1, 33, 3).expect("header")
    );
    assert_eq!(single.body(), [0x33, 0x44]);
    assert_eq!(parsed.try_to_bytes().expect("serialize"), PACI_ALL_FIELDS);
}

#[test]
fn the_paci_builder_writes_figure_11_and_bounds_the_phes() {
    let nal = [0x26u8, 0x01, 0xDE, 0xAD, 0xBE];
    let single = || Structure::Single(SingleNalUnit::new(&nal).expect("NAL"));
    let paci = Paci::new(single(), true, &[0xA1, 0xA2, 0xC0]).expect("PACI");
    assert_eq!(
        Payload::Paci(paci).try_to_bytes().expect("serialize"),
        [0x64, 0x01, 0x26, 0x38, 0xA1, 0xA2, 0xC0, 0xDE, 0xAD, 0xBE]
    );
    let longest = [0u8; PACI_PHES_MAX];
    let paci = Payload::Paci(Paci::new(single(), false, &longest).expect("PACI"));
    let bytes = paci.try_to_bytes().expect("serialize");
    // PHSsize 31: 0 010011 11111 000 0.
    assert_eq!(bytes[2..4], [0x27, 0xF0]);
    assert_eq!(Payload::parse(&bytes).expect("parse"), paci);
    assert!(matches!(
        Paci::new(single(), false, &[0u8; PACI_PHES_MAX + 1]),
        Err(Error::InvalidValue(_))
    ));
}

/// A buffer longer than the payload is written only as far as the payload.
#[test]
fn serialising_into_a_buffer_checks_and_keeps_to_the_payload_length() {
    let units = three_units();
    let units = units.iter().map(Vec::as_slice).collect();
    let payload = Payload::Structure(Structure::Aggregation(
        AggregationPacket::new(units).expect("AP"),
    ));
    let len = payload.serialized_len();
    let mut buf = vec![0xEE; len + 2];
    assert_eq!(payload.serialize_into(&mut buf).expect("write"), len);
    assert_eq!(buf[len..], [0xEE, 0xEE]);
    assert!(matches!(
        payload.serialize_into(&mut buf[..len - 1]),
        Err(Error::OutputBufferTooSmall(_))
    ));
}

#[test]
fn a_header_field_wider_than_its_bits_is_refused() {
    assert!(PayloadHeader::new(true, 63, 63, 7).is_ok());
    for (unit_type, layer, tid) in [(64, 0, 0), (0, 64, 0), (0, 0, 8)] {
        assert!(matches!(
            PayloadHeader::new(false, unit_type, layer, tid),
            Err(Error::FieldOverflow(_))
        ));
    }
    assert_eq!(
        PayloadHeader::new(false, NAL_TYPE_FU, 63, 7)
            .and_then(|h| h.try_to_bytes())
            .expect("header"),
        [0x63, 0xFF]
    );
}

#[test]
fn payload_names_are_the_rfc_7798_structures() {
    let name = |bytes: &[u8]| Payload::parse(bytes).expect("payload").to_string();
    assert_eq!(name(&[0x26, 0x01, 1]), "single NAL unit packet");
    assert_eq!(name(&[0x60, 1, 0, 2, 0x40, 1, 0, 2, 0x42, 1]), "AP");
    assert_eq!(name(&[0x62, 0x01, 0x93, 1]), "FU");
    assert_eq!(name(&PACI_ALL_FIELDS), "PACI");
}

/// RFC 4566 §6: `a=fmtp:<format> <format specific parameters>`, the two
/// separated by a space and nothing else.
#[test]
fn the_fmtp_value_is_the_payload_type_a_space_and_the_parameters() {
    let vps = [0x40u8, 0x01, 0x0C];
    let sps = [0x42u8, 0x01, 0x01];
    let (pps, pps2) = ([0x44u8, 0x01, 0xC1], [0x44u8, 0x01, 0xC2]);
    let (vs, ss, ps) = ([&vps[..]], [&sps[..]], [&pps[..], &pps2[..]]);
    assert_eq!(
        fmtp(96, &SpropParameterSets::new(&vs, &ss, &ps)).as_deref(),
        Some("96 sprop-vps=QAEM; sprop-sps=QgEB; sprop-pps=RAHB,RAHC")
    );
    assert_eq!(
        fmtp(96, &SpropParameterSets::new(&[], &ss, &[])).as_deref(),
        Some("96 sprop-sps=QgEB")
    );
    assert_eq!(fmtp(96, &SpropParameterSets::default()), None);
}
