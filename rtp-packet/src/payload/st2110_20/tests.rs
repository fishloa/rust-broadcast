use super::*;
use crate::Ssrc;
use alloc::string::ToString;
use alloc::vec;

fn limits() -> DepacketiseLimits {
    DepacketiseLimits::for_profile(broadcast_core::Profile::Embedded)
}

fn format(sampling: Sampling, depth: Depth, width: u16, height: u16, scan: Scan) -> VideoFormat {
    VideoFormat::new(sampling, depth, width, height, scan).unwrap()
}

/// Figure 2 with two headers: ESN 0x0001; header 1 SRD Length 10, F 0, Row 5,
/// C 1, Offset 0 -> `00 0A | 00 05 | 80 00`; header 2 SRD Length 5, F 1, Row 6,
/// C 0, Offset 4 -> `00 05 | 80 06 | 00 04`; then 10 + 5 data octets and two
/// padding octets.
#[test]
fn figure_2_layout_parses_and_writes_back() {
    let mut wire = vec![
        0x00, 0x01, 0x00, 0x0A, 0x00, 0x05, 0x80, 0x00, 0x00, 0x05, 0x80, 0x06, 0x00, 0x04,
    ];
    wire.extend(1..=15u8);
    wire.extend([0, 0]);
    let p = VideoPayload::parse(&wire).unwrap();
    assert_eq!(p.extended_sequence_number, 1);
    assert_eq!(p.segments.len(), 2);
    let (a, b) = (p.segments[0], p.segments[1]);
    assert_eq!(
        (a.field, a.row_number, a.offset, a.data.len()),
        (false, 5, 0, 10)
    );
    assert_eq!(
        (b.field, b.row_number, b.offset, b.data),
        (true, 6, 4, &[11, 12, 13, 14, 15][..])
    );
    assert_eq!(p.padding, [0, 0]);
    assert_eq!(p.try_to_bytes().unwrap(), wire);
    assert_eq!(p.serialized_len(), wire.len());
}

/// RFC 4175 sets no header limit; a fourth header (C set on the third) reads
/// and writes back.
#[test]
fn a_fourth_header_reads_and_writes_back() {
    let four = VideoPayload::new(
        0,
        vec![
            SrdSegment::new(false, 0, 0, &[1]),
            SrdSegment::new(false, 1, 0, &[2]),
            SrdSegment::new(false, 2, 0, &[3]),
            SrdSegment::new(false, 3, 0, &[4]),
        ],
    );
    let wire = four.try_to_bytes().unwrap();
    let third_offset = EXTENDED_SEQUENCE_NUMBER_LEN + 2 * SRD_HEADER_LEN + 4;
    assert_eq!(wire[third_offset], 0x80);
    assert_eq!(wire[third_offset + SRD_HEADER_LEN], 0x00);
    assert_eq!(VideoPayload::parse(&wire).unwrap(), four);
}

/// SRD Length 0 is only allowed alone, and then carries no data (§6.1.4).
#[test]
fn zero_length_only_alone() {
    let empty = VideoPayload::new(9, vec![SrdSegment::new(false, 0, 0, &[])]);
    let wire = empty.try_to_bytes().unwrap();
    assert_eq!(wire, [0, 9, 0, 0, 0, 0, 0, 0]);
    assert_eq!(VideoPayload::parse(&wire).unwrap(), empty);
    let pair = [0, 0, 0, 0, 0, 0, 0x80, 0, 0, 1, 0, 1, 0, 0, 7];
    assert!(VideoPayload::parse(&pair).is_err());
    let bad = VideoPayload::new(
        0,
        vec![
            SrdSegment::new(false, 0, 0, &[]),
            SrdSegment::new(false, 1, 0, &[1]),
        ],
    );
    assert!(bad.try_to_bytes().is_err());
}

