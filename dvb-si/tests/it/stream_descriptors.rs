//! Every `table_id` 0x3D section of the real captures and of the
//! `tstabcomp`-built fixture, parsed typed and re-serialized byte for byte.
//!
//! Expected counts come from TSDuck `tstables FILE --all-sections --tid 0x3D
//! --log-hexa-line` (3.44-4676), not from this crate. Our reassembler and
//! `tstables` agree on every count below.
#![cfg(feature = "ts")]

use broadcast_core::{Parse, Serialize};
use dvb_si::descriptors::stream::{
    AnyStreamDescriptor, NptReferenceDescriptor, StreamDescriptorSelector, StreamEventDescriptor,
};
use dvb_si::tables::dsmcc::DsmccSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{SectionReassembler, TS_PACKET_SIZE, TsPacket};

const TABLE_ID: u8 = 0x3D;

/// `drop_duplicates` applies the H.222.0 §2.4.3.3 rule TSDuck follows: a
/// packet byte-identical to the previous one of its PID is the permitted
/// duplicate and carries no new data.
fn sections_on(data: &[u8], pid: u16, drop_duplicates: bool) -> Vec<Vec<u8>> {
    let want = Pid::try_new(pid).expect("pid fits the 13-bit field");
    let mut reassembler = SectionReassembler::default();
    let mut out = Vec::new();
    let mut previous: Option<&[u8]> = None;
    for chunk in data.chunks_exact(TS_PACKET_SIZE) {
        let Ok(pkt) = TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pid != want {
            continue;
        }
        let duplicate = previous == Some(chunk);
        previous = Some(chunk);
        if drop_duplicates && duplicate {
            continue;
        }
        if let Some(payload) = pkt.payload {
            reassembler.feed(payload, pkt.header.pusi);
            while let Some(sec) = reassembler.pop_section() {
                if sec.first() == Some(&TABLE_ID) {
                    out.push(sec.to_vec());
                }
            }
        }
    }
    out
}

fn ser<S: Serialize>(s: &S) -> Vec<u8>
where
    S::Error: std::fmt::Debug,
{
    let mut b = vec![0u8; s.serialized_len()];
    s.serialize_into(&mut b).unwrap();
    b
}

#[derive(Default)]
struct Tally {
    sections: usize,
    descriptors: usize,
    events: usize,
    npts: usize,
    unknown: usize,
}

