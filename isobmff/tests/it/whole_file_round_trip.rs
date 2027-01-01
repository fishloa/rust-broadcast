//! Whole-file round trip: read every box and every track, write the file back
//! through [`Writer`], and compare the bytes.
//!
//! A file this crate's own writer can reproduce must come back byte for byte.
//! A file it cannot is listed in [`EXCEPTIONS`] with the exact reason, the
//! test proves the reason holds for that file, proves the file really is not
//! byte-identical, and then compares it structurally: every track, every
//! sample's descriptor and bytes, and the boxes the writer does emit.

use std::collections::BTreeMap;

use broadcast_core::Parse;

use broadcast_core::ParseWith;
use broadcast_core::ids::TrackId;
use isobmff::frag_layout::{FragmentIndex, FragmentLayout};
use isobmff::init_segment::MovieBox;
use isobmff::plan::OwnedPlan;
use isobmff::sample_table::SampleRef;
use isobmff::writer::{
    FileType, Interleave, Layout, MovieHeader, SampleEntry, SampleMeta, Sink, TrackSetup, Write,
    Writer,
};
use isobmff::{Reader, ReaderConfig, SampleOrder, Step, TrackInfo};

/// At least this many files must round-trip byte-identically.
const MIN_BYTE_IDENTICAL: usize = 34;

/// The fixture files that must come back byte for byte: every progressive
/// fixture this workspace's muxer wrote, every one ffmpeg wrote, the tag files,
/// the camera captures and the QuickTime `.mov` set (its atoms round-trip
/// because the plan carries the sample entries and `trak` shell verbatim).
const BYTE_IDENTICAL: &[&str] = &[
    "mp4/progressive/av-prog.mp4",
    "mp4/progressive/av-faststart.mp4",
    "mp4/h264-aac-prog.mp4",
    "mp4/aac-sgpd.mp4",
    "mp4/hevc-main.mp4",
    "mp4/opus.mp4",
    "mp4/flac.mp4",
    "mp4/vp9.mp4",
    "mp4/av1.mp4",
    "mp4/colr-hdr.mp4",
    "mp4/clap-vs-crop.mp4",
    "mp4/tref-avcp.mp4",
    "mp4/stpp.mp4",
    "mp4/h264-high.mp4",
    "mp4/tags/afconvert-aac.m4a",
    "mp4/tags/lavf-tagged.m4a",
    "mp4/tags/mp4box-chapters-nero.m4a",
    "mp4/camera/gopro-karma.mp4",
    "mp4/camera/gopro-hero6-ble.mp4",
    "mp4/camera/gopro-max-heromode.mp4",
    "mp4/quicktime/lavf-aac-tmcd.mov",
    "mp4/quicktime/lavf-pcm24.mov",
    "mp4/quicktime/iphone-x-live-photo.mov",
    // The fragmented set: each `moof` is rewritten in the layout the reader
    // recorded for it, and the trailing `mfra` is regenerated from the
    // positions the writer placed its own fragments at.
    "mp4/frag/av1.frag.mp4",
    "mp4/frag/flac.frag.mp4",
    "mp4/frag/h264-high.frag.mp4",
    "mp4/frag/hevc-main.frag.mp4",
    "mp4/frag/mp3.frag.mp4",
    "mp4/frag/mpeg2video.frag.mp4",
    "mp4/frag/opus.frag.mp4",
    "mp4/frag/vp9.frag.mp4",
    "mp4/frag/vvc.frag.mp4",
    "mp4/cmaf/av-frag.mp4",
    "mp4/cmaf-tools/bento4-frag-file/avc-aac.mp4",
    "mp4/cmaf-tools/bento4-frag-file/hevc-ac3.mp4",
    "mp4/cenc-interop/b4-cbc1-aac.mp4",
];

/// One file that cannot be byte-identical, the exact reason, and a check that
/// the reason really holds for that file.
struct Exception {
    name: &'static str,
    reason: &'static str,
    verify: fn(&[u8]) -> bool,
}

/// `tfhd` flags that state something about the run instead of each sample:
/// `base_data_offset` (0x01), the three sample defaults (0x08/0x10/0x20).
const TFHD_RUN_LAYOUT_BITS: u32 = 0x01 | 0x08 | 0x10 | 0x20;
const FULL_BOX_FLAGS_MASK: u32 = 0x00ff_ffff;

#[derive(Debug, Clone, Copy)]
struct Span {
    start: usize,
    header: usize,
    size: usize,
    fourcc: [u8; 4],
}

fn children(bytes: &[u8], start: usize, end: usize) -> Vec<Span> {
    let mut out = Vec::new();
    let mut offset = start;
    while offset + 8 <= end {
        let mut size = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let mut header = 8usize;
        if size == 1 {
            let mut large = [0u8; 8];
            large.copy_from_slice(&bytes[offset + 8..offset + 16]);
            size = usize::try_from(u64::from_be_bytes(large)).unwrap_or(usize::MAX);
            header = 16;
        } else if size == 0 {
            size = end - offset;
        }
        let fourcc = [
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ];
        out.push(Span {
            start: offset,
            header,
            size,
            fourcc,
        });
        if size < header {
            break;
        }
        offset += size;
    }
    out
}

fn top_boxes(bytes: &[u8]) -> Vec<Span> {
    children(bytes, 0, bytes.len())
}

fn find_child(bytes: &[u8], parent: &Span, fourcc: &[u8; 4]) -> Option<Span> {
    children(
        bytes,
        parent.start + parent.header,
        parent.start + parent.size,
    )
    .into_iter()
    .find(|span| &span.fourcc == fourcc)
}

fn has_top_level(bytes: &[u8], fourcc: &[u8; 4]) -> bool {
    top_boxes(bytes).iter().any(|span| &span.fourcc == fourcc)
}

/// The `flags` of the first fragment's first `tfhd`.
fn first_tfhd_flags(bytes: &[u8]) -> Option<u32> {
    let moof = top_boxes(bytes)
        .into_iter()
        .find(|span| &span.fourcc == b"moof")?;
    let traf = find_child(bytes, &moof, b"traf")?;
    let tfhd = find_child(bytes, &traf, b"tfhd")?;
    let at = tfhd.start + tfhd.header;
    let raw = bytes.get(at..at + 4)?;
    let array: [u8; 4] = raw.try_into().ok()?;
    Some(u32::from_be_bytes(array) & FULL_BOX_FLAGS_MASK)
}

/// The first fragment really does state a run layout in its `tfhd`, which is
/// what the recorded layout has to reproduce.
fn has_tfhd_run_layout(bytes: &[u8]) -> bool {
    first_tfhd_flags(bytes).is_some_and(|flags| flags & TFHD_RUN_LAYOUT_BITS != 0)
}

/// The one fragmented file the writer cannot reproduce: its `sidx` indexes
/// fragments the excerpt does not carry, and its init segment's empty `stsz`
/// declares a per-sample size the `moov` rebuild does not.
const EXCEPTIONS: &[Exception] = &[
    Exception {
        name: "mp4/frag/mpegh-stereo.frag.mp4",
        reason: "its `sidx` states 183 references while the excerpt carries 6 \
                 fragments, and the rewrite places no `sidx` before the fragments, \
                 so the references to absent segments are not reproduced",
        verify: sidx_indexes_absent_segments,
    },
    Exception {
        name: "mp4/cmaf-tools/ffmpeg-cmaf-file/avc-aac.mp4",
        reason: "FFmpeg's `mfra` numbers the second track's `traf` 1 in a fragment \
                 that carries two, where ISO/IEC 14496-12:2026 8.8.10 numbers the \
                 first `traf` of each `moof` 1 and the rewrite states 2",
        verify: mfra_numbers_second_traf_one,
    },
    Exception {
        name: "mp4/cmaf-tools/ffmpeg-cmaf-file/hevc-ac3.mp4",
        reason: "FFmpeg's `mfra` numbers the second track's `traf` 1 in a fragment \
                 that carries two, where ISO/IEC 14496-12:2026 8.8.10 numbers the \
                 first `traf` of each `moof` 1 and the rewrite states 2",
        verify: mfra_numbers_second_traf_one,
    },
];

/// A `tfra` entry for the second `traf` of a two-`traf` `moof` states
/// `traf_number` 1.
fn mfra_numbers_second_traf_one(bytes: &[u8]) -> bool {
    let boxes = top_boxes(bytes);
    let Some(mfra) = boxes.iter().find(|span| &span.fourcc == b"mfra") else {
        return false;
    };
    let two_traf_moofs: Vec<(usize, u32)> = boxes
        .iter()
        .filter(|span| &span.fourcc == b"moof")
        .filter_map(|moof| {
            let trafs: Vec<Span> =
                children(bytes, moof.start + moof.header, moof.start + moof.size)
                    .into_iter()
                    .filter(|span| &span.fourcc == b"traf")
                    .collect();
            let second = trafs.get(1)?;
            let tfhd = find_child(bytes, second, b"tfhd")?;
            let at = tfhd.start + tfhd.header + 4;
            let id = u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?);
            Some((moof.start, id))
        })
        .collect();
    for tfra in children(bytes, mfra.start + mfra.header, mfra.start + mfra.size)
        .into_iter()
        .filter(|span| &span.fourcc == b"tfra")
    {
        let body = tfra.start + tfra.header;
        let word = |at: usize| -> Option<u32> {
            Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
        };
        let (Some(version_flags), Some(track_id), Some(sizes), Some(count)) =
            (word(body), word(body + 4), word(body + 8), word(body + 12))
        else {
            return false;
        };
        let version = version_flags >> 24;
        let field = if version == 1 { 8 } else { 4 };
        let traf_len = ((sizes >> 4) & 3) as usize + 1;
        let trun_len = ((sizes >> 2) & 3) as usize + 1;
        let sample_len = (sizes & 3) as usize + 1;
        let entry = 2 * field + traf_len + trun_len + sample_len;
        for index in 0..count as usize {
            let at = body + 16 + index * entry;
            let offset_bytes = bytes.get(at + field..at + 2 * field);
            let (Some(offset_bytes), Some(traf_number)) =
                (offset_bytes, bytes.get(at + 2 * field + traf_len - 1))
            else {
                return false;
            };
            let moof_offset = offset_bytes
                .iter()
                .fold(0usize, |acc, byte| (acc << 8) | usize::from(*byte));
            if *traf_number == 1
                && two_traf_moofs
                    .iter()
                    .any(|(start, id)| *start == moof_offset && *id == track_id)
            {
                return true;
            }
        }
    }
    false
}

/// The first `stsz` in `moov` that declares a per-sample size while carrying
/// no entry at all.
fn empty_stsz_states_a_size(bytes: &[u8]) -> bool {
    let Some(moov) = top_boxes(bytes)
        .into_iter()
        .find(|span| &span.fourcc == b"moov")
    else {
        return false;
    };
    let head = core::mem::size_of::<u32>();
    for trak in children(bytes, moov.start + moov.header, moov.start + moov.size)
        .into_iter()
        .filter(|span| &span.fourcc == b"trak")
    {
        let Some(stbl) = find_child(bytes, &trak, b"mdia")
            .and_then(|mdia| find_child(bytes, &mdia, b"minf"))
            .and_then(|minf| find_child(bytes, &minf, b"stbl"))
        else {
            continue;
        };
        let Some(stsz) = find_child(bytes, &stbl, b"stsz") else {
            continue;
        };
        let at = stsz.start + stsz.header;
        let Some(fields) = bytes.get(at..at + 3 * head) else {
            continue;
        };
        let sample_size = u32::from_be_bytes([fields[4], fields[5], fields[6], fields[7]]);
        let count = u32::from_be_bytes([fields[8], fields[9], fields[10], fields[11]]);
        if sample_size != 0 && count == 0 && stsz.size == stsz.header + 3 * head {
            return true;
        }
    }
    false
}

/// The source `sidx` names more fragments than the excerpt carries.
fn sidx_indexes_absent_segments(bytes: &[u8]) -> bool {
    let boxes = top_boxes(bytes);
    let Some(sidx) = boxes.iter().find(|span| &span.fourcc == b"sidx") else {
        return false;
    };
    let Ok(index) =
        isobmff::timing::SegmentIndexBox::parse(&bytes[sidx.start..sidx.start + sidx.size])
    else {
        return false;
    };
    let fragments = boxes.iter().filter(|span| &span.fourcc == b"moof").count();
    index.references.len() > fragments
}