#[test]
fn short_inputs_and_bad_fields_are_refused() {
    let wire = VideoPayload::new(0, vec![SrdSegment::new(true, 0x7FFF, 0x7FFF, &[1, 2])])
        .try_to_bytes()
        .unwrap();
    assert_eq!(&wire[4..8], [0xFF, 0xFF, 0x7F, 0xFF]);
    for cut in 0..wire.len() {
        assert!(
            matches!(
                VideoPayload::parse(&wire[..cut]),
                Err(Error::BufferTooShort(_))
            ),
            "{cut}"
        );
    }
    let row = VideoPayload::new(0, vec![SrdSegment::new(false, 0x8000, 0, &[1])]);
    assert!(matches!(row.try_to_bytes(), Err(Error::FieldOverflow(_))));
    let offset = VideoPayload::new(0, vec![SrdSegment::new(false, 0, 0x8000, &[1])]);
    assert!(matches!(
        offset.try_to_bytes(),
        Err(Error::FieldOverflow(_))
    ));
    assert!(VideoPayload::new(0, vec![]).try_to_bytes().is_err());
    let one = VideoPayload::new(0, vec![SrdSegment::new(false, 0, 0, &[1])]);
    let mut small = [0u8; 8];
    assert!(matches!(
        one.serialize_into(&mut small),
        Err(Error::OutputBufferTooSmall(_))
    ));
}

#[test]
fn extended_sequence_number_halves() {
    let ext = extended_sequence_number(0x0001, SeqNo::new(0x0002));
    assert_eq!(ext.get(), 0x0001_0002);
    assert_eq!(split_sequence_number(ext), (1, SeqNo::new(2)));
    let p = VideoPayload::new(0xABCD, vec![]);
    assert_eq!(p.sequence_number(SeqNo::new(0xFFFF)).get(), 0xABCD_FFFF);
}

/// Every row of Tables 1 to 4 as (sampling, depth, octets, pixels).
#[test]
fn pgroups_follow_tables_1_to_4() {
    use Depth::*;
    use Sampling::*;
    let rows = [
        (YCbCr444, Bits8, 3, 1),
        (ClYCbCr444, Bits10, 15, 4),
        (ICtCp444, Bits12, 9, 2),
        (Rgb, Bits16, 6, 1),
        (Rgb, Float16, 6, 1),
        (Xyz, Bits12, 9, 2),
        (Xyz, Bits16, 6, 1),
        (Xyz, Float16, 6, 1),
        (YCbCr422, Bits8, 4, 2),
        (ClYCbCr422, Bits10, 5, 2),
        (ICtCp422, Bits12, 6, 2),
        (YCbCr422, Bits16, 8, 2),
        (ICtCp422, Float16, 8, 2),
        (YCbCr420, Bits8, 6, 4),
        (ClYCbCr420, Bits10, 15, 8),
        (ICtCp420, Bits12, 9, 4),
        (Key, Bits8, 1, 1),
        (Key, Bits10, 5, 4),
        (Key, Bits12, 3, 2),
        (Key, Bits16, 2, 1),
        (Key, Float16, 2, 1),
    ];
    for (s, d, octets, pixels) in rows {
        let p = pgroup(s, d).unwrap();
        assert_eq!((p.octets(), p.pixels()), (octets, pixels), "{s} {d}");
        assert_eq!(p.rows(), if s.is_420() { 2 } else { 1 });
    }
    for (s, d) in [
        (Xyz, Bits8),
        (Xyz, Bits10),
        (YCbCr420, Bits16),
        (ICtCp420, Float16),
    ] {
        assert_eq!(pgroup(s, d), None, "{s} {d}");
    }
    for s in Sampling::ALL {
        assert_eq!(Sampling::from_name(s.name()), Some(s));
    }
    for d in Depth::ALL {
        assert_eq!(Depth::from_name(&d.to_string()), Some(d));
    }
    assert_eq!(Sampling::from_name("BGR"), None);
}

/// Annex A Table A.1: pgroups per 180-octet block = 180 / octets, pixels per
/// 1260-octet packet = 1260 / octets x pixels.
#[test]
fn annex_a_block_sizes() {
    use Depth::*;
    use Sampling::*;
    for (s, d, per_block, pixels) in [
        (YCbCr422, Bits8, 45, 630),
        (YCbCr422, Bits10, 36, 504),
        (YCbCr422, Bits12, 30, 420),
        (YCbCr444, Bits8, 60, 420),
        (YCbCr444, Bits10, 12, 336),
        (YCbCr444, Bits12, 20, 280),
        (YCbCr444, Bits16, 30, 210),
        (YCbCr420, Bits8, 30, 840),
        (YCbCr420, Bits10, 12, 672),
        (YCbCr420, Bits12, 20, 560),
    ] {
        let p = pgroup(s, d).unwrap();
        assert_eq!(BPM_BLOCK_OCTETS / p.octets(), per_block, "{s} {d}");
        assert_eq!(
            BPM_PAYLOAD_OCTETS / p.octets() * p.pixels(),
            pixels,
            "{s} {d}"
        );
    }
    assert_eq!(BPM_PAYLOAD_OCTETS, 1260);
}

