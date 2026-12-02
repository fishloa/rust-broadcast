//! What the readers hold for hostile input stays under the caller's bounds:
//! queued `moof`s are charged by the samples they decode to, not by their
//! size in the file; top-level boxes are kept only on request; an item's data
//! resolves once, within a byte and range-count bound.

use isobmff::item::ItemId;
use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep, StillImage};
use isobmff::{Limits, Reader, ReaderConfig, Step, TrackInfo};

/// Live-byte ceiling for this binary's threads: a run past it aborts rather
/// than exhausting the host while a bound is missing.
const CAP: usize = 1 << 30;

#[global_allocator]
static ALLOC: test_alloc::ThreadCapped<CAP> = test_alloc::ThreadCapped::new();

fn boxed(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(body.len() + 8)
        .expect("box fits")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(body);
    out
}

/// A `moof` for `track_id` whose one `trun` declares `samples` with no
/// per-sample field: a few dozen bytes on the wire.
fn zero_width_moof(sequence: u32, track_id: u32, samples: u32) -> Vec<u8> {
    let mut mfhd = vec![0, 0, 0, 0];
    mfhd.extend_from_slice(&sequence.to_be_bytes());
    let mut tfhd = vec![0, 0x02, 0, 0];
    tfhd.extend_from_slice(&track_id.to_be_bytes());
    let mut trun = vec![0, 0, 0, 0];
    trun.extend_from_slice(&samples.to_be_bytes());
    let traf = [boxed(b"tfhd", &tfhd), boxed(b"trun", &trun)].concat();
    boxed(
        b"moof",
        &[boxed(b"mfhd", &mfhd), boxed(b"traf", &traf)].concat(),
    )
}

/// The `ftyp`+`moov` head of a real fragmented file and its first track id.
fn fragmented_head() -> (Vec<u8>, u32) {
    let file = test_fixtures::read("mp4/h264-aac-frag.mp4");
    let mut end = 0usize;
    for item in isobmff::BoxIter::clamped(&file).filter_map(Result::ok) {
        if item.header.box_type.is(b"moof") {
            break;
        }
        end = item.start + item.bytes.len();
    }
    let head = file[..end].to_vec();
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(end as u64)),
    );
    let tracks: Vec<TrackInfo> = loop {
        match reader.step().expect("head step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let stop = usize::try_from(range.end().expect("range end"))
                    .expect("end")
                    .min(end);
                reader
                    .supply(range.offset(), head.get(start..stop).unwrap_or(&[]))
                    .expect("head supply");
            }
            Step::Tracks(tracks) => break tracks.to_vec(),
            Step::Done => panic!("no track table"),
            _ => {}
        }
    };
    (head, tracks[0].track_id.value())
}

/// Drive `bytes` to the end or the first error, returning that error.
fn drive(bytes: &[u8], config: ReaderConfig) -> Option<isobmff::Error> {
    let mut reader = Reader::new(config);
    loop {
        match reader.step() {
            Ok(Step::Need(range)) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end().expect("range end")).unwrap_or(usize::MAX);
                if let Err(err) =
                    reader.supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                {
                    return Some(err);
                }
            }
            Ok(Step::Done) => return None,
            Ok(_) => {}
            Err(err) => return Some(err),
        }
    }
}

/// Samples each hostile `moof` declares.
const SAMPLES_PER_MOOF: u32 = 1 << 16;
/// Hostile `moof`s, none followed by an `mdat`.
const MOOFS: u32 = 48;
/// The caller's bound: two `moof`s' worth of samples.
const SAMPLE_LIMIT: u64 = 2 * SAMPLES_PER_MOOF as u64;
/// Peak live bytes the read may reach beyond the input: two `moof`s decoded.
const PEAK_BOUND: usize = 16 << 20;