/// A fixture's bytes, or `None` (with a loud skip) when a private one is not
/// checked out.
fn load(name: &str) -> Option<Vec<u8>> {
    if let Some(path) = test_fixtures::private(name) {
        return Some(std::fs::read(&path).expect("private fixture"));
    }
    if name.starts_with("mp4/tags/")
        || name.starts_with("mp4/camera/")
        || name.starts_with("mp4/quicktime/")
    {
        eprintln!("SKIP whole_file_round_trip: private fixture {name} is not checked out");
        return None;
    }
    Some(test_fixtures::read(name))
}

/// The `ftyp` brand set of a source file, or this crate's default when it has
/// none.
fn file_type(bytes: &[u8]) -> FileType {
    let Some(ftyp) = top_boxes(bytes)
        .into_iter()
        .find(|span| &span.fourcc == b"ftyp")
    else {
        return FileType::fragmented();
    };
    let box_bytes = &bytes[ftyp.start..ftyp.start + ftyp.size];
    let ftyp = isobmff::segments::FileTypeBox::parse_box(box_bytes).expect("ftyp");
    FileType {
        major_brand: ftyp.major_brand,
        minor_version: ftyp.minor_version,
        compatible_brands: ftyp.compatible_brands.clone(),
        emit_ftyp: true,
    }
}

/// One fragment's `mfhd.sequence_number`, the layout the reader recorded for
/// it, and its samples in decode order.
struct FragmentSamples {
    sequence_number: u32,
    layout: FragmentLayout,
    samples: Vec<SampleRef>,
}

/// Everything one reader run surfaced.
struct Run {
    tracks: Vec<TrackInfo>,
    samples: Vec<SampleRef>,
    fragments: Vec<FragmentSamples>,
    index: FragmentIndex,
    plan: OwnedPlan,
}

/// Drive the reader once, in file order, collecting every track and sample.
fn drive(bytes: &[u8]) -> Run {
    let length = u64::try_from(bytes.len()).expect("length");
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits().with_max_carried_box_bytes(length))
            .with_total_len(Some(length))
            .with_order(SampleOrder::File),
    );
    let mut tracks = Vec::new();
    let mut samples = Vec::new();
    let mut fragments: Vec<FragmentSamples> = Vec::new();
    loop {
        match reader.step().expect("reader step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end"))
                    .expect("end")
                    .min(bytes.len());
                reader
                    .supply(range.offset(), &bytes[start..end])
                    .expect("supply");
            }
            Step::Tracks(step_tracks) => tracks = step_tracks.to_vec(),
            Step::Fragment(info) => fragments.push(FragmentSamples {
                sequence_number: info.sequence_number,
                layout: (*info.layout).clone(),
                samples: Vec::new(),
            }),
            Step::Sample(sample) => {
                if let Some(fragment) = fragments.last_mut() {
                    fragment.samples.push(sample.clone());
                }
                samples.push(sample);
            }
            Step::Done => break,
            _ => {}
        }
    }
    let index = reader.fragment_index().clone();
    let plan = reader
        .plan()
        .expect("a progressive or fragmented movie has a plan")
        .to_owned_plan(&test_harness::isobmff_limits())
        .expect("owned plan");
    for fragment in &mut fragments {
        fragment.samples.retain(|sample| {
            plan.track(sample.track)
                .is_none_or(|track| sample.index >= track.tables.sample_count)
        });
    }
    Run {
        tracks,
        samples,
        fragments,
        index,
        plan,
    }
}

fn sample_bytes<'a>(bytes: &'a [u8], sample: &SampleRef) -> &'a [u8] {
    let start = usize::try_from(sample.offset).expect("offset");
    let end = start + usize::try_from(sample.size).expect("size");
    &bytes[start..end]
}

fn place(out: &mut [u8], write: &Write<'_>) {
    let start = usize::try_from(write.offset).expect("offset");
    let end = start + write.bytes.len();
    out[start..end].copy_from_slice(&write.bytes);
}

/// Rewrite a whole file from the reader's plan and its samples.
fn rebuild(bytes: &[u8], run: &Run) -> Vec<u8> {
    if run.fragments.is_empty() {
        rebuild_progressive(bytes, run)
    } else if is_hybrid(run) {
        rebuild_hybrid(bytes, run)
    } else {
        rebuild_fragmented(bytes, run)
    }
}

/// Whether the movie's `moov` carries sample tables with samples as well as
/// movie fragments.
fn is_hybrid(run: &Run) -> bool {
    !run.fragments.is_empty()
        && run
            .plan
            .tracks()
            .iter()
            .any(|track| track.tables.sample_count > 0)
}

/// The samples the `moov` tables describe: a fragment's samples continue after
/// them.
fn table_samples(run: &Run) -> impl Iterator<Item = &SampleRef> {
    run.samples.iter().filter(|sample| {
        run.plan
            .track(sample.track)
            .is_some_and(|track| sample.index < track.tables.sample_count)
    })
}

fn rebuild_progressive(bytes: &[u8], run: &Run) -> Vec<u8> {
    rebuild_progressive_with_plan(bytes, run, run.plan.clone())
}

fn rebuild_progressive_with_sink(bytes: &[u8], run: &Run, sink: Sink) -> Vec<u8> {
    progressive_part(bytes, run, run.plan.clone(), sink).1
}

/// Rewrite a progressive file from a caller-supplied plan (the typed-entry
/// variant replaces each track's raw `stsd` bytes with its typed serialisation).
fn rebuild_progressive_with_plan(bytes: &[u8], run: &Run, plan: OwnedPlan) -> Vec<u8> {
    progressive_part(bytes, run, plan, Sink::Seekable).1
}

/// The progressive writer over `plan` and the bytes it placed: the whole file
/// for a progressive movie, the part before the fragments for a hybrid one.
fn progressive_part(
    bytes: &[u8],
    run: &Run,
    plan: OwnedPlan,
    sink: Sink,
) -> (isobmff::writer::ProgressiveWriter, Vec<u8>) {
    let shell = plan.shell().expect("a plan read from a file");
    let boxes = top_boxes(bytes);
    let position = |fourcc: &[u8; 4]| boxes.iter().position(|span| &span.fourcc == fourcc);
    let faststart = match (position(b"moov"), position(b"mdat")) {
        (Some(moov), Some(mdat)) => moov < mdat,
        (Some(_), None) => true,
        _ => false,
    };
    let layout = Layout::new(faststart, Interleave::AsPlanned, sink);
    let layout = if is_hybrid(run) {
        layout.with_fragments_following()
    } else {
        layout
    };
    let lead = shell.media_lead.map(|range| {
        let start = usize::try_from(range.offset()).expect("offset");
        &bytes[start..start + usize::try_from(range.len()).expect("length")]
    });
    let layout = layout.with_media_lead(lead.map_or(0, |bytes| bytes.len() as u64));
    let leading = shell.leading_mdats.map(|range| {
        let start = usize::try_from(range.offset()).expect("offset");
        &bytes[start..start + usize::try_from(range.len()).expect("length")]
    });
    let layout = layout.with_leading_mdats(leading.map_or(0, |bytes| bytes.len() as u64));
    let header = MovieHeader::with_times(
        shell.mvhd.timescale.expect("a non-zero timescale"),
        shell.mvhd.creation_time,
        shell.mvhd.modification_time,
    );
    let mut writer = Writer::progressive(
        plan,
        layout,
        file_type(bytes),
        header,
        test_harness::isobmff_limits(),
    )
    .expect("progressive writer");
    let mut out = vec![0u8; usize::try_from(writer.file_len()).expect("file length")];
    for write in writer.header() {
        place(&mut out, &write);
    }
    if let Some(lead) = lead {
        place(&mut out, &writer.media_lead(lead).expect("media lead"));
    }
    if let Some(leading) = leading {
        place(
            &mut out,
            &writer.leading_mdats(leading).expect("leading mdats"),
        );
    }
    for sample in table_samples(run) {
        for write in writer
            .push(sample.track, sample.index, sample_bytes(bytes, sample))
            .expect("push")
        {
            place(&mut out, &write);
        }
    }
    for write in writer.finish().expect("finish") {
        place(&mut out, &write);
    }
    (writer, out)
}

/// Whether a sample entry carries a QuickTime-only form this slice serialises.
fn is_quicktime_entry(entry: &isobmff::init_segment::SampleEntryVariant) -> bool {
    use isobmff::init_segment::SampleEntryVariant as E;
    match entry {
        E::Tmcd(_) | E::QuickTimeSound(_) => true,
        E::Mp4a(e) => e.quicktime.is_some(),
        E::Ac3(e) => e.quicktime.is_some(),
        E::Ec3(e) => e.quicktime.is_some(),
        E::Opus(e) => e.quicktime.is_some(),
        E::Flac(e) => e.quicktime.is_some(),
        E::Ac4(e) => e.quicktime.is_some(),
        E::Mha(e) => e.quicktime.is_some(),
        E::Dts(e) => e.quicktime.is_some(),
        _ => false,
    }
}

/// The same plan with every `stsd` entry rebuilt from its typed parse rather
/// than the file's raw bytes. The typed serialisers must reproduce the entry
/// byte for byte for the rewrite to stay identical.
fn typed_plan(run: &Run) -> OwnedPlan {
    let mut tracks = run.plan.tracks().to_vec();
    for (track, info) in tracks.iter_mut().zip(&run.tracks) {
        if track.entries.len() != info.entries.len() {
            continue;
        }
        for (entry, sample_entry) in track.entries.iter_mut().zip(&info.entries) {
            if let Some(typed) = &sample_entry.typed
                && is_quicktime_entry(typed)
            {
                *entry = SampleEntry::Typed(typed.clone());
            }
        }
        if let Some(first) = track.entries.first() {
            track.setup.entry = first.clone();
        }
        track.setup.further_entries = track.entries.iter().skip(1).cloned().collect();
    }
    let mut plan = OwnedPlan::new(tracks);
    plan.set_shell(run.plan.shell().cloned());
    plan
}

fn fragmented_writer(bytes: &[u8], run: &Run) -> isobmff::writer::FragmentedWriter {
    let shell = run.plan.shell().expect("a plan read from a file").clone();
    let setups: Vec<TrackSetup> = run
        .plan
        .tracks()
        .iter()
        .map(|track| track.setup.clone())
        .collect();
    let mut writer = Writer::fragmented(
        setups,
        shell.mvhd.timescale.expect("a non-zero timescale"),
        test_harness::isobmff_limits(),
    )
    .expect("fragmented writer");
    writer.set_file_type(file_type(bytes));
    writer.set_movie_shell(shell);
    writer.set_index_layout(run.index.clone(), run.fragments.len());
    writer
}

/// Rebuild just the initialization segment (`ftyp` + `moov`).
fn rebuild_init_segment(bytes: &[u8], run: &Run) -> Vec<u8> {
    fragmented_writer(bytes, run).init().expect("init segment")
}

/// A source file's initialization segment: everything up to and including its
/// `moov`.
fn source_init_segment(bytes: &[u8]) -> &[u8] {
    let moov = top_boxes(bytes)
        .into_iter()
        .find(|span| &span.fourcc == b"moov")
        .expect("a moov");
    &bytes[..moov.start + moov.size]
}

/// The init segment, the segment index when the source had one (placed ahead of
/// the fragments, so the writer is run twice: the first run only measures the
/// index), then the fragments and the trailer.
fn rebuild_fragmented(bytes: &[u8], run: &Run) -> Vec<u8> {
    let mut writer = fragmented_writer(bytes, run);
    let init = writer.init().expect("init segment");
    let init_len = u64::try_from(init.len()).expect("init length");
    writer.set_position(init_len);
    let mut measured = Vec::new();
    write_fragments(bytes, run, &mut writer, &mut measured);
    let Some(index_len) = writer
        .segment_index()
        .expect("segment index")
        .map(|index| u64::try_from(index.len()).expect("index length"))
    else {
        return [init, measured].concat();
    };
    let mut writer = fragmented_writer(bytes, run);
    writer.init().expect("init segment");
    writer.set_position(init_len + index_len);
    let mut fragments = Vec::new();
    write_fragments(bytes, run, &mut writer, &mut fragments);
    let index = writer
        .segment_index()
        .expect("segment index")
        .expect("the same writer states the index again");
    assert_eq!(
        index.len() as u64,
        index_len,
        "the index size is position independent"
    );
    [init, index, fragments].concat()
}