/// §6.1.5: an odd height gives the first field one more line; 4:2:0 rows are
/// pairs, numbered by their first line.
#[test]
fn geometry_of_fields_and_pairs() {
    let i = format(
        Sampling::YCbCr422,
        Depth::Bits10,
        1920,
        1081,
        Scan::Interlaced,
    );
    assert_eq!((i.rows(false), i.rows(true)), (541, 540));
    assert_eq!(i.row_octets(), 4800);
    assert_eq!(i.picture_octets(true), 540 * 4800);
    let q = format(
        Sampling::YCbCr420,
        Depth::Bits8,
        320,
        180,
        Scan::Progressive,
    );
    assert_eq!(
        (q.rows(false), q.row_octets(), q.row_number(1)),
        (90, 960, 2)
    );
    assert_eq!(q.pgroup().pixels_per_row(), 2);
    let odd = format(Sampling::Rgb, Depth::Bits10, 5, 1, Scan::Progressive);
    assert_eq!(odd.row_octets(), 30);
    assert!(VideoFormat::new(Sampling::YCbCr420, Depth::Bits8, 2, 2, Scan::Interlaced).is_err());
    assert!(VideoFormat::new(Sampling::Rgb, Depth::Bits8, 0, 2, Scan::Progressive).is_err());
    assert!(VideoFormat::new(Sampling::Rgb, Depth::Bits8, 2, 32_768, Scan::Progressive).is_err());
    assert!(VideoFormat::new(Sampling::Xyz, Depth::Bits8, 2, 2, Scan::Progressive).is_err());
    assert_eq!(Scan::Segmented.to_string(), "segmented");
    assert_eq!(
        (i.sampling(), i.depth(), i.width(), i.height(), i.scan()),
        (
            Sampling::YCbCr422,
            Depth::Bits10,
            1920,
            1081,
            Scan::Interlaced
        )
    );
}

