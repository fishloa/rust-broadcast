//! Full-section round-trip: build a `SpliceInfoSection` around each command and
//! descriptor, serialize → parse → equal, and parse → serialize → byte-identical.
//! Round-trip is the crate's primary, fabrication-proof correctness oracle.

use broadcast_core::{Parse, Serialize};
use scte35_splice::SpliceInfoSection;
use scte35_splice::commands::{
    AnyCommand, BandwidthReservation, PrivateCommand, ProgramSplice, SpliceInsert, SpliceMode,
    SpliceNull, SpliceSchedule, SpliceScheduleEvent, TimeSignal,
};
use scte35_splice::descriptor_loop::SpliceDescriptorLoop;
use scte35_splice::descriptors::{
    AudioComponent, AudioDescriptor, AvailDescriptor, CUEI, DtmfDescriptor, SegmentationDescriptor,
    SegmentationTypeId, SegmentationUpidType, SubSegments, TimeDescriptor,
};
use scte35_splice::time::{BreakDuration, SpliceTime};

/// Serialize a section, parse it back, assert equality and byte-identity.
fn section_round_trip(section: &SpliceInfoSection) {
    let bytes = section.try_to_bytes().unwrap();
    assert_eq!(bytes[0], 0xFC, "table_id");
    let parsed = SpliceInfoSection::parse(&bytes).expect("re-parse");
    assert_eq!(*section, parsed, "struct equality");
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes, "byte identity");
}