#[test]
fn queued_moofs_are_charged_by_their_decoded_samples() {
    let (head, track_id) = fragmented_head();
    let mut bytes = head;
    for sequence in 1..=MOOFS {
        bytes.extend_from_slice(&zero_width_moof(sequence, track_id, SAMPLES_PER_MOOF));
    }
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_limits(Limits {
            max_fragment_samples: SAMPLE_LIMIT,
            ..test_harness::isobmff_limits()
        });
    test_alloc::ThreadCapped::<CAP>::reset_peak();
    let before = test_alloc::ThreadCapped::<CAP>::live();
    let error = drive(&bytes, config);
    let peak = test_alloc::ThreadCapped::<CAP>::peak().saturating_sub(before);
    assert!(
        matches!(
            error,
            Some(isobmff::Error::LimitExceeded(
                broadcast_core::error::LimitExceeded {
                    what: "fragment samples",
                    limit: SAMPLE_LIMIT,
                    ..
                }
            ))
        ),
        "queued moofs past the caller's sample bound are a typed limit error, got {error:?} (peak {peak} bytes)"
    );
    assert!(
        peak < PEAK_BOUND,
        "peak {peak} bytes held for {MOOFS} queued moofs of {SAMPLES_PER_MOOF} samples"
    );
}

/// `free` boxes appended after the media.
const FREE_BOXES: usize = 64;
/// Payload bytes of each appended `free` box.
const FREE_PAYLOAD: usize = 1 << 20;
/// The caller's carry budget in the opted-in run: four boxes' worth.
const CARRY_BUDGET: u64 = 4 << 20;
/// Peak live bytes either run may reach beyond the input.
const CARRY_PEAK_BOUND: usize = 8 << 20;

/// A real progressive file followed by [`FREE_BOXES`] `free` boxes.
fn progressive_with_free_tail() -> Vec<u8> {
    let mut bytes = test_fixtures::read("mp4/progressive/av-prog.mp4");
    let payload = vec![0u8; FREE_PAYLOAD];
    for _ in 0..FREE_BOXES {
        bytes.extend_from_slice(&boxed(b"free", &payload));
    }
    bytes
}

/// Drive `bytes` to the end, returning the damage labels it reported and the
/// peak live bytes beyond those held before it started.
fn drive_counting(bytes: &[u8], config: ReaderConfig) -> (Vec<String>, usize) {
    test_alloc::ThreadCapped::<CAP>::reset_peak();
    let before = test_alloc::ThreadCapped::<CAP>::live();
    let mut reader = Reader::new(config);
    let mut damages = Vec::new();
    loop {
        match reader.step().expect("reader step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end().expect("range end")).unwrap_or(usize::MAX);
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Damage(damage) => damages.push(damage.what().to_string()),
            Step::Done => break,
            _ => {}
        }
    }
    let peak = test_alloc::ThreadCapped::<CAP>::peak().saturating_sub(before);
    (damages, peak)
}

#[test]
fn a_plain_read_keeps_no_top_level_box() {
    let bytes = progressive_with_free_tail();
    let config =
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(bytes.len() as u64));
    let (damages, peak) = drive_counting(&bytes, config);
    assert!(damages.is_empty(), "nothing is skipped: {damages:?}");
    assert!(
        peak < CARRY_PEAK_BOUND,
        "peak {peak} bytes for {FREE_BOXES} free boxes of {FREE_PAYLOAD} bytes"
    );
}

#[test]
fn carried_boxes_stop_at_the_callers_budget() {
    let bytes = progressive_with_free_tail();
    let config = ReaderConfig::new(isobmff::Limits {
        max_carried_box_bytes: CARRY_BUDGET,
        ..test_harness::isobmff_limits()
    })
    .with_total_len(Some(bytes.len() as u64));
    let (damages, peak) = drive_counting(&bytes, config);
    let over = damages
        .iter()
        .filter(|what| *what == "carry-budget-exceeded")
        .count();
    assert!(
        over >= FREE_BOXES - 4,
        "each box past the budget is reported, got {damages:?}"
    );
    assert!(
        peak < CARRY_PEAK_BOUND,
        "peak {peak} bytes under a {CARRY_BUDGET}-byte carry budget"
    );
}

#[test]
fn carried_boxes_past_the_budget_are_an_error_when_strict() {
    let bytes = progressive_with_free_tail();
    let config = ReaderConfig::new(isobmff::Limits {
        max_carried_box_bytes: CARRY_BUDGET,
        ..test_harness::isobmff_limits()
    })
    .with_total_len(Some(bytes.len() as u64))
    .with_mode(isobmff::Mode::Strict);
    let error = drive(&bytes, config);
    assert!(
        matches!(
            error,
            Some(isobmff::Error::LimitExceeded(
                broadcast_core::error::LimitExceeded {
                    what: "carried top-level bytes",
                    limit: CARRY_BUDGET,
                    ..
                }
            ))
        ),
        "got {error:?}"
    );
}