fn picture(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// §7.7 stream (1280 px 4:2:2 10-bit: 1280 / 2 x 5 = 3200 octets a row) in
/// GPM with a 1428-octet payload: 1426 after the ESN, 1420 after one header,
/// 284 pgroups. Packet 2 starts at octet 1420 = pixel 568; packet 3 ends row 0
/// (360 octets, 1066 left), then 1054 after a header takes 1050 of row 1.
#[test]
fn general_packing_fills_to_the_budget() {
    let f = format(
        Sampling::YCbCr422,
        Depth::Bits10,
        1280,
        720,
        Scan::Progressive,
    );
    let plans = packetise(
        &f,
        false,
        f.picture_octets(false),
        Packing::General {
            max_payload_len: 1428,
        },
    )
    .unwrap();
    let seg = |p: usize, s: usize| &plans[p].segments[s];
    assert_eq!(
        (
            seg(0, 0).row_number,
            seg(0, 0).offset,
            seg(0, 0).range.clone()
        ),
        (0, 0, 0..1420)
    );
    assert_eq!(plans[0].segments.len(), 1);
    assert_eq!(
        (seg(1, 0).offset, seg(1, 0).range.clone()),
        (568, 1420..2840)
    );
    assert_eq!(
        (seg(2, 0).offset, seg(2, 0).range.clone()),
        (1136, 2840..3200)
    );
    assert_eq!(
        (
            seg(2, 1).row_number,
            seg(2, 1).offset,
            seg(2, 1).range.clone()
        ),
        (1, 0, 3200..4250)
    );
    let pic = picture(f.picture_octets(false));
    for (n, plan) in plans.iter().enumerate() {
        let len = plan.payload(0, false, &pic).unwrap().serialized_len();
        assert!(len <= 1428, "packet {n} is {len}");
        assert_eq!(plan.marker, n + 1 == plans.len());
    }
    let total: usize = plans
        .iter()
        .flat_map(|p| &p.segments)
        .map(|s| s.range.len())
        .sum();
    assert_eq!(total, 3200 * 720);
}

/// BPM, 1920 px 4:2:2 10-bit (4800 octets a row): packets of exactly 1260
/// octets; the fourth ends row 0 (1020) and starts row 1 (240).
#[test]
fn block_packing_uses_seven_blocks() {
    let f = format(
        Sampling::YCbCr422,
        Depth::Bits10,
        1920,
        4,
        Scan::Progressive,
    );
    let plans = packetise(&f, false, f.picture_octets(false), Packing::Block).unwrap();
    let data = |p: &PacketPlan| p.segments.iter().map(|s| s.range.len()).sum::<usize>();
    for p in &plans[..plans.len() - 1] {
        assert_eq!(data(p), BPM_PAYLOAD_OCTETS);
    }
    assert_eq!(plans[1].segments[0].offset, 504);
    assert_eq!(plans[3].segments[0].range, 3780..4800);
    assert_eq!(plans[3].segments[1].range, 4800..5040);
    assert_eq!(
        data(plans.last().unwrap()),
        4 * 4800 - (plans.len() - 1) * 1260
    );
    let sixteen = format(Sampling::YCbCr422, Depth::Bits16, 64, 2, Scan::Progressive);
    assert!(
        packetise(
            &sixteen,
            false,
            sixteen.picture_octets(false),
            Packing::Block
        )
        .is_err()
    );
    let narrow = format(Sampling::YCbCr422, Depth::Bits8, 2, 400, Scan::Progressive);
    assert!(packetise(&narrow, false, narrow.picture_octets(false), Packing::Block).is_err());
}

#[test]
fn packetise_refuses_bad_inputs_and_plans_an_empty_field() {
    let f = format(Sampling::Rgb, Depth::Bits8, 4, 2, Scan::Progressive);
    assert!(packetise(&f, false, 5, Packing::Block).is_err());
    let tiny = Packing::General {
        max_payload_len: EXTENDED_SEQUENCE_NUMBER_LEN + SRD_HEADER_LEN + 2,
    };
    assert!(packetise(&f, false, 24, tiny).is_err());
    let one = Packing::General {
        max_payload_len: EXTENDED_SEQUENCE_NUMBER_LEN + SRD_HEADER_LEN + 3,
    };
    assert_eq!(packetise(&f, false, 24, one).unwrap().len(), 8);
    let single = format(Sampling::Rgb, Depth::Bits8, 4, 1, Scan::Interlaced);
    let plans = packetise(&single, true, 0, Packing::Block).unwrap();
    assert_eq!(plans.len(), 1);
    let payload = plans[0].payload(0, true, &[]).unwrap();
    assert_eq!(payload.try_to_bytes().unwrap(), [0, 0, 0, 0, 0x80, 0, 0, 0]);
}

fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
    RtpPacket {
        marker,
        payload_type: 96,
        sequence_number: SeqNo::new(seq),
        timestamp: ts,
        ssrc: Ssrc::new(7),
        csrc: vec![],
        extension: None,
        padding: None,
        payload,
    }
    .try_to_bytes()
    .unwrap()
}

fn send(
    f: &VideoFormat,
    field: bool,
    pic: &[u8],
    ts: u32,
    seq: &mut u32,
    packing: Packing,
) -> Vec<Vec<u8>> {
    packetise(f, field, pic.len(), packing)
        .unwrap()
        .iter()
        .map(|plan| {
            let (high, low) = split_sequence_number(ExtendedSeqNo::new(*seq));
            *seq = seq.wrapping_add(1);
            let payload = plan
                .payload(high, field, pic)
                .unwrap()
                .try_to_bytes()
                .unwrap();
            rtp(low.into(), ts, plan.marker, &payload)
        })
        .collect()
}

#[test]
fn packetise_then_depacketise_returns_every_picture() {
    let general = Packing::General {
        max_payload_len: 1000,
    };
    for (f, packing) in [
        (
            format(
                Sampling::YCbCr420,
                Depth::Bits10,
                320,
                180,
                Scan::Progressive,
            ),
            general,
        ),
        (
            format(Sampling::YCbCr422, Depth::Bits10, 1920, 9, Scan::Interlaced),
            Packing::Block,
        ),
        (
            format(Sampling::Key, Depth::Bits12, 33, 7, Scan::Segmented),
            general,
        ),
    ] {
        let mut seq = 0xFFFF_FFF0;
        let mut packets = Vec::new();
        let mut expected = Vec::new();
        for (ts, field) in [(100, false), (100, true), (3700, false)] {
            if f.scan() == Scan::Progressive && field {
                continue;
            }
            let pic = picture(f.picture_octets(field));
            packets.extend(send(&f, field, &pic, ts, &mut seq, packing));
            expected.push(Picture {
                timestamp: ts,
                field,
                data: pic,
            });
        }
        let out = depacketise(&f, &limits(), &packets).unwrap();
        assert!(out.damage.is_empty(), "{:?}", out.damage);
        assert_eq!(out.units, expected);
    }
}