/// A hybrid file: the progressive part through the progressive writer, then
/// the fragments through the writer that continues it.
fn rebuild_hybrid(bytes: &[u8], run: &Run) -> Vec<u8> {
    let (progressive, mut out) = progressive_part(bytes, run, run.plan.clone(), Sink::Seekable);
    let mut writer = Writer::fragments_after(&progressive, test_harness::isobmff_limits())
        .expect("fragments after the progressive part");
    writer.set_index_layout(run.index.clone(), run.fragments.len());
    write_fragments(bytes, run, &mut writer, &mut out);
    out
}

/// Every fragment of `run` through `writer`, then its trailer.
fn write_fragments(
    bytes: &[u8],
    run: &Run,
    writer: &mut isobmff::writer::FragmentedWriter,
    out: &mut Vec<u8>,
) {
    for fragment in &run.fragments {
        writer.set_sequence_number(fragment.sequence_number);
        writer.set_fragment_layout(fragment.layout.clone());
        let mut samples: Vec<&SampleRef> = fragment.samples.iter().collect();
        samples.sort_by_key(|sample| (sample.track.value(), sample.index));
        let mut based: Vec<TrackId> = Vec::new();
        for sample in &samples {
            if !based.contains(&sample.track) {
                based.push(sample.track);
                writer
                    .set_base_decode_time(sample.track, sample.decode_time)
                    .expect("base decode time");
            }
        }
        for track in &fragment.layout.tracks {
            if let Some(base) = track.base_decode_time
                && !based.contains(&track.track_id)
                && run
                    .tracks
                    .iter()
                    .any(|info| info.track_id == track.track_id)
            {
                based.push(track.track_id);
                writer
                    .set_base_decode_time(track.track_id, base)
                    .expect("base decode time of a traf with no sample");
            }
        }
        for sample in samples {
            writer
                .push(
                    sample.track,
                    SampleMeta {
                        duration: sample.duration,
                        composition_offset: sample.composition_offset,
                        sync: sample.sync,
                        aux: sample.aux.clone(),
                        description_index: sample.description_index,
                    },
                    sample_bytes(bytes, sample),
                )
                .expect("push");
        }
        if let Some(fragment) = writer.flush().expect("flush") {
            out.extend_from_slice(&fragment.bytes);
        }
    }
    out.extend_from_slice(&writer.trailer().expect("trailer"));
}

/// A track table with the registry parse cleared, so a file read with and
/// without a registry compares equal.
fn without_registry(tracks: &[TrackInfo]) -> Vec<TrackInfo> {
    let mut tracks = tracks.to_vec();
    for track in &mut tracks {
        for entry in &mut track.entries {
            entry.registered = None;
        }
    }
    tracks
}

/// The per-sample facts, keyed by track and index. The file offset is blanked:
/// a rewritten file places its chunks from its own layout.
fn sample_map(bytes: &[u8], run: &Run) -> BTreeMap<(u32, u32), (SampleRef, Vec<u8>)> {
    run.samples
        .iter()
        .map(|sample| {
            let mut keyed = sample.clone();
            keyed.offset = 0;
            (
                (sample.track.value(), sample.index),
                (keyed, sample_bytes(bytes, sample).to_vec()),
            )
        })
        .collect()
}

/// One track's `stsd` entry bytes, in `moov` order.
fn entry_boxes(bytes: &[u8]) -> Vec<Vec<u8>> {
    let Some(moov) = top_boxes(bytes)
        .into_iter()
        .find(|span| &span.fourcc == b"moov")
    else {
        return Vec::new();
    };
    children(bytes, moov.start + moov.header, moov.start + moov.size)
        .into_iter()
        .filter(|span| &span.fourcc == b"trak")
        .filter_map(|trak| {
            let mdia = find_child(bytes, &trak, b"mdia")?;
            let minf = find_child(bytes, &mdia, b"minf")?;
            let stbl = find_child(bytes, &minf, b"stbl")?;
            let stsd = find_child(bytes, &stbl, b"stsd")?;
            Some(bytes[stsd.start..stsd.start + stsd.size].to_vec())
        })
        .collect()
}

/// One track's sample-table four-CCs, in wire order.
fn table_kinds(bytes: &[u8]) -> Vec<Vec<[u8; 4]>> {
    let Some(moov) = top_boxes(bytes)
        .into_iter()
        .find(|span| &span.fourcc == b"moov")
    else {
        return Vec::new();
    };
    children(bytes, moov.start + moov.header, moov.start + moov.size)
        .into_iter()
        .filter(|span| &span.fourcc == b"trak")
        .filter_map(|trak| {
            let mdia = find_child(bytes, &trak, b"mdia")?;
            let minf = find_child(bytes, &mdia, b"minf")?;
            let stbl = find_child(bytes, &minf, b"stbl")?;
            Some(
                children(bytes, stbl.start + stbl.header, stbl.start + stbl.size)
                    .iter()
                    .map(|span| span.fourcc)
                    .collect(),
            )
        })
        .collect()
}

/// One track's sample-table boxes, keyed by four-CC, with `stco`/`co64` left
/// out (their offsets legitimately move).
fn table_boxes(bytes: &[u8]) -> Vec<BTreeMap<[u8; 4], Vec<u8>>> {
    let Some(moov) = top_boxes(bytes)
        .into_iter()
        .find(|span| &span.fourcc == b"moov")
    else {
        return Vec::new();
    };
    let mut tables = Vec::new();
    for trak in children(bytes, moov.start + moov.header, moov.start + moov.size)
        .into_iter()
        .filter(|span| &span.fourcc == b"trak")
    {
        let mdia = find_child(bytes, &trak, b"mdia").expect("mdia");
        let minf = find_child(bytes, &mdia, b"minf").expect("minf");
        let stbl = find_child(bytes, &minf, b"stbl").expect("stbl");
        let mut table = BTreeMap::new();
        for boxed in children(bytes, stbl.start + stbl.header, stbl.start + stbl.size) {
            if &boxed.fourcc == b"stco" || &boxed.fourcc == b"co64" {
                continue;
            }
            table.insert(
                boxed.fourcc,
                bytes[boxed.start..boxed.start + boxed.size].to_vec(),
            );
        }
        tables.push(table);
    }
    tables
}

/// Compare a file the writer cannot reproduce byte for byte: every track,
/// every sample's descriptor and bytes, and every box the writer emitted.
fn assert_structural(name: &str, source: &[u8], written: &[u8]) {
    let source_run = drive(source);
    let written_run = drive(written);
    assert_eq!(
        without_registry(&written_run.tracks),
        without_registry(&source_run.tracks),
        "{name}: tracks"
    );
    assert_eq!(
        entry_boxes(written),
        entry_boxes(source),
        "{name}: sample entries"
    );
    assert_eq!(
        table_kinds(written),
        table_kinds(source),
        "{name}: sample-table box set"
    );
    if !has_top_level(source, b"moof") {
        assert_eq!(
            table_boxes(written),
            table_boxes(source),
            "{name}: sample tables"
        );
    }
    let want = sample_map(source, &source_run);
    let got = sample_map(written, &written_run);
    assert_eq!(got.len(), want.len(), "{name}: sample count");
    for (key, (expected, bytes)) in &want {
        let (actual, actual_bytes) = got
            .get(key)
            .unwrap_or_else(|| panic!("{name}: {key:?} missing"));
        assert_eq!(actual, expected, "{name}: {key:?} descriptor");
        assert_eq!(actual_bytes, bytes, "{name}: {key:?} bytes");
    }
    // Every top-level box the writer emitted appears in the source in the same
    // relative order; the source's extra boxes (an index, `free` padding) are
    // what it did not emit.
    let source_names: Vec<[u8; 4]> = top_boxes(source).iter().map(|span| span.fourcc).collect();
    let written_names: Vec<[u8; 4]> = top_boxes(written).iter().map(|span| span.fourcc).collect();
    let mut cursor = 0usize;
    for name_fourcc in &written_names {
        match source_names[cursor..].iter().position(|c| c == name_fourcc) {
            Some(offset) => cursor += offset + 1,
            None => panic!("{name}: emitted {name_fourcc:?} is not in the source order"),
        }
    }
}

#[test]
fn files_the_writer_can_reproduce_round_trip_byte_identically() {
    let have_private = test_fixtures::private_root().is_some();
    if !have_private {
        eprintln!(
            "whole_file_round_trip: SKIPPED private rows - the private checkout is not available; \
             the byte-identical floor of {MIN_BYTE_IDENTICAL} covers both tiers"
        );
    }
    let mut identical = 0usize;
    for name in BYTE_IDENTICAL {
        let Some(source) = load(name) else {
            continue;
        };
        let run = drive(&source);
        assert!(!run.tracks.is_empty(), "{name}: no tracks");
        let written = rebuild(&source, &run);
        if written != source {
            let at = written
                .iter()
                .zip(&source)
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| written.len().min(source.len()));
            panic!(
                "{name}: not byte-identical at {at} (written {} bytes, source {} bytes)",
                written.len(),
                source.len()
            );
        }
        identical += 1;
    }
    if have_private {
        assert!(
            identical >= MIN_BYTE_IDENTICAL,
            "{identical} files round-tripped byte-identically, expected at least \
             {MIN_BYTE_IDENTICAL}"
        );
    }
}

/// Every fragmented file that now round-trips byte-identically really does
/// state its sample layout the way this crate's canonical form does not: a
/// `tfhd` carrying run defaults or an explicit base, and a trailing `mfra`. A
/// green round trip on a canonical-layout file would prove nothing about the
/// recorded-layout path.
#[test]
fn fragmented_round_trips_exercise_a_recorded_layout() {
    for name in [
        "mp4/frag/av1.frag.mp4",
        "mp4/frag/flac.frag.mp4",
        "mp4/frag/h264-high.frag.mp4",
        "mp4/frag/hevc-main.frag.mp4",
        "mp4/frag/mp3.frag.mp4",
        "mp4/frag/mpeg2video.frag.mp4",
        "mp4/frag/opus.frag.mp4",
        "mp4/frag/vp9.frag.mp4",
        "mp4/frag/vvc.frag.mp4",
        "mp4/cmaf/av-frag.mp4",
    ] {
        let Some(source) = load(name) else {
            continue;
        };
        assert!(
            has_tfhd_run_layout(&source),
            "{name}: the first tfhd states no run layout"
        );
        assert!(
            has_top_level(&source, b"mfra"),
            "{name}: the file does not end with an mfra"
        );
        let run = drive(&source);
        assert!(
            run.fragments
                .iter()
                .all(|fragment| !fragment.layout.tracks.is_empty()),
            "{name}: a fragment recorded no track layout"
        );
        assert!(
            run.index.mfra.is_some(),
            "{name}: the walk recorded no mfra form"
        );
    }
}

/// Rebuild every `.mov` track's `stsd` from the typed parse (not its carried
/// bytes) and prove the typed serialisers still reproduce the file exactly.
#[test]
fn quicktime_files_round_trip_from_their_typed_entries() {
    let files = [
        "mp4/quicktime/lavf-aac-tmcd.mov",
        "mp4/quicktime/lavf-pcm24.mov",
        "mp4/quicktime/iphone-x-live-photo.mov",
    ];
    let soak = test_fixtures::process::browser::long_runs_enabled();
    let spread = files.into_iter().enumerate();
    for (_, name) in spread.filter(|(n, _)| soak || n % files.len() == files.len() - 1) {
        let Some(source) = load(name) else {
            continue;
        };
        let run = drive(&source);
        let plan = typed_plan(&run);
        let written = rebuild_progressive_with_plan(&source, &run, plan);
        if written != source {
            let at = written
                .iter()
                .zip(&source)
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| written.len().min(source.len()));
            panic!(
                "{name}: typed rewrite differs at {at} (written {} bytes, source {} bytes)",
                written.len(),
                source.len()
            );
        }
    }
}