fn full_box(fourcc: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    let mut payload = vec![version, 0, 0, 0];
    payload.extend_from_slice(body);
    boxed(fourcc, &payload)
}

/// One `iloc` (version 1, 32-bit offsets and lengths, no base offset, no
/// extent index) entry: `(item, construction method, extents)`.
type IlocEntry = (u16, u8, Vec<(u32, u32)>);

/// A still-image file: `ftyp`, then a `meta` with `hdlr`, `iinf`, `iloc` and
/// an `iref` of `iloc` references `(from, to)`, then an `mdat` of
/// `mdat_payload` bytes. The `iloc` entries are built by `entries`, given the
/// `mdat` payload's offset.
fn still_image(
    items: u16,
    entries: impl Fn(u32) -> Vec<IlocEntry>,
    references: &[(u16, u16)],
    mdat_payload: usize,
) -> Vec<u8> {
    let ftyp = boxed(b"ftyp", b"mif1\0\0\0\0mif1");
    let mut hdlr = vec![0u8; 4];
    hdlr.extend_from_slice(b"pict");
    hdlr.extend_from_slice(&[0u8; 13]);
    let hdlr = full_box(b"hdlr", 0, &hdlr);
    let mut iinf = items.to_be_bytes().to_vec();
    for id in 1..=items {
        let mut infe = id.to_be_bytes().to_vec();
        infe.extend_from_slice(&[0, 0]);
        infe.extend_from_slice(b"mime");
        infe.push(0);
        infe.extend_from_slice(b"text/plain\0");
        iinf.extend_from_slice(&full_box(b"infe", 2, &infe));
    }
    let iinf = full_box(b"iinf", 0, &iinf);
    let mut iref = Vec::new();
    for (from, to) in references {
        let mut entry = from.to_be_bytes().to_vec();
        entry.extend_from_slice(&1u16.to_be_bytes());
        entry.extend_from_slice(&to.to_be_bytes());
        iref.extend_from_slice(&boxed(b"iloc", &entry));
    }
    let iref = full_box(b"iref", 0, &iref);
    let build = |payload_offset: u32| {
        let list = entries(payload_offset);
        let mut iloc = vec![0x44, 0x00];
        iloc.extend_from_slice(&u16::try_from(list.len()).expect("count").to_be_bytes());
        for (id, method, extents) in list {
            iloc.extend_from_slice(&id.to_be_bytes());
            iloc.extend_from_slice(&u16::from(method).to_be_bytes());
            iloc.extend_from_slice(&0u16.to_be_bytes());
            iloc.extend_from_slice(&u16::try_from(extents.len()).expect("extents").to_be_bytes());
            for (offset, length) in extents {
                iloc.extend_from_slice(&offset.to_be_bytes());
                iloc.extend_from_slice(&length.to_be_bytes());
            }
        }
        let iloc = full_box(b"iloc", 1, &iloc);
        let meta = full_box(
            b"meta",
            0,
            &[hdlr.clone(), iinf.clone(), iloc, iref.clone()].concat(),
        );
        [ftyp.clone(), meta].concat()
    };
    let head_len = build(0).len();
    let payload_offset = u32::try_from(head_len + 8).expect("offset");
    let mut file = build(payload_offset);
    file.extend_from_slice(&boxed(b"mdat", &vec![0u8; mdat_payload]));
    file
}

fn load_image(bytes: &[u8], limits: Limits) -> (StillImage, Vec<String>) {
    let config = ItemReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_limits(limits);
    let mut reader = ItemReader::new(config);
    let mut damages = Vec::new();
    loop {
        match reader.step().expect("item step") {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end"))
                    .expect("end")
                    .min(bytes.len());
                reader
                    .supply(range.offset(), &bytes[start..end])
                    .expect("item supply");
            }
            ItemStep::Loaded(image) => return (image.clone(), damages),
            ItemStep::Damage(damage) => damages.push(damage.what().to_string()),
            ItemStep::Done => panic!("done without a model"),
            _ => {}
        }
    }
}