#[test]
fn depacketise_reports_each_dropped_picture_once() {
    let f = format(Sampling::Rgb, Depth::Bits8, 8, 4, Scan::Progressive);
    let general = Packing::General {
        max_payload_len: 40,
    };
    let pic = picture(f.picture_octets(false));
    let mut seq = 0;
    let good = send(&f, false, &pic, 1, &mut seq, general);
    assert!(good.len() >= 3);

    let mut lost = good.clone();
    lost.remove(1);
    let mut unmarked = good.clone();
    if let Some(last) = unmarked.last_mut() {
        let mut header = RtpPacket::parse(last).unwrap();
        header.marker = false;
        *last = header.try_to_bytes().unwrap();
    }
    unmarked.extend(send(&f, false, &pic, 2, &mut seq, general));
    let mut malformed = good.clone();
    malformed[0] = rtp(0, 1, false, &[0, 0, 0, 1]);
    let mut misplaced = good.clone();
    let wrong_row = VideoPayload::new(0, vec![SrdSegment::new(false, 9, 0, &[0; 3])]);
    misplaced[0] = rtp(0, 1, false, &wrong_row.try_to_bytes().unwrap());
    let mut skipped = good.clone();
    let start = VideoPayload::new(0, vec![SrdSegment::new(false, 0, 0, &[0; 3])]);
    skipped[0] = rtp(0, 1, false, &start.try_to_bytes().unwrap());
    let mut short = good.clone();
    short.pop();
    if let Some(last) = short.last_mut() {
        let mut header = RtpPacket::parse(last).unwrap();
        header.marker = true;
        *last = header.try_to_bytes().unwrap();
    }
    let mut open = good.clone();
    open.pop();

    for (packets, what, units) in [
        (lost, LOST_WHAT, 0),
        (unmarked, UNMARKED_WHAT, 1),
        (malformed, MALFORMED_WHAT, 0),
        (misplaced, MISPLACED_WHAT, 0),
        (skipped, MISSING_WHAT, 0),
        (short, SHORT_WHAT, 0),
        (open, UNMARKED_WHAT, 0),
    ] {
        let out = depacketise(&f, &limits(), &packets).unwrap();
        let reported: Vec<&str> = out.damage.iter().map(|d| d.what()).collect();
        assert_eq!(reported, vec![what]);
        assert_eq!(out.units.len(), units, "{what}");
    }
    assert!(depacketise(&f, &limits(), &[vec![0x80]]).is_err());
}

/// A segment is placed only at a pgroup boundary of its own row and field.
#[test]
fn placement_checks_the_geometry() {
    let f = format(Sampling::YCbCr422, Depth::Bits10, 8, 4, Scan::Interlaced);
    let at = |field, row, offset, len: usize| {
        let data = vec![0u8; len];
        f.placement(&SrdSegment::new(field, row, offset, &data))
    };
    assert_eq!(at(false, 1, 2, 5), Some(20 + 5..20 + 10));
    assert_eq!(at(true, 1, 0, 20), Some(20..40));
    assert_eq!(at(true, 2, 0, 5), None);
    assert_eq!(at(false, 0, 1, 5), None);
    assert_eq!(at(false, 0, 0, 4), None);
    assert_eq!(at(false, 0, 4, 15), None);
    let q = format(Sampling::YCbCr420, Depth::Bits8, 4, 4, Scan::Progressive);
    let data = [0u8; 6];
    assert_eq!(
        q.placement(&SrdSegment::new(false, 2, 0, &data)),
        Some(12..18)
    );
    assert_eq!(q.placement(&SrdSegment::new(false, 1, 0, &data)), None);
}

fn rgb_2x2() -> VideoFormat {
    format(Sampling::Rgb, Depth::Bits8, 2, 2, Scan::Progressive)
}

fn one_packet(seq: u16, ts: u32, marker: bool, segments: Vec<SrdSegment<'_>>) -> Vec<u8> {
    rtp(
        seq,
        ts,
        marker,
        &VideoPayload::new(0, segments).try_to_bytes().unwrap(),
    )
}