#[test]
fn a_file_that_cannot_be_reproduced_is_listed_and_still_matches_structurally() {
    for exception in EXCEPTIONS {
        let Some(source) = load(exception.name) else {
            continue;
        };
        assert!(
            (exception.verify)(&source),
            "{}: the recorded reason no longer holds: {}",
            exception.name,
            exception.reason
        );
        let run = drive(&source);
        let written = rebuild(&source, &run);
        assert_ne!(
            written, source,
            "{}: now round-trips byte-identically, so it must leave the exception table",
            exception.name
        );
        assert_structural(exception.name, &source, &written);
    }
}

#[test]
fn every_exception_names_an_exact_reason() {
    for (name, listed) in NOT_IDENTICAL {
        assert!(
            listed.reason.starts_with("(a)")
                || listed.reason.starts_with("(b)")
                || listed.reason.starts_with("(c)"),
            "{name}: no per-file reason"
        );
        assert!(
            listed.reason.contains(' ') && !listed.reason.is_empty(),
            "{name}: no reason recorded"
        );
        assert!(!BYTE_IDENTICAL.contains(name), "{name}: listed twice");
    }
    for exception in EXCEPTIONS {
        assert!(
            !exception.reason.is_empty(),
            "{}: no reason recorded",
            exception.name
        );
        assert!(
            !BYTE_IDENTICAL.contains(&exception.name),
            "{}: listed twice",
            exception.name
        );
    }
}

/// `fixtures/mp4/frag/mpegh-stereo.frag.mp4` carries an empty `stsz`
/// (`sample_count == 0`) with a constant `sample_size` of 1. Rebuilding its
/// initialization segment through the fragmented writer must reproduce it
/// byte for byte, so the rebuild keeps the declared constant size (#4148).
#[test]
fn an_empty_stsz_keeps_its_constant_sample_size() {
    let name = "mp4/frag/mpegh-stereo.frag.mp4";
    let source = load(name).expect("committed fixture");
    assert!(
        empty_stsz_states_a_size(&source),
        "{name}: the fixture no longer carries an empty stsz with a size"
    );
    let run = drive(&source);
    let written = rebuild_init_segment(&source, &run);
    assert_eq!(
        written,
        source_init_segment(&source),
        "{name}: the init segment does not round-trip byte identically"
    );
}

/// The reader must never ask for a byte inside an `mdat` payload.
#[test]
fn no_sample_byte_is_requested_while_reading_structure() {
    let source = test_fixtures::read("mp4/progressive/av-prog.mp4");
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(u64::try_from(source.len()).expect("length")))
            .with_order(SampleOrder::File),
    );
    let mut samples: Vec<SampleRef> = Vec::new();
    loop {
        match reader.step().expect("reader step") {
            Step::Need(range) => {
                for sample in &samples {
                    let start = sample.offset;
                    let end = start + u64::from(sample.size);
                    assert!(
                        range.end().expect("range end") <= start || range.offset() >= end,
                        "structure request {range:?} overlaps sample {} of track {}",
                        sample.index,
                        sample.track.value()
                    );
                }
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end"))
                    .expect("end")
                    .min(source.len());
                reader
                    .supply(range.offset(), &source[start..end])
                    .expect("supply");
            }
            Step::Sample(sample) => samples.push(sample),
            Step::Done => break,
            _ => {}
        }
    }
    assert!(!samples.is_empty(), "the fixture has samples");
}

/// The plan an untouched read exposes carries the movie shell, which is what
/// makes a byte-identical rewrite possible.
#[test]
fn a_plan_read_from_a_file_carries_the_movie_shell() {
    let source = test_fixtures::read("mp4/progressive/av-faststart.mp4");
    let run = drive(&source);
    let shell = run.plan.shell().expect("shell");
    let movie = MovieBox::parse_with(
        isobmff::box_types::find_box(&source, b"moov").expect("moov"),
        &test_harness::isobmff_limits(),
    )
    .expect("parse");
    assert_eq!(shell.mvhd, movie.mvhd, "the movie header is carried");
    assert!(!shell.opaque.is_empty(), "the moov udta is carried");
    assert!(
        run.plan
            .tracks()
            .iter()
            .all(|track| track.setup.shell.is_some()),
        "every track keeps its parsed `trak`"
    );
}

fn fuzz_regression(name: &str) -> Vec<u8> {
    test_fixtures::read(&format!("../fuzz/corpus/isobmff_whole_file/{name}"))
}

fn assert_same_tracks(source: &[u8], run: &Run) {
    let written = drive(&rebuild(source, run));
    assert_eq!(
        without_registry(&written.tracks),
        without_registry(&run.tracks),
        "the rewrite describes different tracks"
    );
}

/// `isobmff_whole_file` input: a fragmented file whose `trak` carries an
/// `edts` and whose `moov` ends in a size-0 child. The init segment rewrite
/// dropped the edit list.
#[test]
fn fragmented_init_rewrite_keeps_the_edit_list() {
    let source = fuzz_regression("regress-4280-fragmented-init-edts");
    let run = drive(&source);
    assert!(
        run.tracks.iter().any(|track| !track.edits.is_empty()),
        "the input declares an edit list"
    );
    assert_same_tracks(&source, &run);
}

/// `isobmff_whole_file` input: a `tkhd` whose version byte is 86. The rewrite
/// turned it into version 1 because the duration did not fit the 32-bit form.
#[test]
fn rewrite_keeps_an_unknown_tkhd_version() {
    let source = fuzz_regression("regress-4280-unknown-tkhd-version");
    let run = drive(&source);
    assert!(
        run.tracks.iter().any(|track| track.header.version == 86),
        "the input carries tkhd version 86"
    );
    assert_same_tracks(&source, &run);
}

const CONFORMANCE_ISOBMFF: &str = "data/file_features/published/isobmff";

/// The hybrid files of the MPEG file-format conformance suite: a `moov` with
/// real sample tables and movie fragments after it.
const HYBRID_CONFORMANCE: &[&str] = &[
    "a4-tone-fragmented.mp4",
    "fragment-random-access-1+AF8-rev1.mp4",
    "fragment_random_access-2.mp4",
];

fn conformance_file(name: &str) -> Option<Vec<u8>> {
    let root = test_fixtures::conformance("whole_file_round_trip")?;
    Some(std::fs::read(root.join(CONFORMANCE_ISOBMFF).join(name)).expect("suite file"))
}

#[test]
fn hybrid_files_round_trip_byte_identically() {
    for name in HYBRID_CONFORMANCE {
        let Some(source) = conformance_file(name) else {
            continue;
        };
        let run = drive(&source);
        assert!(is_hybrid(&run), "{name}: not a hybrid file");
        let written = rebuild(&source, &run);
        if written != source {
            let at = written
                .iter()
                .zip(&source)
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| written.len().min(source.len()));
            panic!(
                "{name}: not byte-identical at {at} (written {} bytes, source {} bytes)",
                written.len(),
                source.len()
            );
        }
    }
}

/// Issue #4526: a file whose fragments are written `mdat` then `moof`, with an
/// unreferenced `mdat` and a `free` before the `moov`, is rewritten byte for
/// byte.
#[test]
fn a_file_with_mdat_then_moof_fragments_round_trips_byte_identically() {
    let name = "10_fragments.mp4";
    let Some(source) = conformance_file(name) else {
        return;
    };
    let run = drive(&source);
    let written = rebuild(&source, &run);
    if written != source {
        let at = written
            .iter()
            .zip(&source)
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| written.len().min(source.len()));
        panic!(
            "{name}: not byte-identical at {at} (written {} bytes, source {} bytes)",
            written.len(),
            source.len()
        );
    }
}

/// A fragment without a `tfdt` continues the timeline the `moov` tables end
/// at, so its first sample is not at time zero.
#[test]
fn a_fragment_without_tfdt_continues_after_the_moov_tables() {
    let Some(source) = conformance_file("fragment_random_access-2.mp4") else {
        return;
    };
    let run = drive(&source);
    let tables_end: u64 = run
        .samples
        .iter()
        .filter(|sample| {
            run.plan
                .track(sample.track)
                .is_some_and(|track| sample.index < track.tables.sample_count)
        })
        .filter(|sample| sample.track == run.fragments[0].samples[0].track)
        .map(|sample| u64::from(sample.duration))
        .sum();
    assert!(tables_end > 0, "the moov tables hold samples");
    assert_eq!(run.fragments[0].samples[0].decode_time, tables_end);
}

/// `isobmff_whole_file` input: a hybrid movie (ten `moov`-table samples and a
/// fragment of ten) with boxes carried after its last `mdat`. The rewrite put
/// those boxes before the fragment and again after it, and the fuzz target
/// skipped the file; every sample and the boxes once, after the fragment, is
/// what it must keep.
#[test]
fn a_hybrid_rewrite_keeps_every_sample_and_the_trailing_boxes_once() {
    let source = fuzz_regression("regress-4280-fragmented-init-edts");
    let run = drive(&source);
    assert!(is_hybrid(&run), "the input is a hybrid movie");
    let written = rebuild(&source, &run);
    let read_back = drive(&written);
    assert_eq!(read_back.samples.len(), run.samples.len(), "sample count");
    assert_eq!(read_back.fragments.len(), run.fragments.len(), "fragments");
    let shell = run.plan.shell().expect("shell");
    let trailing = shell
        .top_level_at(isobmff::plan::BoxPosition::AfterMdat)
        .count();
    assert!(trailing > 0, "the input carries boxes after its last mdat");
    let rewritten_trailing = read_back
        .plan
        .shell()
        .expect("shell")
        .top_level_at(isobmff::plan::BoxPosition::AfterMdat)
        .count();
    assert_eq!(rewritten_trailing, trailing, "trailing boxes");
    assert!(
        written.ends_with(&source[source.len() - 64..]),
        "the carried boxes close the file"
    );
}

/// A fragmented writer continues only a progressive writer laid out for it.
#[test]
fn fragments_follow_only_a_layout_that_asks_for_them() {
    let source = test_fixtures::read("mp4/progressive/av-prog.mp4");
    let run = drive(&source);
    let (progressive, _) = progressive_part(&source, &run, run.plan.clone(), Sink::Seekable);
    assert!(!progressive.fragments_follow());
    assert!(matches!(
        Writer::fragments_after(&progressive, test_harness::isobmff_limits()),
        Err(isobmff::Error::InvalidInput(_))
    ));
}

/// `isobmff_whole_file` input: a hybrid movie whose second run starts inside
/// the last sample of the first, so the reader's file order is not decode
/// order. The fragment's samples are written in decode order and read back
/// byte for byte.
#[test]
fn a_fragment_with_overlapping_runs_is_written_in_decode_order() {
    let source = fuzz_regression("regress-4293-hybrid-run-without-data-offset");
    let run = drive(&source);
    assert!(is_hybrid(&run), "the input is a hybrid movie");
    let fragment = &run.fragments[0].samples;
    assert!(
        fragment
            .windows(2)
            .any(|pair| pair[0].offset + u64::from(pair[0].size) > pair[1].offset),
        "the input's fragment samples overlap"
    );
    let written = rebuild(&source, &run);
    let read_back = drive(&written);
    assert_eq!(sample_map(&written, &read_back), sample_map(&source, &run));
}

/// `isobmff_whole_file` input: a hybrid movie whose first run states no
/// `data_offset` under an explicit `base_data_offset`, and whose second `trun`
/// carries bytes the writer does not reproduce, so the `moof` shrinks. The
/// base moves with the payload; it used to point four bytes into it and the
/// rewrite did not read back.
#[test]
fn an_explicit_base_follows_the_payload_when_the_moof_changes_size() {
    let source = fuzz_regression("regress-4293-hybrid-readback");
    let run = drive(&source);
    assert!(is_hybrid(&run), "the input is a hybrid movie");
    let written = rebuild(&source, &run);
    let read_back = drive(&written);
    assert_eq!(sample_map(&written, &read_back), sample_map(&source, &run));
}