/// Extents of the one overlapping item, each the whole `mdat` payload.
const OVERLAPPING_EXTENTS: u32 = 65_535;
/// `mdat` payload bytes of the overlapping-extent file.
const OVERLAP_PAYLOAD: usize = 4096;
/// Items in the doubling chain.
const CHAIN: u16 = 20;
/// Payload bytes of the chain's last, file-located item.
const CHAIN_PAYLOAD: u32 = 64;
/// The caller's range-count bound in the chain run.
const ITEM_RANGES: u64 = 1 << 10;
/// Peak live bytes the chain read may reach beyond the input.
const ITEM_PEAK_BOUND: usize = 4 << 20;
/// Peak live bytes per input byte the overlapping-extent read may reach: the
/// parsed `iloc` and its copies grow with the wire, the resolved data must
/// not.
const PEAK_PER_INPUT_BYTE: usize = 16;

#[test]
fn overlapping_extents_stop_at_the_item_byte_bound() {
    let payload = u32::try_from(OVERLAP_PAYLOAD).expect("payload");
    let bytes = still_image(
        1,
        |offset| {
            vec![(
                1,
                0,
                (0..OVERLAPPING_EXTENTS)
                    .map(|_| (offset, payload))
                    .collect(),
            )]
        },
        &[],
        OVERLAP_PAYLOAD,
    );
    let limit = bytes.len() as u64;
    test_alloc::ThreadCapped::<CAP>::reset_peak();
    let before = test_alloc::ThreadCapped::<CAP>::live();
    let (image, damages) = load_image(
        &bytes,
        Limits {
            max_metadata_item_bytes: limit,
            ..test_harness::isobmff_limits()
        },
    );
    let peak = test_alloc::ThreadCapped::<CAP>::peak().saturating_sub(before);
    let item = image.item(ItemId::new(1)).expect("item 1");
    assert!(
        item.data_len() <= limit,
        "item data resolves to {} bytes past the {limit}-byte bound",
        item.data_len()
    );
    assert!(
        damages.iter().any(|what| what == "item-data-dropped"),
        "the refused item is reported, got {damages:?}"
    );
    let data =
        test_harness::still_image::data_bytes(&image, ItemId::new(1), &bytes).expect("data bytes");
    assert!(data.is_empty());
    assert!(
        peak < bytes.len() * PEAK_PER_INPUT_BYTE,
        "peak {peak} bytes for a {}-byte input",
        bytes.len()
    );
}

#[test]
fn an_item_construction_chain_resolves_once_within_the_range_bound() {
    let bytes = still_image(
        CHAIN,
        |offset| {
            let mut list: Vec<IlocEntry> =
                (1..CHAIN).map(|id| (id, 2, vec![(0, 0), (0, 0)])).collect();
            list.push((CHAIN, 0, vec![(offset, CHAIN_PAYLOAD)]));
            list
        },
        &(1..CHAIN).map(|id| (id, id + 1)).collect::<Vec<_>>(),
        usize::try_from(CHAIN_PAYLOAD).expect("payload"),
    );
    test_alloc::ThreadCapped::<CAP>::reset_peak();
    let before = test_alloc::ThreadCapped::<CAP>::live();
    let (image, damages) = load_image(
        &bytes,
        Limits {
            max_item_ranges: ITEM_RANGES,
            ..test_harness::isobmff_limits()
        },
    );
    let peak = test_alloc::ThreadCapped::<CAP>::peak().saturating_sub(before);
    let head = image.item(ItemId::new(1)).expect("head item");
    assert!(
        head.data_ranges().len() as u64 <= ITEM_RANGES,
        "the head item resolves to {} ranges past the {ITEM_RANGES}-range bound",
        head.data_ranges().len()
    );
    assert!(
        damages.iter().any(|what| what == "item-data-dropped"),
        "the refused items are reported, got {damages:?}"
    );
    let last = image
        .item(ItemId::new(u32::from(CHAIN)))
        .expect("last item");
    assert_eq!(
        last.data_len(),
        u64::from(CHAIN_PAYLOAD),
        "the rest stays readable"
    );
    assert!(peak < ITEM_PEAK_BOUND, "peak {peak} bytes");
}