fn clear(command: AnyCommand<'static>) -> SpliceInfoSection<'static> {
    let mut s = SpliceInfoSection::new_clear(command, SpliceDescriptorLoop::new(&[]));
    s.pts_adjustment = 0x1_2345_6789 & ((1 << 33) - 1);
    s.tier = 0x123;
    s.sap_type = 0x1;
    s
}

#[test]
fn splice_null_section() {
    section_round_trip(&clear(AnyCommand::SpliceNull(SpliceNull)));
}

#[test]
fn bandwidth_reservation_section() {
    section_round_trip(&clear(AnyCommand::BandwidthReservation(
        BandwidthReservation,
    )));
}

#[test]
fn time_signal_section() {
    section_round_trip(&clear(AnyCommand::TimeSignal(TimeSignal {
        splice_time: SpliceTime::at(
            broadcast_common::clock33::Clock33::try_new(0x0_0ABC_DEF0).expect("in range"),
        ),
    })));
    section_round_trip(&clear(AnyCommand::TimeSignal(TimeSignal::default())));
}

#[test]
fn private_command_section() {
    let cmd = PrivateCommand {
        identifier: 0x4F_4F_4F_4F,
        private_bytes: &[0x01, 0x02, 0x03],
    };
    let mut s = SpliceInfoSection::new_clear(
        AnyCommand::PrivateCommand(cmd),
        SpliceDescriptorLoop::new(&[]),
    );
    s.tier = 0xFFF;
    section_round_trip(&s);
}

#[test]
fn splice_insert_section() {
    let cmd = SpliceInsert {
        splice_event_id: 0x4800_00AB,
        out_of_network_indicator: true,
        mode: SpliceMode::Program(ProgramSplice::At(SpliceTime::at(
            broadcast_common::clock33::Clock33::try_new(0x0_1111_2222).expect("in range"),
        ))),
        break_duration: Some(BreakDuration::new(false, 90_000 * 15)),
        unique_program_id: 0xBEEF,
        avail_num: 2,
        avails_expected: 5,
        ..Default::default()
    };
    section_round_trip(&clear(AnyCommand::SpliceInsert(cmd)));
}

#[test]
fn splice_schedule_section() {
    let cmd = SpliceSchedule {
        events: vec![SpliceScheduleEvent {
            splice_event_id: 1,
            out_of_network_indicator: true,
            utc_splice_time: Some(0x1234_5678),
            unique_program_id: 3,
            ..Default::default()
        }],
    };
    section_round_trip(&clear(AnyCommand::SpliceSchedule(cmd)));
}

#[test]
fn unknown_command_section_round_trips() {
    // Reserved splice_command_type 0x03 with a raw body.
    let s = SpliceInfoSection::new_clear(
        AnyCommand::Unknown {
            command_type: 0x03,
            body: &[0xDE, 0xAD, 0xBE, 0xEF],
        },
        SpliceDescriptorLoop::new(&[]),
    );
    section_round_trip(&s);
}

/// A section carrying a full descriptor loop with one of every typed splice
/// descriptor plus an unknown tag.
#[test]
fn section_with_full_descriptor_loop() {
    // Build the descriptor loop bytes from each descriptor's serializer.
    let mut loop_bytes = Vec::new();
    loop_bytes.extend(
        AvailDescriptor {
            identifier: CUEI,
            provider_avail_id: 0x99,
        }
        .try_to_bytes()
        .unwrap(),
    );
    loop_bytes.extend(
        DtmfDescriptor {
            identifier: CUEI,
            preroll: 50,
            dtmf_chars: vec![b'1', b'2', b'#'],
            ..DtmfDescriptor::default()
        }
        .try_to_bytes()
        .unwrap(),
    );
    loop_bytes.extend(
        SegmentationDescriptor {
            segmentation_event_id: 0x55,
            segmentation_upid_type: SegmentationUpidType::AdId,
            segmentation_upid: b"ABCD12345678",
            segmentation_type_id: SegmentationTypeId::ProviderPlacementOpportunityStart,
            segment_num: 1,
            segments_expected: 1,
            sub_segments: Some(SubSegments {
                sub_segment_num: 1,
                sub_segments_expected: 4,
            }),
            ..Default::default()
        }
        .try_to_bytes()
        .unwrap(),
    );
    loop_bytes.extend(
        TimeDescriptor {
            identifier: CUEI,
            tai_seconds: 0x1122_3344_5566 & ((1 << 48) - 1),
            tai_ns: 0xAABB_CCDD,
            utc_offset: 37,
        }
        .try_to_bytes()
        .unwrap(),
    );
    loop_bytes.extend(
        AudioDescriptor {
            identifier: CUEI,
            components: vec![AudioComponent {
                component_tag: 0xFF,
                iso_code: *b"eng",
                bit_stream_mode: 0b001,
                num_channels: 0b0010,
                full_srvc_audio: true,
            }],
            ..AudioDescriptor::default()
        }
        .try_to_bytes()
        .unwrap(),
    );
    // An unknown splice_descriptor_tag 0xC0 with a raw body.
    loop_bytes.extend_from_slice(&[0xC0, 0x02, 0xCA, 0xFE]);

    let section = SpliceInfoSection::new_clear(
        AnyCommand::TimeSignal(TimeSignal {
            splice_time: SpliceTime::at(
                broadcast_common::clock33::Clock33::try_new(0x1000).expect("in range"),
            ),
        }),
        SpliceDescriptorLoop::new(&loop_bytes),
    );
    section_round_trip(&section);

    // All six descriptors walk out typed/unknown.
    let names: Vec<_> = section.descriptors().map(|d| d.unwrap().name()).collect();
    assert_eq!(
        names,
        vec!["AVAIL", "DTMF", "SEGMENTATION", "TIME", "AUDIO", "UNKNOWN"]
    );
}

/// Encrypted sections keep the encrypted region raw and round-trip losslessly.
#[test]
fn encrypted_section_round_trips_raw() {
    // splice_command_type..E_CRC_32 kept verbatim (we do not decrypt).
    let encrypted = [0x06u8, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00, 0x11, 0x22];
    let section = SpliceInfoSection {
        sap_type: 0x3,
        protocol_version: 0,
        encrypted_packet: true,
        encryption_algorithm: 1, // DES-ECB
        pts_adjustment: 0x100,
        cw_index: 7,
        tier: 0x0AB,
        clear: None,
        encrypted_payload: Some(&encrypted),
        // W1 (#1102): a real splice_command_length (arbitrary, since we
        // don't decrypt), distinct from the deprecated 0xFFF sentinel — must
        // round-trip through the wire bytes, not just the Rust struct.
        encrypted_splice_command_length: Some(3),
    };
    let bytes = section.try_to_bytes().unwrap();
    let parsed = SpliceInfoSection::parse(&bytes).unwrap();
    assert!(parsed.encrypted_packet);
    assert_eq!(parsed.encryption_algorithm, 1);
    assert_eq!(parsed.encrypted_payload, Some(&encrypted[..]));
    assert_eq!(parsed.encrypted_splice_command_length, Some(3));
    assert!(parsed.clear.is_none());
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
}

/// W1 (#1102): the real `splice_command_length` must appear on the wire
/// (bytes 11-12), not the deprecated `0xFFF` sentinel this crate's own
/// clear-path parser rejects.
#[test]
fn encrypted_splice_command_length_written_verbatim_not_sentinel() {
    let encrypted = [0x06u8, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00, 0x11, 0x22];
    let section = SpliceInfoSection {
        sap_type: 0x3,
        protocol_version: 0,
        encrypted_packet: true,
        encryption_algorithm: 1,
        pts_adjustment: 0,
        cw_index: 0,
        tier: 0,
        clear: None,
        encrypted_payload: Some(&encrypted),
        encrypted_splice_command_length: Some(0x0AB),
    };
    let bytes = section.try_to_bytes().unwrap();
    let scl = (u16::from(bytes[11] & 0x0F) << 8) | u16::from(bytes[12]);
    assert_eq!(scl, 0x0AB, "the real value must be on the wire, not 0xFFF");
}

/// 33-bit `pts_adjustment` wrap boundary (§9.6.1: carry ignored on overflow).
#[test]
fn pts_adjustment_33bit_wrap_boundary() {
    use scte35_splice::time::{PTS_MAX, PTS_MODULUS, pts_add_wrapping};

    // The maximum 33-bit pts_adjustment round-trips through the section.
    let mut s = SpliceInfoSection::new_clear(
        AnyCommand::SpliceNull(SpliceNull),
        SpliceDescriptorLoop::new(&[]),
    );
    s.pts_adjustment = PTS_MAX;
    section_round_trip(&s);

    // A pts_adjustment above the 33-bit range is rejected by serialize.
    let mut bad = SpliceInfoSection::new_clear(
        AnyCommand::SpliceNull(SpliceNull),
        SpliceDescriptorLoop::new(&[]),
    );
    bad.pts_adjustment = PTS_MODULUS; // 2^33, one past the max
    let mut buf = vec![0u8; bad.serialized_len()];
    assert_eq!(
        bad.serialize_into(&mut buf).err(),
        Some(scte35_splice::Error::FieldOverflow(
            broadcast_core::error::FieldOverflow::new(
                "splice_info_section.pts_adjustment",
                PTS_MODULUS,
                PTS_MAX
            )
        ))
    );

    // Adding pts_adjustment to a pts_time wraps modulo 2^33, dropping the carry.
    assert_eq!(pts_add_wrapping(PTS_MAX, 1), 0);
    assert_eq!(pts_add_wrapping(PTS_MAX, 5), 4);
}

/// #216: section_length == 0 → total == 3 → crc_pos underflow panic.
/// Must return Err, not panic.
#[test]
fn section_length_zero_no_underflow() {
    // Construct bytes: table_id=0xFC, section_length=0 (<= bytes 1-2).
    let data = [0xFC, 0x00, 0x00];
    let err = SpliceInfoSection::parse(&data).unwrap_err();
    assert!(matches!(err, scte35_splice::Error::BufferTooShort(..)));
}

fn with_crc(mut v: Vec<u8>) -> Vec<u8> {
    let crc = broadcast_common::crc32_mpeg2::compute(&v);
    v.extend_from_slice(&crc.to_be_bytes());
    v
}

fn null_section_with(byte1_flags: u8, command_body: &[u8]) -> Vec<u8> {
    let mut v = vec![
        0xFC,
        0x30 | byte1_flags,
        0x00,
        0x00,
        0x00,
        0,
        0,
        0,
        0,
        0,
        0xFF,
        0xF0 | (command_body.len() >> 8) as u8,
        command_body.len() as u8,
        0x00,
    ];
    v.extend_from_slice(command_body);
    v.extend_from_slice(&[0x00, 0x00]);
    v[2] = (v.len() + 4 - 3) as u8;
    with_crc(v)
}

#[test]
fn a_splice_null_with_excess_command_bytes_is_rejected_not_shrunk() {
    let wire = null_section_with(0, &[0xDE, 0xAD, 0xBE, 0xEF]);
    assert!(SpliceInfoSection::parse(&wire).is_err());
}

#[test]
fn a_splice_null_with_an_exact_command_still_round_trips() {
    let wire = null_section_with(0, &[]);
    let parsed = SpliceInfoSection::parse(&wire).unwrap();
    assert_eq!(parsed.try_to_bytes().unwrap(), wire);
}

#[test]
fn an_avail_descriptor_with_excess_bytes_is_rejected_not_shrunk() {
    let raw = [
        0x00, 0x0A, b'C', b'U', b'E', b'I', 0x00, 0x00, 0x00, 0x01, 0xAA, 0xBB,
    ];
    let mut it = scte35_splice::descriptors::parse_loop(&raw);
    assert!(it.next().unwrap().is_err());
}

#[test]
fn a_set_section_syntax_or_private_indicator_is_rejected_not_cleared() {
    for flags in [0x80u8, 0x40, 0xC0] {
        let wire = null_section_with(flags, &[]);
        assert!(
            SpliceInfoSection::parse(&wire).is_err(),
            "byte1 flags {flags:#04x}"
        );
    }
}

/// The section's descriptor loop is typed and keeps its bytes: a section
/// carrying an avail descriptor and a tag this crate does not implement
/// round-trips byte-exactly, walks both entries structurally, and dispatches
/// the known one to a typed descriptor with the unknown one kept verbatim.
#[test]
fn descriptor_loop_is_typed_and_keeps_unknown_bytes() {
    let loop_bytes = [
        // avail_descriptor (tag 0x00): identifier CUEI + 4 provider bytes.
        0x00u8, 0x08, 0x43, 0x55, 0x45, 0x49, 0x00, 0x00, 0x00, 0x01,
        // a tag with no implementation, body left verbatim.
        0xC0, 0x02, 0xCA, 0xFE,
    ];
    let section = SpliceInfoSection::new_clear(
        AnyCommand::SpliceNull(SpliceNull),
        SpliceDescriptorLoop::new(&loop_bytes),
    );
    let wire = section.try_to_bytes().expect("serialize");
    let parsed = SpliceInfoSection::parse(&wire).expect("parse");
    assert_eq!(parsed.try_to_bytes().expect("re-serialize"), wire);

    let clear = parsed.clear.as_ref().expect("clear section");
    assert_eq!(clear.descriptor_loop.raw(), &loop_bytes[..]);

    let entries: Vec<_> = clear
        .descriptor_loop
        .entries()
        .map(|e| e.expect("framed loop"))
        .collect();
    assert_eq!(entries.len(), 2);
    assert_eq!((entries[0].tag, entries[0].body.len()), (0x00, 8));
    assert_eq!((entries[1].tag, entries[1].body), (0xC0, &[0xCA, 0xFE][..]));

    let typed: Vec<_> = parsed.descriptors().collect();
    assert_eq!(typed.len(), 2);
    assert!(matches!(
        typed[0].as_ref().unwrap(),
        scte35_splice::descriptors::AnySpliceDescriptor::Avail(_)
    ));
    assert!(matches!(
        typed[1].as_ref().unwrap(),
        scte35_splice::descriptors::AnySpliceDescriptor::Unknown { tag: 0xC0, .. }
    ));
}

/// A whole `splice_info_section` carrying an unknown descriptor whose
/// `descriptor_length` is 255 (Table 17 limits typed descriptors to 254, but an
/// unknown descriptor is opaque and must be written back byte for byte).
#[test]
fn unknown_descriptor_of_length_255_round_trips_in_a_whole_section() {
    let mut loop_bytes = vec![0xC0u8, 255];
    loop_bytes.extend((0..255u16).map(|i| (i % 251) as u8));
    let section = SpliceInfoSection::new_clear(
        AnyCommand::SpliceNull(SpliceNull),
        SpliceDescriptorLoop::new(&loop_bytes),
    );
    let wire = section.try_to_bytes().expect("serialize");
    let parsed = SpliceInfoSection::parse(&wire).expect("parse");
    assert_eq!(parsed.try_to_bytes().expect("re-serialize"), wire);

    let clear = parsed.clear.as_ref().expect("clear section");
    assert_eq!(clear.descriptor_loop.raw(), &loop_bytes[..]);

    let entries: Vec<_> = clear
        .descriptor_loop
        .entries()
        .map(|e| e.expect("framed loop"))
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!((entries[0].tag, entries[0].body.len()), (0xC0, 255));

    let typed: Vec<_> = parsed.descriptors().collect();
    assert_eq!(typed.len(), 1);
    assert!(matches!(
        typed[0].as_ref().unwrap(),
        scte35_splice::descriptors::AnySpliceDescriptor::Unknown { tag: 0xC0, body }
            if body.len() == 255
    ));
}