const FREE_BOX: [u8; 8] = [0, 0, 0, 8, b'f', b'r', b'e', b'e'];
const LEADING_MDAT: [u8; 16] = [
    0, 0, 0, 16, b'm', b'd', b'a', b't', 0xA5, 0xA5, 0xA5, 0xA5, 0xA5, 0xA5, 0xA5, 0xA5,
];

fn add_to_chunk_offsets(bytes: &mut [u8], delta: u32) {
    let moov = top_boxes(bytes)
        .into_iter()
        .find(|span| &span.fourcc == b"moov")
        .expect("moov");
    let mut tables = Vec::new();
    for trak in children(bytes, moov.start + moov.header, moov.start + moov.size)
        .into_iter()
        .filter(|span| &span.fourcc == b"trak")
    {
        let stbl = find_child(bytes, &trak, b"mdia")
            .and_then(|mdia| find_child(bytes, &mdia, b"minf"))
            .and_then(|minf| find_child(bytes, &minf, b"stbl"))
            .expect("stbl");
        tables.extend(
            children(bytes, stbl.start + stbl.header, stbl.start + stbl.size)
                .into_iter()
                .filter(|span| &span.fourcc == b"stco" || &span.fourcc == b"co64"),
        );
    }
    for table in tables {
        let wide = &table.fourcc == b"co64";
        let width = if wide { 8 } else { 4 };
        let body = table.start + table.header + 4;
        let count = u32::from_be_bytes(bytes[body..body + 4].try_into().expect("count")) as usize;
        for entry in 0..count {
            let at = body + 4 + entry * width;
            if wide {
                let value = u64::from_be_bytes(bytes[at..at + 8].try_into().expect("co64"));
                bytes[at..at + 8].copy_from_slice(&(value + u64::from(delta)).to_be_bytes());
            } else {
                let value = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("stco"));
                bytes[at..at + 4].copy_from_slice(&(value + delta).to_be_bytes());
            }
        }
    }
}

fn assert_byte_identical(name: &str, source: &[u8]) {
    let run = drive(source);
    let written = rebuild(source, &run);
    if written != source {
        let at = written
            .iter()
            .zip(source)
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| written.len().min(source.len()));
        panic!(
            "{name}: not byte-identical at {at} (written {} bytes, source {} bytes)",
            written.len(),
            source.len()
        );
    }
}

/// Issue #4593 (1): an `mdat` that no chunk addresses, directly before the
/// `mdat` the chunks live in, is carried by the rewrite. Built from two real
/// files by inserting a 16-byte `mdat` before their media and shifting every
/// chunk offset by its length.
#[test]
fn a_leading_mdat_no_chunk_references_is_carried_byte_for_byte() {
    for name in [
        "mp4/progressive/av-prog.mp4",
        "mp4/progressive/av-faststart.mp4",
    ] {
        let original = test_fixtures::read(name);
        let main = top_boxes(&original)
            .into_iter()
            .find(|span| &span.fourcc == b"mdat")
            .expect("mdat");
        let mut source = original[..main.start].to_vec();
        source.extend_from_slice(&LEADING_MDAT);
        source.extend_from_slice(&original[main.start..]);
        add_to_chunk_offsets(&mut source, LEADING_MDAT.len() as u32);
        let run = drive(&source);
        let carried = run
            .plan
            .shell()
            .expect("shell")
            .leading_mdats
            .expect("the unreferenced mdat is recorded");
        assert_eq!(carried.offset(), main.start as u64, "{name}");
        assert_eq!(carried.len(), LEADING_MDAT.len() as u64, "{name}");
        assert_byte_identical(name, &source);
    }
}

/// Issue #4593 (2): a box between a media-first fragment's `mdat` and its
/// `moof` stays there. Built from the conformance file `10_fragments.mp4`
/// (every `moof` addresses the `mdat` before it through an absolute
/// `base_data_offset`) by inserting a `free` box before its last `moof`, which
/// moves no offset any fragment states.
#[test]
fn a_box_between_a_media_first_mdat_and_its_moof_is_reproduced() {
    let Some(original) = conformance_file("10_fragments.mp4") else {
        return;
    };
    let last_moof = top_boxes(&original)
        .into_iter()
        .rfind(|span| &span.fourcc == b"moof")
        .expect("moof");
    let mut source = original[..last_moof.start].to_vec();
    source.extend_from_slice(&FREE_BOX);
    source.extend_from_slice(&original[last_moof.start..]);
    let run = drive(&source);
    let last = run.fragments.last().expect("fragment");
    assert_eq!(
        last.layout.media,
        isobmff::frag_layout::MediaPlacement::BeforeMoof
    );
    assert_eq!(last.layout.between.len(), 1, "the free box is recorded");
    assert_byte_identical("10_fragments.mp4 with a free before its last moof", &source);
}

/// `isobmff_whole_file` input: a movie with a top-level box of unknown type
/// that extends to the end of the file (`size == 0`) before the fragment. The
/// rewrite wrote that form in front of its own `mdat` and `moof`, so the box
/// swallowed them and the fragment was lost.
#[test]
fn a_carried_box_that_extended_to_the_end_does_not_swallow_what_follows() {
    let source = fuzz_regression("regress-4593-carried-to-end-box");
    let run = drive(&source);
    let written = rebuild(&source, &run);
    let read_back = drive(&written);
    assert_eq!(read_back.samples.len(), run.samples.len(), "sample count");
    assert_eq!(read_back.fragments.len(), run.fragments.len(), "fragments");
}

/// `isobmff_whole_file` input: an `stsc` whose last run declares more samples
/// per chunk than the track has left. Built from a real file by raising that
/// count; the rewrite must trim the run to the samples that exist.
#[test]
fn a_sample_to_chunk_run_longer_than_the_track_is_trimmed_by_the_rewrite() {
    let mut source = test_fixtures::read("mp4/progressive/av-prog.mp4");
    let moov = top_boxes(&source)
        .into_iter()
        .find(|span| &span.fourcc == b"moov")
        .expect("moov");
    let mut patched = 0;
    for trak in children(&source, moov.start + moov.header, moov.start + moov.size)
        .into_iter()
        .filter(|span| &span.fourcc == b"trak")
        .collect::<Vec<_>>()
    {
        let stbl = find_child(&source, &trak, b"mdia")
            .and_then(|mdia| find_child(&source, &mdia, b"minf"))
            .and_then(|minf| find_child(&source, &minf, b"stbl"))
            .expect("stbl");
        let stsc = find_child(&source, &stbl, b"stsc").expect("stsc");
        let body = stsc.start + stsc.header + 4;
        let count = u32::from_be_bytes(source[body..body + 4].try_into().expect("count")) as usize;
        let last_run = body + 4 + (count - 1) * 12 + 4;
        source[last_run..last_run + 4].copy_from_slice(&0x00ff_ffffu32.to_be_bytes());
        patched += 1;
    }
    assert!(patched > 0);
    let run = drive(&source);
    let written = rebuild(&source, &run);
    let read_back = drive(&written);
    assert_eq!(read_back.samples.len(), run.samples.len(), "sample count");
}

/// The public tier alone holds more than this many movie files that rewrite
/// byte for byte.
const MIN_SWEEP_IDENTICAL: usize = 100;

/// Under the default sweep of [`SWEEP_STRIDE`]: at least this many files
/// rewrite identically, and every listed class is still seen.
const MIN_SWEEP_IDENTICAL_DEFAULT: usize = 40;

const SWEEP_SUFFIXES: [&str; 8] = ["mp4", "m4a", "m4v", "mov", "m4s", "cmfv", "cmfa", "3gp"];

fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            walk(&path, out);
        } else if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| SWEEP_SUFFIXES.contains(&extension))
        {
            out.push(path);
        }
    }
}

/// Every MP4 family file of the public fixtures, the private fixtures and the
/// MPEG conformance suite, by a name that does not reveal a private path.
fn sweep_files() -> Vec<(String, std::path::PathBuf)> {
    let mut found = Vec::new();
    let mut tiers: Vec<(&str, std::path::PathBuf)> = vec![("public", test_fixtures::root())];
    if let Some(private) = test_fixtures::private("") {
        tiers.push(("private", private));
    }
    if let Some(suite) = test_fixtures::conformance("whole_file_round_trip") {
        tiers.push(("conformance", suite.join("data")));
    }
    for (tier, root) in tiers {
        let mut files = Vec::new();
        walk(&root, &mut files);
        for file in files {
            let relative = file.strip_prefix(&root).expect("under the root");
            found.push((format!("{tier}:{}", relative.display()), file));
        }
    }
    found
}

/// How many files of the sweep run by default: every file is `1`, and the
/// whole sweep runs under `RUST_BROADCAST_SOAK=1`.
const SWEEP_STRIDE: usize = 8;

/// `files` thinned to every `SWEEP_STRIDE`-th, one after the other, and every
/// listed file, which must always be seen.
fn swept_files(files: Vec<(String, std::path::PathBuf)>) -> Vec<(String, std::path::PathBuf)> {
    if test_fixtures::process::browser::long_runs_enabled() {
        return files;
    }
    files
        .into_iter()
        .enumerate()
        .filter(|(n, (name, _))| {
            n % SWEEP_STRIDE == 0 || NOT_IDENTICAL.iter().any(|(listed, _)| listed == name)
        })
        .map(|(_, file)| file)
        .collect()
}

/// What a rewrite of one file came to.
#[derive(Debug, PartialEq, Eq)]
enum Sweep {
    /// No `moov`: a media segment, which has no movie to rewrite.
    NotAMovie,
    /// The reader could not describe the file as tracks.
    NoTracks,
    Identical,
    /// The first byte that differs, and the top-level box of the source it
    /// falls in (`end` when it falls past the last box).
    Different {
        at: usize,
        in_box: String,
    },
    /// The harness's rebuild stopped with this message.
    Refused(String),
}

fn sweep_one(bytes: &[u8]) -> Sweep {
    if !has_top_level(bytes, b"moov") {
        return Sweep::NotAMovie;
    }
    let outcome = std::panic::catch_unwind(|| {
        let run = drive(bytes);
        if run.tracks.is_empty() {
            return Sweep::NoTracks;
        }
        let init_only = run.fragments.is_empty() && run.samples.is_empty();
        let (written, source) = if init_only {
            let written = rebuild_init_segment(bytes, &run);
            let kept = written
                .len()
                .max(source_init_segment(bytes).len())
                .min(bytes.len());
            (written, bytes[..kept].to_vec())
        } else {
            (rebuild(bytes, &run), bytes.to_vec())
        };
        if written == source {
            return Sweep::Identical;
        }
        let at = written
            .iter()
            .zip(&source)
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| written.len().min(source.len()));
        let in_box = top_boxes(&source)
            .into_iter()
            .find(|span| span.start <= at && at < span.start + span.size)
            .map_or_else(
                || "end".to_string(),
                |span| String::from_utf8_lossy(&span.fourcc).to_string(),
            );
        Sweep::Different { at, in_box }
    });
    outcome.unwrap_or_else(|payload| {
        let message = payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| {
                payload
                    .downcast_ref::<&str>()
                    .map(|text| (*text).to_string())
            })
            .unwrap_or_default();
        Sweep::Refused(message)
    })
}

/// Every MP4 family file of the public fixtures and the conformance suite whose
/// rewrite is not byte-identical, with where it differs: the top-level box of the
/// source holding the first differing byte (`end` past the last box), or
/// `panicked` for the protected-track files this harness's rebuild cannot
/// carry. A file moves out of this table when its rewrite becomes identical and
/// the class must stay exact, so a change of behaviour is seen. The reasons each
/// remaining class cannot be reproduced, and the file names in each, are in
/// `isobmff/docs/COVERAGE.md`.
struct Listed {
    class: &'static str,
    reason: &'static str,
}