fn walk(sections: &[Vec<u8>]) -> Tally {
    let mut t = Tally::default();
    for wire in sections {
        let sec = DsmccSection::parse(wire).expect("0x3D section parses");
        assert_eq!(ser(&sec), *wire, "section round trip");
        assert!(sec.stream_descriptor_selector().is_some());
        let mut rebuilt = Vec::new();
        for item in sec.stream_descriptors().unwrap().iter() {
            t.descriptors += 1;
            match item.expect("descriptor parses") {
                AnyStreamDescriptor::StreamEvent(e) => {
                    t.events += 1;
                    rebuilt.extend(ser(&e));
                }
                AnyStreamDescriptor::NptReference(n) => {
                    t.npts += 1;
                    rebuilt.extend(ser(&n));
                }
                AnyStreamDescriptor::Unknown { tag, body } => {
                    t.unknown += 1;
                    rebuilt.extend([tag, u8::try_from(body.len()).unwrap()]);
                    rebuilt.extend(body);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(rebuilt, sec.payload, "descriptor list round trip");
        t.sections += 1;
    }
    t
}

fn capture(rel: &str, pid: u16) -> Option<Vec<Vec<u8>>> {
    let path = test_fixtures::require(rel, "stream_descriptors")?;
    Some(sections_on(&std::fs::read(path).unwrap(), pid, true))
}

fn do_it_now_events(rel: &str, pid: u16, expected: usize) {
    let Some(sections) = capture(rel, pid) else {
        return;
    };
    let t = walk(&sections);
    assert_eq!(
        (t.sections, t.descriptors, t.events),
        (expected, expected, expected)
    );
    for wire in &sections {
        let sec = DsmccSection::parse(wire).unwrap();
        assert_eq!(
            sec.stream_descriptor_selector(),
            Some(StreamDescriptorSelector::DoItNowEvent { event_id: 1 })
        );
        let Some(Ok(AnyStreamDescriptor::StreamEvent(e))) =
            sec.stream_descriptors().unwrap().iter().next()
        else {
            panic!("0x1A expected")
        };
        assert_eq!(e.event_npt, 0);
        assert_eq!(e.event_id, 1);
        assert!(!e.private_data.is_empty());
    }
}

#[test]
fn orf3_dvbs2_111_events() {
    do_it_now_events("ts/orf3-dvbs2-raw-zenith-tv.ts", 0x1C90, 111);
}

/// `tstables` reports 111; the capture holds each packet of this PID twice
/// (298 of 416 are consecutive byte-identical copies), and without dropping
/// the permitted duplicates the reassembler yields 400 sections.
#[test]
fn orf3_without_duplicate_rule_counts_the_repeated_packets() {
    let Some(path) = test_fixtures::require("ts/orf3-dvbs2-raw-zenith-tv.ts", "stream_descriptors")
    else {
        return;
    };
    let all = sections_on(&std::fs::read(path).unwrap(), 0x1C90, false);
    assert_eq!(all.len(), 400);
    assert_eq!(walk(&all).sections, 400);
}

#[test]
fn rai_1_teletext_6_events() {
    do_it_now_events("ts/rai-1-teletext-foreign-pts-30s-zenith-tv.ts", 0x0C1D, 6);
}

#[test]
fn rai_gulp_11_events() {
    do_it_now_events("ts/live-channels/rai-gulp-8-mb.ts", 0x0C1D, 11);
}

#[test]
fn rai_news_7_events() {
    do_it_now_events("ts/live-channels/rai-news-24-8-mb.ts", 0x0C1D, 7);
}

#[test]
fn tsduck_test_108_one_event_with_timestamp_text() {
    let Some(sections) = capture("suites/tsduck/input/test-108.ts", 0x0C1D) else {
        return;
    };
    let t = walk(&sections);
    assert_eq!((t.sections, t.events), (1, 1));
    let sec = DsmccSection::parse(&sections[0]).unwrap();
    let Some(Ok(AnyStreamDescriptor::StreamEvent(e))) =
        sec.stream_descriptors().unwrap().iter().next()
    else {
        panic!("0x1A expected")
    };
    assert_eq!(e.private_data, b"2021-02-26T07:21:06.851Z");
}

#[test]
fn tsduck_test_062_tag_0x40_is_not_network_name() {
    let Some(sections) = capture("suites/tsduck/input/test-062.ts", 0x0589) else {
        return;
    };
    let t = walk(&sections);
    assert_eq!(
        (t.sections, t.descriptors, t.unknown, t.events, t.npts),
        (9, 18, 18, 0, 0)
    );
    for wire in &sections {
        let sec = DsmccSection::parse(wire).unwrap();
        for item in sec.stream_descriptors().unwrap().iter() {
            assert!(matches!(
                item.unwrap(),
                AnyStreamDescriptor::Unknown { tag: 0x40, .. }
            ));
        }
    }
}

#[test]
fn tstabcomp_built_sections_carry_every_value() {
    let data = test_fixtures::read("si/dsmcc-stream/stream-descriptors.bin");
    let mut sections = Vec::new();
    let mut rest = &data[..];
    while !rest.is_empty() {
        let len = 3 + usize::from(u16::from_be_bytes([rest[1] & 0x0F, rest[2]]));
        sections.push(rest[..len].to_vec());
        rest = &rest[len..];
    }
    assert_eq!(sections.len(), 3);
    let t = walk(&sections);
    assert_eq!((t.sections, t.descriptors, t.events, t.npts), (3, 5, 3, 2));

    let sec = DsmccSection::parse(&sections[0]).unwrap();
    assert_eq!(
        sec.stream_descriptor_selector(),
        Some(StreamDescriptorSelector::OtherStreamDescriptors { low: 1 })
    );
    assert_eq!(sec.version_number, 3);
    let Some(Ok(AnyStreamDescriptor::StreamEvent(e))) =
        sec.stream_descriptors().unwrap().iter().next()
    else {
        panic!("0x1A expected")
    };
    assert_eq!(
        e,
        StreamEventDescriptor::new(0x8123, 0x1_A5A5_5A5A, &[0xCA, 0xFE, 0xBA, 0xBE])
    );

    let sec = DsmccSection::parse(&sections[1]).unwrap();
    assert_eq!(
        sec.stream_descriptor_selector(),
        Some(StreamDescriptorSelector::NptReferences { low: 1 })
    );
    let Some(Ok(AnyStreamDescriptor::NptReference(n))) =
        sec.stream_descriptors().unwrap().iter().next()
    else {
        panic!("0x17 expected")
    };
    assert_eq!(
        n,
        NptReferenceDescriptor::new(true, 0x2A, 0x1_2345_6789, 0x0_8765_4321, 0x0102, 0x0304)
    );

    let sec = DsmccSection::parse(&sections[2]).unwrap();
    let items: Vec<_> = sec
        .stream_descriptors()
        .unwrap()
        .iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(items.len(), 3);
    assert!(matches!(&items[0], AnyStreamDescriptor::StreamEvent(e)
        if e.event_id == 0x8001 && e.event_npt == 7 && e.private_data == [1, 2, 3]));
    assert!(matches!(&items[1], AnyStreamDescriptor::NptReference(n)
        if !n.post_discontinuity && n.content_id == 5 && n.stc_reference == 0xF0F0_F0F0 && n.npt_reference == 0x1_F0F0_F0F0
            && n.scale_numerator == 1 && n.scale_denominator == 1));
    assert!(matches!(&items[2], AnyStreamDescriptor::StreamEvent(e)
        if e.event_id == 0x8002 && e.event_npt == 0x1_0000_0000 && e.private_data == [0xFF]));
}

#[test]
fn a_non_stream_section_has_no_stream_view() {
    let sec = DsmccSection::new(0x3B, 1, 0, true, 0, 0, &[]);
    assert!(sec.stream_descriptors().is_none());
    assert!(sec.stream_descriptor_selector().is_none());
}