/// Review P1: row 0 twice and row 1 never sent is not a complete picture.
#[test]
fn a_duplicated_row_does_not_stand_in_for_a_missing_one() {
    let row = [1u8; 6];
    let packets = vec![one_packet(
        0,
        1,
        true,
        vec![
            SrdSegment::new(false, 0, 0, &row),
            SrdSegment::new(false, 0, 0, &row),
        ],
    )];
    let out = depacketise(&rgb_2x2(), &limits(), &packets).unwrap();
    assert!(out.units.is_empty());
    assert_eq!(out.damage.len(), 1);
}

/// Review P12: the first half of row 1 twice leaves its second half missing.
#[test]
fn an_overlapping_segment_is_not_counted_twice() {
    let row = [1u8; 6];
    let half = [2u8; 3];
    let packets = vec![one_packet(
        0,
        1,
        true,
        vec![
            SrdSegment::new(false, 0, 0, &row),
            SrdSegment::new(false, 1, 0, &half),
            SrdSegment::new(false, 1, 0, &half),
        ],
    )];
    let out = depacketise(&rgb_2x2(), &limits(), &packets).unwrap();
    assert!(out.units.is_empty());
    assert_eq!(out.damage.len(), 1);
}

/// Review P3: losing picture 1's marker packet drops picture 1 only.
#[test]
fn a_lost_marker_packet_does_not_drop_the_next_picture() {
    let row = [1u8; 6];
    let packets = vec![
        one_packet(0, 1, false, vec![SrdSegment::new(false, 0, 0, &row)]),
        one_packet(2, 2, false, vec![SrdSegment::new(false, 0, 0, &row)]),
        one_packet(3, 2, true, vec![SrdSegment::new(false, 1, 0, &row)]),
    ];
    let out = depacketise(&rgb_2x2(), &limits(), &packets).unwrap();
    assert_eq!(out.units.len(), 1);
    assert_eq!(out.units[0].timestamp, 2);
    let what: Vec<&str> = out.damage.iter().map(|d| d.what()).collect();
    assert_eq!(what, vec![UNMARKED_WHAT]);
}

/// Review P2: F is 0 for progressive video (§6.1.4).
#[test]
fn progressive_video_carries_f_zero() {
    let row = [1u8; 6];
    let packets = vec![one_packet(
        0,
        1,
        true,
        vec![
            SrdSegment::new(true, 0, 0, &row),
            SrdSegment::new(true, 1, 0, &row),
        ],
    )];
    let out = depacketise(&rgb_2x2(), &limits(), &packets).unwrap();
    assert!(out.units.is_empty());
    assert_eq!(out.damage.len(), 1);
    assert!(
        packetise(
            &rgb_2x2(),
            true,
            12,
            Packing::General {
                max_payload_len: 1400
            }
        )
        .is_err()
    );
}

#[test]
fn the_picture_limit_is_checked_before_reading() {
    let f = rgb_2x2();
    let tight = limits().with_max_picture_octets(11);
    assert!(matches!(
        depacketise(&f, &tight, &[]),
        Err(Error::LimitExceeded(_))
    ));
    assert!(depacketise(&f, &limits().with_max_picture_octets(12), &[]).is_ok());
    let field = format(Sampling::Rgb, Depth::Bits8, 2, 3, Scan::Interlaced);
    assert_eq!(field.picture_octets(false), 12);
    assert!(depacketise(&field, &limits().with_max_picture_octets(11), &[]).is_err());
}

/// Review P4: an SDP-legal 32767 x 32767 16-bit RGB stream is refused by the
/// preset, not allocated.
#[test]
fn the_preset_refuses_a_six_gigabyte_picture() {
    let f = format(
        Sampling::Rgb,
        Depth::Bits16,
        32_767,
        32_767,
        Scan::Progressive,
    );
    assert!(f.picture_octets(false) > limits().max_picture_octets);
    assert!(depacketise(&f, &limits(), &[]).is_err());
}

/// Review P10: a picture shorter than the plan is an error, not an empty
/// segment.
#[test]
fn a_short_picture_is_refused_by_the_plan() {
    let f = rgb_2x2();
    let plans = packetise(
        &f,
        false,
        12,
        Packing::General {
            max_payload_len: 1400,
        },
    )
    .unwrap();
    assert!(matches!(
        plans[0].payload(0, false, &[0u8; 3]),
        Err(Error::BufferTooShort(_))
    ));
}