const NOT_IDENTICAL: &[(&str, Listed)] = &[
    (
        "public:dash/ondemand-gpac-pto-quirk/a_dashinit.mp4",
        Listed {
            class: "sidx",
            reason: "(b) source sidx subsegment_duration 88064 for the first fragment but its samples total 89088",
        },
    ),
    (
        "public:dash/ondemand-sidx/a_dashinit.mp4",
        Listed {
            class: "sidx",
            reason: "(b) source sidx subsegment_duration 88064 for the first fragment but its samples total 89088",
        },
    ),
    (
        "public:mp4/cmaf-av-subtitle/av-aac-subtitle-frag.mp4",
        Listed {
            class: "mfra",
            reason: "(b) source tfra.moof_offset 45056 for track 2 and 1021678 for track 3, but the fragments' moofs are at 46080 and 1044898",
        },
    ),
    (
        "public:mp4/cmaf-tools/ffmpeg-cmaf-file/avc-aac.mp4",
        Listed {
            class: "mfra",
            reason: "(b) source tfra.time 45056 for track 2 but the fragment's first sample presents at 46080",
        },
    ),
    (
        "public:mp4/cmaf-tools/ffmpeg-cmaf-file/hevc-ac3.mp4",
        Listed {
            class: "mfra",
            reason: "(b) source tfra.time 44288 for track 2 but the fragment's first sample presents at 44544",
        },
    ),
    (
        "public:mp4/frag/mpegh-stereo.frag.mp4",
        Listed {
            class: "sidx",
            reason: "(b) source sidx reference_count 183 but the excerpt carries 6 moofs",
        },
    ),
    (
        "public:mp4/smooth/ffmpeg-ismv-lookahead.mp4",
        Listed {
            class: "mfra",
            reason: "(b) source tfra.time 8126984 for track 2 but the fragment's first sample presents at 8359184",
        },
    ),
    (
        "public:mp4/uuid-boxes/moov-uuid.mp4",
        Listed {
            class: "mfra",
            reason: "(b) source tfra.moof_offset 770 but the fragment's moof is at 858",
        },
    ),
    (
        "public:mp4/uuid-boxes/segment-uuid.mp4",
        Listed {
            class: "mfra",
            reason: "(b) source tfra.moof_offset 770 but the fragment's moof is at 858",
        },
    ),
    (
        "conformance:file_features/published/green/video_2500000bps_0.mp4",
        Listed {
            class: "sidx",
            reason: "(b) source sidx reference_count 16 but the file carries 2 moofs (durations 20000000 and 10400000)",
        },
    ),
    (
        "conformance:file_features/published/isobmff/02_dref_edts_img.mp4",
        Listed {
            class: "refused: range end index 9626 out of range for slice of length 3386",
            reason: "(a) the reader refuses the file: its samples are in an external data reference and the excerpt ends before them",
        },
    ),
    (
        "conformance:file_features/published/isobmff/04_bifs_video.mp4",
        Listed {
            class: "refused: range end index 4009 out of range for slice of length 3950",
            reason: "(a) the reader refuses the file: a sample extends past the truncated mdat",
        },
    ),
    (
        "conformance:file_features/published/isobmff/21_segment.mp4",
        Listed {
            class: "sidx",
            reason: "(b) source sidx subsegment_duration 4992 but the fragment's samples total 5000",
        },
    ),
    (
        "conformance:file_features/published/isobmff/FX-VY-9436R.3_qhd-variant.mp4",
        Listed {
            class: "mfra",
            reason: "(b) source tfra.time 324324000 but the rewritten track's first sample presents at 13513500",
        },
    ),
    (
        "conformance:file_features/published/isobmff/FX-VY-9436R.3_qhd.mp4",
        Listed {
            class: "sidx",
            reason: "(b) source sidx reference_count 6 with durations 324324000 and 554053500 but the read carries 1 fragment of 549549000 ticks",
        },
    ),
    (
        "conformance:file_features/published/isobmff/a6_tone_multifile.mp4",
        Listed {
            class: "refused: range end index 850 out of range for slice of length 844",
            reason: "(a) the reader refuses the file: its samples are in another file and this excerpt ends inside the mdat",
        },
    ),
    (
        "conformance:file_features/published/isobmff/sg-tl-st.mp4",
        Listed {
            class: "sidx",
            reason: "(b) source sidx reference_count 1 but its referenced_size 373734 includes 28 bytes of ssix the writer measures separately",
        },
    ),
    (
        "conformance:file_features/published/maf/vsaf/1.mp4",
        Listed {
            class: "refused: finish: PlanIncomplete { track: 2, missing: 1 }",
            reason: "(a) the reader refuses the file: track 2 describes a sample this excerpt does not hold",
        },
    ),
    (
        "conformance:file_features/under_consideration/compressed_boxes/comp_moof_nobrand.mp4",
        Listed {
            class: "sidx",
            reason: "(b) source sidx reference_count 2 but the compressed !mof boxes carry no readable fragment",
        },
    ),
    (
        "conformance:file_features/under_consideration/compressed_boxes/comp_moof_otyp.mp4",
        Listed {
            class: "sidx",
            reason: "(b) source sidx reference_count 2 but the compressed !mof boxes carry no readable fragment",
        },
    ),
];

fn sweep_class(outcome: &Sweep) -> Option<String> {
    match outcome {
        Sweep::NotAMovie | Sweep::NoTracks | Sweep::Identical => None,
        Sweep::Refused(message) => Some(format!("refused: {message}")),
        Sweep::Different { in_box, .. } => Some(in_box.clone()),
    }
}

#[test]
fn every_movie_fixture_rewrites_identically_or_is_a_listed_class() {
    let mut identical = 0usize;
    let mut listed_count = 0usize;
    let mut problems: Vec<String> = Vec::new();
    for (name, path) in swept_files(sweep_files()) {
        let bytes = std::fs::read(&path).expect("read");
        let outcome = sweep_one(&bytes);
        let known = NOT_IDENTICAL.iter().find(|(listed, _)| *listed == name);
        match (sweep_class(&outcome), known) {
            (None, None) => {
                if outcome == Sweep::Identical {
                    identical += 1;
                }
            }
            (None, Some(_)) => {
                problems.push(format!(
                    "{name}: now rewrites identically, so it leaves NOT_IDENTICAL"
                ));
            }
            (Some(class), None) => {
                problems.push(format!(
                    "{name}: rewrite differs ({outcome:?}) and is not listed (class {class})"
                ));
            }
            (Some(class), Some((_, listed))) => {
                if class != listed.class {
                    problems.push(format!(
                        "{name}: the class of difference changed to {class} ({outcome:?})"
                    ));
                }
                listed_count += 1;
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    let least = if test_fixtures::process::browser::long_runs_enabled() {
        MIN_SWEEP_IDENTICAL
    } else {
        MIN_SWEEP_IDENTICAL_DEFAULT
    };
    assert!(identical > least, "{identical} files rewrote identically");
    assert!(listed_count > 0, "no listed file was seen");
}

const BASE_PROGRESSIVE: &str = "mp4/progressive/av-prog.mp4";

fn plain_box(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(8 + body.len())
        .expect("size")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(body);
    out
}

fn uuid_box(body: &[u8]) -> Vec<u8> {
    let mut payload = vec![0xA5u8; 16];
    payload.extend_from_slice(body);
    plain_box(b"uuid", &payload)
}

/// The source with `extra` inserted before its top-level box number `index`
/// (`usize::MAX` appends).
fn with_box_before(bytes: &[u8], index: usize, extra: &[u8]) -> Vec<u8> {
    let spans = top_boxes(bytes);
    let at = spans.get(index).map_or(bytes.len(), |span| span.start);
    let mut out = bytes[..at].to_vec();
    out.extend_from_slice(extra);
    out.extend_from_slice(&bytes[at..]);
    out
}

fn rewrite_difference(label: &str, bytes: &[u8]) -> Option<String> {
    let run = drive(bytes);
    assert!(!run.tracks.is_empty(), "{label}: no tracks");
    let written = rebuild(bytes, &run);
    let at = written
        .iter()
        .zip(bytes)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| written.len().min(bytes.len()));
    (written != bytes).then(|| {
        format!(
            "{label}: not byte-identical at {at} (written {} bytes, source {})",
            written.len(),
            bytes.len()
        )
    })
}

/// `av-prog.mp4` is `ftyp`, `free`, `mdat`, `moov`. Of the five slots a box can be
/// added at (before each of the four, or after the last), a rewrite reproduces
/// the file for the slot between the `mdat` and the `moov` only; the others
/// come back with the boxes elsewhere. Recorded on #4704 and pinned exactly.
const PRESERVED_INSERTION_SLOTS: [usize; 1] = [3];

#[test]
fn unknown_free_skip_and_uuid_boxes_between_known_ones_rewrite_as_recorded() {
    let base = load(BASE_PROGRESSIVE).expect("fixture");
    let spans = top_boxes(&base);
    assert_eq!(spans.len(), 4, "the base file is ftyp, free, mdat, moov");
    let free = plain_box(b"free", &[0u8; 24]);
    let skip = plain_box(b"skip", b"padding");
    let unknown = plain_box(b"zzzz", b"not a box this crate knows");
    let uuid = uuid_box(b"vendor payload");
    let mut preserved: Vec<(&str, usize)> = Vec::new();
    for (label, extra) in [
        ("free", free.clone()),
        ("skip", skip.clone()),
        ("unknown", unknown.clone()),
        ("uuid", uuid.clone()),
        ("two free", [free.clone(), free.clone()].concat()),
        ("mixed", [free, skip, unknown, uuid].concat()),
    ] {
        for index in 0..=spans.len() {
            let at = if index == spans.len() {
                usize::MAX
            } else {
                index
            };
            let source = with_box_before(&base, at, &extra);
            if rewrite_difference(label, &source).is_none() {
                preserved.push((label, index));
            }
        }
    }
    let expected: Vec<(&str, usize)> = ["free", "skip", "unknown", "uuid", "two free", "mixed"]
        .into_iter()
        .flat_map(|label| PRESERVED_INSERTION_SLOTS.map(|slot| (label, slot)))
        .collect();
    assert_eq!(preserved, expected);
}

#[test]
fn bytes_after_the_last_box_are_dropped_by_a_rewrite() {
    let original = load(BASE_PROGRESSIVE).expect("fixture");
    let mut source = original.clone();
    source.extend_from_slice(&[0, 0, 0]);
    let run = drive(&source);
    assert_eq!(
        rebuild(&source, &run),
        original,
        "the three bytes are not a box and are not carried"
    );
}
#[test]
fn a_rewritten_omit_base_multi_run_fragment_reads_back() {
    let source = load("mp4/cenc-layouts/clear-multitrun-omit-implicit.mp4").unwrap();
    let run = drive(&source);
    let written = rebuild(&source, &run);
    let length = written.len() as u64;
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits().with_max_carried_box_bytes(length))
            .with_total_len(Some(length))
            .with_order(SampleOrder::File)
            .with_mode(isobmff::Mode::Strict),
    );
    loop {
        match reader.step() {
            Err(e) => panic!("the rewrite does not read back: {e:?}"),
            Ok(Step::Need(range)) => {
                let start = range.offset() as usize;
                let end = (range.end().unwrap() as usize).min(written.len());
                reader.supply(range.offset(), &written[start..end]).unwrap();
            }
            Ok(Step::Done) => break,
            _ => {}
        }
    }
}

#[test]
fn a_layout_with_a_traf_for_an_undeclared_track_still_rewrites() {
    let source: &[u8] = include_bytes!(
        "../../../fuzz/corpus/isobmff_whole_file/regress-4715-undeclared-traf-in-layout"
    );
    let run = drive(source);
    let written = rebuild(source, &run);
    assert!(!written.is_empty());
}

#[test]
fn a_layout_with_an_empty_traf_for_a_declared_track_still_rewrites() {
    let source: &[u8] = include_bytes!(
        "../../../fuzz/corpus/isobmff_whole_file/regress-4715-empty-traf-in-recorded-layout"
    );
    let run = drive(source);
    let written = rebuild(source, &run);
    assert!(!written.is_empty());
}

