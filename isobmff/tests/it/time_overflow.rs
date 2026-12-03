//! Arithmetic that leaves the 64-bit range is reported and drops what it
//! described; it never pins a clock or points a sample at the wrong bytes.

use broadcast_core::Serialize;
use broadcast_core::damage::{DamageKind, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use isobmff::writer::{
    FragmentedWriter, SampleEntry, SampleMeta, TrackSetup, Writer, fragmented_segment,
};
use isobmff::{Mode, Reader, ReaderConfig, SampleOrder, Step};

const TRACK: u32 = 1;
const BOX_HEADER: usize = 8;

fn setup() -> TrackSetup {
    TrackSetup::new(
        TrackId::new(TRACK),
        *b"vide",
        b"VideoHandler\0".to_vec(),
        Timescale::try_new(1000).expect("timescale"),
        SampleEntry::Raw {
            fourcc: *b"avc1",
            body: vec![0, 0, 0, BOX_HEADER as u8, b'a', b'v', b'c', b'1'],
        },
    )
}

fn writer() -> FragmentedWriter {
    Writer::fragmented(
        vec![setup()],
        Timescale::try_new(1000).expect("timescale"),
        test_harness::isobmff_limits(),
    )
    .expect("writer")
}

fn config(bytes: &[u8], mode: Mode) -> ReaderConfig {
    ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime)
        .with_mode(mode)
}

fn fragment() -> Vec<u8> {
    let meta = SampleMeta {
        duration: 1,
        composition_offset: 0,
        sync: true,
        aux: None,
        description_index: 1,
    };
    let samples = [isobmff::writer::SampleData {
        meta: &meta,
        data: &[9],
    }];
    let tracks = [isobmff::writer::FragmentTrack {
        track_id: TrackId::new(TRACK),
        base_decode_time: u64::MAX,
        samples: &samples,
        trex: Default::default(),
    }];
    let bytes = fragmented_segment(
        &tracks,
        &isobmff::writer::FragmentOptions {
            sequence_number: 1,
            styp: None,
            events: &[],
            layout: None,
            position: 0,
        },
    )
    .expect("fragment")
    .bytes;
    let mut out = writer().init().expect("init");
    out.extend_from_slice(&bytes);
    out
}

fn drive(
    bytes: &[u8],
    mode: Mode,
) -> (
    Vec<u64>,
    Vec<broadcast_core::damage::Damage>,
    Option<String>,
) {
    let mut reader = Reader::new(config(bytes, mode));
    let mut times = Vec::new();
    let mut reports = Vec::new();
    loop {
        match reader.step() {
            Ok(Step::Need(range)) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Ok(Step::Sample(sample)) => times.push(sample.decode_time),
            Ok(Step::Damage(damage)) => reports.push(damage),
            Ok(Step::Done) => return (times, reports, None),
            Ok(_) => {}
            Err(error) => return (times, reports, Some(format!("{error:?}"))),
        }
    }
}

#[test]
fn a_trun_duration_past_u64_drops_the_fragment_and_reports_it() {
    let bytes = fragment();
    let (times, reports, error) = drive(&bytes, Mode::Permissive);
    assert!(error.is_none(), "{error:?}");
    assert!(times.is_empty(), "no sample with a pinned time: {times:?}");
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].kind(), DamageKind::MediaUnitDropped);
    assert_eq!(reports[0].severity(), Severity::Degraded);
    assert_eq!(reports[0].what(), "decode-time-overflow");
    assert_eq!(
        reports[0].fourcc(),
        Some(*b"trun"),
        "the box that stated the duration"
    );
}

#[test]
fn a_trun_duration_past_u64_is_an_error_in_strict_mode() {
    let bytes = fragment();
    let (times, _, error) = drive(&bytes, Mode::Strict);
    assert!(times.is_empty(), "{times:?}");
    assert!(
        error
            .as_deref()
            .is_some_and(|error| error.contains("ArithmeticOverflow")),
        "{error:?}"
    );
}

fn sidx_file() -> Vec<u8> {
    let index = isobmff::timing::SegmentIndexBox::new(
        1,
        0,
        TRACK,
        Timescale::try_new(1000).expect("timescale"),
        u64::MAX - 1,
        0,
        vec![isobmff::timing::SidxReference {
            reference_type: 0,
            referenced_size: 8,
            subsegment_duration: 10,
            starts_with_sap: 1,
            sap_type: 1,
            sap_delta_time: 0,
        }],
    );
    let mut bytes = writer().init().expect("init");
    bytes.extend_from_slice(&index.try_to_bytes().expect("sidx"));
    bytes
}

fn until_tracks(bytes: &[u8], mode: Mode) -> Reader {
    let mut reader = Reader::new(config(bytes, mode));
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Tracks(_) => return reader,
            Step::Damage(_) | Step::Metadata(_) => {}
            _ => panic!("an unexpected step before the tracks were read"),
        }
    }
}

fn after_seek(
    reader: &mut Reader,
    bytes: &[u8],
) -> (Vec<broadcast_core::damage::Damage>, Option<String>) {
    let mut reports = Vec::new();
    loop {
        match reader.step() {
            Ok(Step::Need(range)) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                if let Err(error) =
                    reader.supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                {
                    return (reports, Some(format!("{error:?}")));
                }
            }
            Ok(Step::Damage(damage)) => reports.push(damage),
            Ok(Step::Done) => return (reports, None),
            Ok(_) => panic!("the overflowing reference is not followed"),
            Err(error) => return (reports, Some(format!("{error:?}"))),
        }
    }
}

#[test]
fn a_sidx_reference_end_past_u64_is_reported_and_not_followed() {
    let bytes = sidx_file();
    let mut reader = until_tracks(&bytes, Mode::Permissive);
    reader
        .seek_to(TrackId::new(TRACK), u64::MAX)
        .expect("a permissive seek continues");
    let (reports, error) = after_seek(&mut reader, &bytes);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].kind(), DamageKind::MediaUnitDropped);
    assert_eq!(reports[0].what(), "index-end-overflow");
    assert_eq!(reports[0].fourcc(), Some(*b"sidx"));
}

#[test]
fn a_sidx_reference_end_past_u64_is_an_error_in_strict_mode() {
    let bytes = sidx_file();
    let mut reader = until_tracks(&bytes, Mode::Strict);
    reader
        .seek_to(TrackId::new(TRACK), u64::MAX)
        .expect("a strict seek starts scanning");
    let (_, error) = after_seek(&mut reader, &bytes);
    assert!(
        error
            .as_deref()
            .is_some_and(|error| error.contains("ArithmeticOverflow")),
        "{error:?}"
    );
}