/// Empty `mdat` headers following one `moof` whose run no `mdat` covers.
#[cfg(feature = "scan-counters")]
const EMPTY_MDATS: usize = 100_000;
/// The caller's bound on `mdat` ranges kept for one fragment.
#[cfg(feature = "scan-counters")]
const MDAT_RANGE_CAP: u32 = 16;

#[cfg(feature = "scan-counters")]
fn empty_mdats_after_an_uncovered_moof() -> Vec<u8> {
    let (head, track_id) = fragmented_head();
    let mut bytes = head;
    bytes.extend_from_slice(&zero_width_moof(1, track_id, 1));
    for _ in 0..EMPTY_MDATS {
        bytes.extend_from_slice(&boxed(b"mdat", &[]));
    }
    bytes
}

#[cfg(feature = "scan-counters")]
#[test]
fn an_uncovered_moof_is_resolved_once_per_new_mdat_up_to_the_callers_cap() {
    let bytes = empty_mdats_after_an_uncovered_moof();
    let limits = Limits {
        max_mdat_ranges_per_fragment: MDAT_RANGE_CAP,
        ..test_harness::isobmff_limits()
    };
    let mut reader =
        Reader::new(ReaderConfig::new(limits).with_total_len(Some(bytes.len() as u64)));
    loop {
        match reader.step().expect("a hostile tail is not an error") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Done => break,
            _ => {}
        }
    }
    let resolutions = reader.fragment_resolutions();
    assert!(
        resolutions <= 2 * MDAT_RANGE_CAP as usize + 2,
        "{resolutions} resolutions for {EMPTY_MDATS} empty mdats"
    );
}

/// `imda` boxes following the first `moof` of a long fragmented stream.
const IMDA_FRAGMENTS: u32 = 1_000;

#[test]
fn identified_media_does_not_grow_with_a_fragmented_stream() {
    let (head, track_id) = fragmented_head();
    let mut bytes = head;
    bytes.extend_from_slice(&boxed(b"imda", &7u32.to_be_bytes()));
    for sequence in 1..=IMDA_FRAGMENTS {
        bytes.extend_from_slice(&zero_width_moof(sequence, track_id, 1));
        bytes.extend_from_slice(&boxed(b"imda", &sequence.to_be_bytes()));
    }
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(bytes.len() as u64)),
    );
    let mut peak = 0usize;
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Done => break,
            _ => {}
        }
        peak = peak.max(reader.identified_media().len());
    }
    assert!(peak <= 1, "identified_media held {peak} entries");
    assert!(reader.identified_media().is_empty());
}

/// Hostile 8-byte top-level boxes after a still image.
const HOSTILE_TOP_LEVEL_BOXES: usize = 10_000;
/// The caller's top-level box count.
const TOP_LEVEL_CAP: u64 = 100;

#[test]
fn top_level_boxes_stop_at_the_callers_count() {
    let mut bytes = still_image(1, |_| vec![(1, 0, vec![(0, 0)])], &[], 0);
    for _ in 0..HOSTILE_TOP_LEVEL_BOXES {
        bytes.extend_from_slice(&boxed(b"free", &[]));
    }
    let limits = Limits {
        max_top_level_boxes: TOP_LEVEL_CAP,
        ..test_harness::isobmff_limits()
    };
    let config = ItemReaderConfig::new(limits).with_total_len(Some(bytes.len() as u64));
    let mut reader = ItemReader::new(config);
    let error = loop {
        match reader.step() {
            Ok(ItemStep::Need(range)) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end"))
                    .expect("end")
                    .min(bytes.len());
                if let Err(err) = reader.supply(range.offset(), &bytes[start..end]) {
                    break err;
                }
            }
            Ok(ItemStep::Done | ItemStep::Loaded(_)) => panic!("the hostile file was accepted"),
            Ok(_) => {}
            Err(err) => break err,
        }
    };
    assert!(
        matches!(
            error,
            isobmff::Error::LimitExceeded(broadcast_core::error::LimitExceeded {
                what: "top-level boxes",
                limit: TOP_LEVEL_CAP,
                ..
            })
        ),
        "{error:?}"
    );
}