#[test]
fn a_traf_left_first_by_a_dropped_one_still_reaches_its_media() {
    let source: &[u8] = include_bytes!(
        "../../../fuzz/corpus/isobmff_whole_file/regress-4715-first-traf-left-without-data-offset"
    );
    let run = drive(source);
    let written = rebuild(source, &run);
    let length = written.len() as u64;
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits().with_max_carried_box_bytes(length))
            .with_total_len(Some(length))
            .with_order(SampleOrder::File)
            .with_mode(isobmff::Mode::Strict),
    );
    loop {
        match reader.step().expect("the rewrite reads back strictly") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end"))
                    .expect("end")
                    .min(written.len());
                reader
                    .supply(range.offset(), &written[start..end])
                    .expect("supply");
            }
            Step::Done => break,
            _ => {}
        }
    }
}

#[test]
fn a_to_end_box_after_moov_is_sized_when_the_writer_places_moov_after_it() {
    let source: &[u8] = &TO_END_BOX_AFTER_MOOV;
    let run = drive(source);
    let written = rebuild(source, &run);
    assert!(
        top_boxes(&written).iter().any(|top| &top.fourcc == b"moov"),
        "the rewrite must still carry its moov"
    );
}

/// The exact bytes `isobmff_whole_file` crashed on (a leading `mdat`, `moov`, then a `size == 0` box).
const TO_END_BOX_AFTER_MOOV: [u8; 1563] = [
    0, 0, 0, 28, 102, 116, 121, 112, 105, 115, 111, 109, 0, 0, 2, 0, 105, 115, 111, 109, 105, 115,
    111, 50, 109, 112, 52, 49, 0, 0, 0, 8, 102, 114, 101, 101, 0, 0, 0, 17, 109, 100, 97, 116, 0,
    5, 104, 101, 108, 108, 111, 0, 0, 0, 0, 2, 198, 109, 111, 111, 118, 0, 0, 0, 108, 109, 118,
    104, 100, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 232, 0, 0, 0, 250, 0, 1, 0, 0, 1, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 116, 97, 65, 0, 1, 0, 1, 5, 65, 114, 105, 97, 108, 0,
    0, 0, 20, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 32, 0, 0, 1, 32, 0, 0, 0, 32, 115, 116, 116, 115, 0,
    0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 1, 240, 116, 114, 97, 107, 0, 0, 0,
    92, 116, 107, 104, 100, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0,
    250, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 36, 101, 100, 116, 115, 0, 0, 0, 28, 108, 101, 115, 116, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0,
    250, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 104, 109, 100, 105, 97, 0, 0, 0, 32, 109, 100, 104, 100,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 15, 66, 64, 0, 3, 208, 144, 85, 196, 0, 0, 0, 0, 0, 48,
    104, 100, 108, 114, 0, 0, 0, 0, 0, 0, 0, 0, 115, 98, 116, 108, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 83, 117, 98, 116, 105, 116, 108, 101, 72, 97, 110, 100, 108, 101, 114, 0, 0, 0, 1, 16, 109,
    105, 110, 102, 0, 0, 0, 12, 110, 101, 104, 100, 0, 0, 0, 0, 0, 0, 0, 36, 100, 105, 110, 102, 0,
    0, 0, 28, 100, 114, 101, 102, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 12, 117, 114, 108, 32, 0, 0, 0,
    1, 0, 0, 0, 216, 115, 116, 98, 108, 0, 0, 0, 100, 115, 116, 115, 100, 0, 0, 0, 0, 9, 0, 0, 0,
    0, 0, 0, 8, 116, 120, 51, 103, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 255, 0, 0, 0, 255, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 16, 255, 255, 255, 255, 0, 0, 0, 18, 102, 116, 97, 65,
    0, 1, 0, 1, 5, 65, 114, 105, 97, 108, 0, 0, 0, 1, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 1, 32, 0, 0,
    1, 32, 0, 0, 0, 32, 115, 116, 116, 115, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1, 0, 3, 208, 144, 0,
    0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 28, 115, 116, 115, 99, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0,
    0, 2, 0, 0, 0, 1, 0, 0, 0, 28, 115, 116, 115, 122, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0,
    7, 0, 0, 0, 2, 0, 0, 0, 20, 115, 116, 99, 111, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 44, 0, 0, 0,
    98, 117, 100, 28, 102, 116, 121, 112, 105, 115, 111, 109, 0, 0, 2, 0, 105, 115, 111, 109, 105,
    115, 111, 50, 109, 112, 52, 49, 0, 0, 0, 8, 102, 114, 101, 101, 0, 0, 0, 17, 109, 100, 97, 116,
    0, 5, 104, 101, 108, 108, 111, 0, 0, 0, 0, 2, 198, 109, 111, 111, 118, 0, 0, 0, 108, 109, 118,
    104, 100, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 232, 0, 0, 0, 250, 0, 1, 0, 0, 1, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 116, 97, 65, 0, 1, 0, 1, 5, 65, 114, 105, 97, 108, 0,
    0, 0, 20, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 32, 0, 0, 1, 32, 0, 0, 0, 32, 115, 116, 116, 115, 0,
    0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 1, 240, 116, 114, 97, 107, 0, 0, 0,
    92, 116, 107, 104, 100, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0,
    250, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 36, 101, 100, 116, 115, 0, 0, 0, 28, 108, 101, 115, 116, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0,
    250, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 104, 109, 100, 105, 97, 0, 0, 0, 32, 109, 100, 104, 100,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 15, 66, 64, 0, 3, 208, 144, 85, 196, 0, 0, 0, 0, 0, 48,
    104, 100, 108, 114, 0, 0, 0, 0, 0, 0, 0, 0, 115, 98, 116, 108, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 83, 117, 98, 116, 105, 116, 108, 101, 72, 97, 110, 100, 108, 101, 114, 0, 0, 0, 1, 16, 109,
    105, 110, 102, 0, 0, 0, 12, 110, 101, 104, 100, 0, 0, 0, 0, 0, 0, 0, 36, 100, 105, 110, 102, 0,
    0, 0, 28, 100, 114, 101, 102, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 12, 117, 114, 108, 32, 0, 0, 0,
    1, 0, 0, 0, 216, 115, 116, 98, 108, 0, 0, 0, 100, 115, 116, 115, 100, 0, 0, 0, 0, 9, 0, 0, 0,
    0, 0, 0, 8, 116, 120, 51, 103, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 255, 0, 0, 0, 255, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 16, 255, 255, 255, 255, 0, 0, 0, 18, 102, 116, 97, 65,
    0, 1, 0, 1, 5, 65, 114, 105, 97, 108, 0, 0, 0, 1, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 1, 32, 0, 0,
    1, 32, 0, 0, 0, 32, 115, 116, 116, 115, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1, 0, 3, 208, 144, 0,
    0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 28, 115, 116, 115, 99, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0,
    0, 2, 0, 0, 0, 1, 0, 0, 0, 28, 115, 116, 115, 122, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0,
    7, 0, 0, 0, 2, 0, 0, 0, 20, 115, 116, 99, 111, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 44, 0, 0, 0,
    98, 117, 100, 116, 97, 0, 0, 0, 90, 109, 101, 116, 97, 0, 0, 0, 0, 0, 0, 0, 33, 104, 100, 108,
    114, 0, 0, 0, 0, 0, 0, 0, 0, 116, 97, 0, 0, 0, 90, 109, 101, 116, 97, 0, 0, 0, 0, 0, 0, 0, 33,
    104, 100, 108, 114, 0, 0, 0, 0, 0, 0, 0, 0, 109, 100, 105, 114, 97, 112, 112, 108, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 45, 32, 115, 116, 116, 115, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 2, 0, 0, 1, 240, 116, 114, 97, 107, 0, 0, 0, 92, 116, 107, 104, 100, 0, 0, 0, 105,
    108, 115, 116, 0, 0, 0, 37, 169, 116, 111, 111, 0, 0, 0, 29, 100, 97, 116, 97, 0, 0, 0, 1, 0,
    0, 0, 0, 76, 97, 118, 102, 54, 50, 46, 49, 50, 46, 49, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 48, 50,
];

#[test]
fn a_moof_with_two_track_fragments_for_one_track_rewrites_byte_for_byte() {
    let original = load("mp4/frag/h264-high.frag.mp4").expect("fixture");
    let split = crate::frag_two_trafs::split_in_two(&original);
    if let Some(difference) = rewrite_difference("two traf", &split) {
        panic!("{difference}");
    }
}

fn assert_rewrite_keeps_every_sample(name: &str) {
    assert_bytes_rewrite_keeps_every_sample(name, &fuzz_regression(name));
}

fn assert_bytes_rewrite_keeps_every_sample(name: &str, source: &[u8]) {
    let source = source.to_vec();
    let run = drive(&source);
    assert!(!run.samples.is_empty(), "{name}: the input has samples");
    let written = rebuild(&source, &run);
    let read_back = drive(&written);
    assert_eq!(
        sample_map(&written, &read_back),
        sample_map(&source, &run),
        "{name}: the rewrite describes different samples"
    );
}

/// `isobmff_whole_file` input: a `moof` ahead of a shared `mdat` queues behind
/// the one before it, and the reader finished both when the next `moof`
/// arrived, so the first's samples were consumed from the track cursor and never
/// delivered (the rewrite then renumbered every later sample).
#[test]
fn every_moof_queued_ahead_of_a_shared_mdat_delivers_its_samples() {
    let source = fuzz_regression("regress-4704-moofs-queued-ahead-of-a-shared-mdat");
    let run = drive(&source);
    let indices: Vec<u32> = run.samples.iter().map(|sample| sample.index).collect();
    let expected: Vec<u32> = (0..u32::try_from(indices.len()).expect("count")).collect();
    assert_eq!(indices, expected, "no sample index is skipped");
    assert_rewrite_keeps_every_sample("regress-4704-moofs-queued-ahead-of-a-shared-mdat");
}

/// `isobmff_whole_file` input: the first `traf` states a base and holds no
/// run, so the second, with no base of its own, starts where the data of the
/// first ends, which is that base. The writer put it at the rewritten payload
/// instead, and the rewrite did not read back.
#[test]
fn an_implicit_base_after_an_empty_traf_follows_that_traf_base() {
    assert_rewrite_keeps_every_sample("regress-4704-implicit-base-after-an-empty-traf");
}

/// A `tfhd` whose recorded base lies further before its `moof` than the
/// rewritten `moof` lies from the start of the file: the absolute base would be
/// negative, so the rewrite states the base as 0 and the run's `data_offset`
/// carries the whole distance.
#[test]
fn an_explicit_base_before_the_start_of_the_rewrite_is_stated_from_the_start_of_the_file() {
    let name = "regress-4704-explicit-base-before-the-rewritten-moof";
    let source = fuzz_regression(name);
    let mut run = drive(&source);
    let mut moved = 0usize;
    for fragment in &mut run.fragments {
        for track in &mut fragment.layout.tracks {
            if let Some(base) = &mut track.tfhd.base_data_offset {
                *base -= 1_000_000;
                moved += 1;
            }
        }
    }
    assert!(moved > 0, "the input states an explicit base");
    let written = rebuild(&source, &run);
    let read_back = drive(&written);
    assert_eq!(
        sample_map(&written, &read_back),
        sample_map(&source, &run),
        "the rewrite describes different samples"
    );
}

/// `isobmff_whole_file` input: two `traf` for one track in one `moof`, the
/// second stating its own `sample_description_index`. Every sample was given the
/// first `traf`'s description, so the rewrite's recorded layout disagreed with
/// the samples it was handed.
#[test]
fn the_samples_of_a_second_traf_carry_its_own_description_index() {
    let name = "regress-4704-description-index-of-a-second-traf";
    let source = fuzz_regression(name);
    let run = drive(&source);
    let fragment = run.fragments.first().expect("a fragment");
    assert!(
        fragment.layout.tracks.len() > 1,
        "the fragment has two track fragments"
    );
    let described: Vec<u32> = fragment
        .layout
        .tracks
        .iter()
        .filter_map(|track| track.tfhd.sample_description_index)
        .collect();
    assert!(
        fragment
            .samples
            .iter()
            .any(|sample| described.contains(&sample.description_index)),
        "a sample carries the description its traf states"
    );
    assert_rewrite_keeps_every_sample(name);
}

const FRAGMENT_TRACK: u32 = 1;
const FRAGMENT_SAMPLE_BYTES: u32 = 4;
const FRAGMENT_SAMPLE_DURATION: u32 = 5120;
const DEFAULT_BASE_IS_MOOF: u32 = 0x02_0000;
const TRUN_DATA_OFFSET_DURATION_SIZE: u32 = 0x301;
const TFDT_VERSION_1: u32 = 0x0100_0000;
const FAR_FUTURE_TFDT: u64 = (1 << 46) * 1000;
const INIT_SEGMENT_LEN: usize = 774;

/// One `moof` with one `traf` holding one `trun` of one sample.
fn single_sample_moof(sequence: u32, tfdt: Option<u64>, data_offset: i32) -> Vec<u8> {
    let mfhd = plain_box(
        b"mfhd",
        &[0u32.to_be_bytes(), sequence.to_be_bytes()].concat(),
    );
    let tfhd = plain_box(
        b"tfhd",
        &[
            DEFAULT_BASE_IS_MOOF.to_be_bytes(),
            FRAGMENT_TRACK.to_be_bytes(),
        ]
        .concat(),
    );
    let tfdt = tfdt.map(|time| {
        plain_box(
            b"tfdt",
            &[
                TFDT_VERSION_1.to_be_bytes().to_vec(),
                time.to_be_bytes().to_vec(),
            ]
            .concat(),
        )
    });
    let trun = plain_box(
        b"trun",
        &[
            TRUN_DATA_OFFSET_DURATION_SIZE.to_be_bytes(),
            1u32.to_be_bytes(),
            data_offset.to_be_bytes(),
            FRAGMENT_SAMPLE_DURATION.to_be_bytes(),
            FRAGMENT_SAMPLE_BYTES.to_be_bytes(),
        ]
        .concat(),
    );
    let traf = plain_box(b"traf", &[tfhd, tfdt.unwrap_or_default(), trun].concat());
    plain_box(b"moof", &[mfhd, traf].concat())
}

/// An init segment, three `moof` ahead of one shared `mdat` (the second states
/// a `tfdt` far in the future, the third none), then a fourth `moof` with its
/// own `mdat`.
fn moofs_ahead_of_a_shared_mdat() -> Vec<u8> {
    let init = fuzz_regression("regress-4704-moofs-queued-ahead-of-a-shared-mdat");
    let mut out = init[..INIT_SEGMENT_LEN].to_vec();
    let times = [Some(0), Some(FAR_FUTURE_TFDT), None];
    let lengths: Vec<usize> = times
        .iter()
        .map(|time| single_sample_moof(0, *time, 0).len())
        .collect();
    let payload = INIT_SEGMENT_LEN + lengths.iter().sum::<usize>() + 8;
    let mut at = INIT_SEGMENT_LEN;
    for (index, time) in times.iter().enumerate() {
        let offset = payload + index * FRAGMENT_SAMPLE_BYTES as usize - at;
        let sequence = u32::try_from(index + 1).expect("sequence");
        out.extend(single_sample_moof(
            sequence,
            *time,
            i32::try_from(offset).expect("offset"),
        ));
        at += lengths[index];
    }
    out.extend(plain_box(b"mdat", &[0xA5; 12]));
    let last = single_sample_moof(4, None, 0).len();
    out.extend(single_sample_moof(
        4,
        None,
        i32::try_from(last + 8).expect("offset"),
    ));
    out.extend(plain_box(b"mdat", &[0xA5; 4]));
    out
}

/// `isobmff_whole_file` finding: a fragment without a `tfdt` after one with a
/// far-future `tfdt` read as 70368744177664000 in the source and as 10240 in
/// the rewrite, because the `moof` that stated the far-future time was never
/// delivered while the track's clock had moved to it.
#[test]
fn a_far_future_tfdt_in_a_queued_moof_is_delivered_and_rewritten() {
    let source = moofs_ahead_of_a_shared_mdat();
    let run = drive(&source);
    let times: Vec<u64> = run
        .samples
        .iter()
        .map(|sample| sample.decode_time)
        .collect();
    let step = u64::from(FRAGMENT_SAMPLE_DURATION);
    assert_eq!(
        times,
        vec![
            0,
            FAR_FUTURE_TFDT,
            FAR_FUTURE_TFDT + step,
            FAR_FUTURE_TFDT + 2 * step
        ]
    );
    assert_bytes_rewrite_keeps_every_sample("far-future-tfdt", &source);
}

/// Every moof ahead of a shared `mdat` is finished when a second `mdat` fills
/// the per-fragment range allowance; each fragment's samples are still
/// delivered, in order.
#[test]
fn fragments_finished_together_by_the_mdat_range_allowance_all_deliver() {
    let mut source = moofs_ahead_of_a_shared_mdat();
    let cut =
        source.len() - single_sample_moof(4, None, 0).len() - (8 + FRAGMENT_SAMPLE_BYTES as usize);
    source.truncate(cut);
    source.extend(plain_box(b"mdat", &[0xA5; 4]));
    let length = u64::try_from(source.len()).expect("length");
    let mut reader = Reader::new(
        ReaderConfig::new(
            test_harness::isobmff_limits()
                .with_max_carried_box_bytes(length)
                .with_max_mdat_ranges_per_fragment(1),
        )
        .with_total_len(Some(length))
        .with_order(SampleOrder::File),
    );
    let mut indices = Vec::new();
    loop {
        match reader.step().expect("reader step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end"))
                    .expect("end")
                    .min(source.len());
                reader
                    .supply(range.offset(), &source[start..end])
                    .expect("supply");
            }
            Step::Sample(sample) => indices.push(sample.index),
            Step::Done => break,
            _ => {}
        }
    }
    assert_eq!(indices, vec![0, 1, 2]);
}

/// `isobmff_whole_file` input: a hybrid movie whose `moov` follows its
/// fragments, so the reader delivers the `moov` table samples after the last
/// fragment's step. They belong to no fragment, and the rewrite must not hand
/// them to the last one.
#[test]
fn table_samples_read_after_the_last_fragment_belong_to_no_fragment() {
    let name = "regress-4704-hybrid-table-samples-after-the-last-fragment";
    let source = fuzz_regression(name);
    let run = drive(&source);
    assert!(is_hybrid(&run), "the input is a hybrid movie");
    let delivered: usize = run.fragments.iter().map(|f| f.samples.len()).sum();
    let table: u32 = run
        .plan
        .tracks()
        .iter()
        .map(|track| track.tables.sample_count)
        .sum();
    assert_eq!(delivered + table as usize, run.samples.len());
    assert_rewrite_keeps_every_sample(name);
}

/// `isobmff_whole_file` input: a progressive movie whose first track holds no
/// chunk, so the chunks the interleave merges belong to a track index that is
/// not 0. The merge indexed its cursors by that index and ran past them.
#[test]
fn a_track_after_one_with_no_chunks_is_interleaved() {
    assert_rewrite_keeps_every_sample("regress-4704-interleave-of-a-track-after-an-empty-one");
}

/// One `moof` whose only `traf` states a `tfdt` and holds no run.
fn empty_traf_moof(sequence: u32, tfdt: u64) -> Vec<u8> {
    let mfhd = plain_box(
        b"mfhd",
        &[0u32.to_be_bytes(), sequence.to_be_bytes()].concat(),
    );
    let tfhd = plain_box(
        b"tfhd",
        &[
            DEFAULT_BASE_IS_MOOF.to_be_bytes(),
            FRAGMENT_TRACK.to_be_bytes(),
        ]
        .concat(),
    );
    let tfdt = plain_box(
        b"tfdt",
        &[
            TFDT_VERSION_1.to_be_bytes().to_vec(),
            tfdt.to_be_bytes().to_vec(),
        ]
        .concat(),
    );
    let traf = plain_box(b"traf", &[tfhd, tfdt].concat());
    plain_box(b"moof", &[mfhd, traf].concat())
}

/// `isobmff_whole_file` finding: a `traf` with no sample states a `tfdt`, and the
/// next fragment, with none, continues from it. The rewrite wrote 0 for the empty
/// `traf`, so the fragment after it moved back in time.
#[test]
fn the_tfdt_of_a_traf_with_no_sample_survives_the_rewrite() {
    let init = fuzz_regression("regress-4704-moofs-queued-ahead-of-a-shared-mdat");
    let mut source = init[..INIT_SEGMENT_LEN].to_vec();
    let first = single_sample_moof(1, Some(0), 0).len();
    source.extend(single_sample_moof(
        1,
        Some(0),
        i32::try_from(first + 8).expect("offset"),
    ));
    source.extend(plain_box(b"mdat", &[0xA5; 4]));
    source.extend(empty_traf_moof(2, FAR_FUTURE_TFDT));
    let last = single_sample_moof(3, None, 0).len();
    source.extend(single_sample_moof(
        3,
        None,
        i32::try_from(last + 8).expect("offset"),
    ));
    source.extend(plain_box(b"mdat", &[0xA5; 4]));
    let run = drive(&source);
    let times: Vec<u64> = run
        .samples
        .iter()
        .map(|sample| sample.decode_time)
        .collect();
    assert_eq!(times, vec![0, FAR_FUTURE_TFDT]);
    assert_bytes_rewrite_keeps_every_sample("empty-traf-tfdt", &source);
}

/// `isobmff_whole_file` input: a hybrid fragment whose recorded `trun`
/// declares 25 samples while the walk delivered none. The rewrite must not
/// panic on the layout mismatch.
#[test]
fn an_empty_recorded_run_is_skipped_instead_of_mismatching() {
    let source = fuzz_regression("regress-4704-empty-trun-layout");
    let run = drive(&source);
    let written = rebuild(&source, &run);
    let read_back = drive(&written);
    assert_eq!(
        sample_map(&written, &read_back).len(),
        sample_map(&source, &run).len(),
        "the rewrite keeps every delivered sample"
    );
}

/// `isobmff_whole_file` crash-9b4990ff: two `stco` entries of one track name the
/// same offset, so a short sample and a longer one start at the same byte. The
/// short one is pushed first; the longer one must still land whole, not be
/// skipped as a sample already written at that offset.
#[test]
fn whole_file_crash_9b4990ff_aliased_chunks_of_different_lengths_rewrite_whole() {
    let source = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_whole_file/crash-9b4990ff298bdf1eece7caa39bb1d205b6f86a45",
    );
    let run = drive(&source);
    let short = run
        .samples
        .iter()
        .find(|sample| sample.track.value() == 1 && sample.index == 13)
        .expect("sample 13");
    let long = run
        .samples
        .iter()
        .find(|sample| sample.track.value() == 1 && sample.index == 14)
        .expect("sample 14");
    assert_eq!(short.offset, long.offset, "the two samples alias");
    assert!(short.size < long.size, "the first pushed is the shorter");
    let written = rebuild(&source, &run);
    let read_back = drive(&written);
    assert_eq!(sample_map(&written, &read_back), sample_map(&source, &run));
}

/// The same aliased input rewritten to an append-only sink: an alias whose bytes
/// were already written still advances the file-order cursor, and every sample
/// must reach the sink before `finish` returns.
#[test]
fn aliased_chunks_rewrite_whole_to_an_append_only_sink() {
    let source = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_whole_file/crash-9b4990ff298bdf1eece7caa39bb1d205b6f86a45",
    );
    let run = drive(&source);
    let total = u64::try_from(source.len()).expect("source length");
    let seekable = rebuild_progressive(&source, &run);
    let append_only = rebuild_progressive_with_sink(
        &source,
        &run,
        Sink::AppendOnly {
            reorder_bytes: total,
        },
    );
    let difference = append_only
        .iter()
        .zip(&seekable)
        .position(|(append_only, seekable)| append_only != seekable)
        .unwrap_or(append_only.len().min(seekable.len()));
    assert_eq!(
        (difference, append_only.len()),
        (seekable.len(), seekable.len()),
        "the append-only sink writes the same file as a seekable one"
    );
    assert_eq!(
        sample_map(&append_only, &drive(&append_only)),
        sample_map(&source, &run),
        "the append-only rewrite keeps every delivered sample"
    );
}
