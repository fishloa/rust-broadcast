#![no_main]

//! Whole-file read-write-read: the input is a file image, not a box.
//!
//! A strict read that reaches [`Step::Done`] with every sample inside the input
//! is rewritten through the writer and read back. The rewrite must describe the
//! same tracks, the same sample descriptors and the same sample bytes; the
//! write path is the one place an arbitrary input reaches the *output* code, so
//! this is where a reader/writer disagreement (a size the writer trusts that
//! the reader derived differently) would land.

#[path = "../support/isobmff_limits.rs"]
mod isobmff_limits;

use std::collections::BTreeMap;

use broadcast_core::ids::TrackId;
use broadcast_core::range::ByteRange;
use isobmff::frag_layout::{FragmentIndex, FragmentLayout};
use isobmff::plan::OwnedPlan;
use isobmff::sample_table::SampleRef;
use isobmff::writer::{
    FileType, FragmentedWriter, Interleave, Layout, MovieHeader, ProgressiveWriter, SampleEntry,
    SampleMeta, Sink, TrackSetup, Write, Writer,
};
use isobmff::{Limits, Reader, ReaderConfig, SampleOrder, Step, TrackInfo};
use libfuzzer_sys::fuzz_target;

/// A hostile input cannot describe more steps than this.
const MAX_STEPS: usize = 1 << 16;
/// The rewrite is materialised whole to read it back; refuse anything larger.
const MAX_FILE_BYTES: u64 = 8 << 20;

fn fuzz_limits() -> Limits {
    isobmff_limits::base()
        .with_max_depth(8)
        .with_max_moov_bytes(1 << 20)
        .with_max_samples_per_track(1 << 12)
        .with_max_sample_bytes(1 << 16)
        .with_max_fragment_bytes(1 << 20)
        .with_max_metadata_item_bytes(1 << 16)
}

struct Run {
    tracks: Vec<TrackInfo>,
    samples: Vec<SampleRef>,
    fragments: Vec<Fragment>,
    index: FragmentIndex,
    plan: OwnedPlan,
}

/// One fragment as the reader reported it: its sequence number, the layout it
/// states, and its samples.
struct Fragment {
    sequence_number: u32,
    layout: FragmentLayout,
    samples: Vec<SampleRef>,
}

fn drive(data: &[u8]) -> Option<Run> {
    // A rewrite is exact only for what was read cleanly: the tolerant reader
    // deliberately drops what a damaged table cannot address, and a plan built
    // from those tables would describe samples the read never delivered.
    let mut reader = Reader::new(
        ReaderConfig::new(isobmff_limits::base())
            .with_total_len(Some(data.len() as u64))
            .with_order(SampleOrder::File)
            .with_mode(isobmff::Mode::Strict)
            .with_limits(fuzz_limits().with_max_carried_box_bytes(data.len() as u64)),
    );
    let mut tracks = Vec::new();
    let mut samples: Vec<SampleRef> = Vec::new();
    let mut fragments: Vec<Fragment> = Vec::new();
    for _ in 0..MAX_STEPS {
        match reader.step().ok()? {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).ok()?;
                let end = usize::try_from(range.end().expect("range end"))
                    .ok()?
                    .min(data.len());
                reader.supply(range.offset(), data.get(start..end)?).ok()?;
            }
            Step::Tracks(step_tracks) => tracks = step_tracks.to_vec(),
            Step::Fragment(info) => fragments.push(Fragment {
                sequence_number: info.sequence_number,
                layout: (*info.layout).clone(),
                samples: Vec::new(),
            }),
            Step::Sample(sample) => {
                let end = sample.offset.checked_add(u64::from(sample.size))?;
                if end > data.len() as u64 {
                    return None;
                }
                if let Some(fragment) = fragments.last_mut() {
                    fragment.samples.push(sample.clone());
                }
                samples.push(sample);
            }
            Step::Done => {
                let index = reader.fragment_index().clone();
                let plan = reader.plan()?.to_owned_plan(&isobmff_limits::base()).ok()?;
                for fragment in &mut fragments {
                    fragment.samples.retain(|sample| {
                        plan.track(sample.track)
                            .is_none_or(|track| sample.index >= track.tables.sample_count)
                    });
                }
                return Some(Run {
                    tracks,
                    samples,
                    fragments,
                    index,
                    plan,
                });
            }
            _ => {}
        }
    }
    None
}

fn sample_bytes<'a>(data: &'a [u8], sample: &SampleRef) -> &'a [u8] {
    let start = usize::try_from(sample.offset).expect("a sample inside the input");
    let end = start + usize::try_from(sample.size).expect("a sample inside the input");
    data.get(start..end).expect("a sample inside the input")
}

fn place(out: &mut [u8], write: &Write<'_>) {
    let start = usize::try_from(write.offset).expect("a write inside the file");
    let end = start + write.bytes.len();
    out.get_mut(start..end)
        .expect("the writer places every byte inside the file it sized")
        .copy_from_slice(&write.bytes);
}

fn file_type(data: &[u8]) -> FileType {
    let Some(ftyp) = isobmff::box_types::find_box(data, b"ftyp") else {
        return FileType::fragmented();
    };
    match isobmff::segments::FileTypeBox::parse_box(ftyp) {
        Ok(ftyp) => FileType {
            major_brand: ftyp.major_brand,
            minor_version: ftyp.minor_version,
            compatible_brands: ftyp.compatible_brands.clone(),
            emit_ftyp: true,
        },
        Err(_) => FileType::fragmented(),
    }
}

/// A refusal the rewrite is skipped for: the caller's own size bounds, a
/// movie with no track, or a timeline the writer cannot state. Every other
/// failure of the write path is a defect and stops the run.
enum Refusal {
    SizeLimit,
    NoTracks,
    BadTimeline,
}

type Rewrite<T> = Result<T, Refusal>;

fn judged<T>(result: Result<T, isobmff::Error>, what: &str) -> Rewrite<T> {
    match result {
        Ok(value) => Ok(value),
        Err(isobmff::Error::LimitExceeded(_) | isobmff::Error::FragmentTooLarge { .. }) => {
            Err(Refusal::SizeLimit)
        }
        Err(isobmff::Error::TimeOverflow { .. }) => Err(Refusal::BadTimeline),
        Err(err) => panic!("{what}: {err:?}"),
    }
}

fn within_size(len: u64) -> Rewrite<usize> {
    if len > MAX_FILE_BYTES {
        return Err(Refusal::SizeLimit);
    }
    usize::try_from(len).map_err(|_| Refusal::SizeLimit)
}

fn rewrite(data: &[u8], run: &Run) -> Rewrite<Vec<u8>> {
    if run.plan.tracks().is_empty() {
        return Err(Refusal::NoTracks);
    }
    if run.fragments.is_empty() {
        rewrite_progressive(data, run)
    } else if run
        .plan
        .tracks()
        .iter()
        .any(|track| track.tables.sample_count > 0)
    {
        rewrite_hybrid(data, run)
    } else {
        rewrite_fragmented(data, run)
    }
}

/// Whether a sample entry carries a QuickTime form whose serialisers this
/// target exercises.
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

/// The plan with every QuickTime `stsd` entry rebuilt from its typed parse.
fn typed_plan(run: &Run) -> OwnedPlan {
    let mut tracks = run.plan.tracks().to_vec();
    assert_eq!(
        tracks.len(),
        run.tracks.len(),
        "the plan and the reader disagree on the track count"
    );
    for (track, info) in tracks.iter_mut().zip(&run.tracks) {
        assert_eq!(
            track.entries.len(),
            info.entries.len(),
            "the plan and the reader disagree on the entry count"
        );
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

fn range_bytes(data: &[u8], range: ByteRange) -> &[u8] {
    let start = usize::try_from(range.offset()).expect("a range inside the input");
    let len = usize::try_from(range.len()).expect("a range inside the input");
    data.get(start..start + len)
        .expect("a carried range lies inside the input")
}

fn rewrite_progressive(data: &[u8], run: &Run) -> Rewrite<Vec<u8>> {
    progressive_part(data, run).map(|(_, out)| out)
}

/// The progressive writer and the bytes it placed: the whole file for a
/// progressive movie, the part before the fragments for a hybrid one. The
/// samples it takes are the ones the `moov` tables describe.
fn progressive_part(data: &[u8], run: &Run) -> Rewrite<(ProgressiveWriter, Vec<u8>)> {
    let plan = typed_plan(run);
    let shell = plan
        .shell()
        .expect("a plan read from a file carries a shell");
    let layout = Layout::new(true, Interleave::AsPlanned, Sink::Seekable);
    let layout = if run.fragments.is_empty() {
        layout
    } else {
        layout.with_fragments_following()
    };
    let lead = shell.media_lead.map(|range| range_bytes(data, range));
    let leading = shell.leading_mdats.map(|range| range_bytes(data, range));
    let layout = layout
        .with_media_lead(lead.map_or(0, |bytes| bytes.len() as u64))
        .with_leading_mdats(leading.map_or(0, |bytes| bytes.len() as u64));
    let timescale = shell
        .mvhd
        .timescale
        .expect("a strict read refuses a zero movie timescale");
    let header = MovieHeader::with_times(
        timescale,
        shell.mvhd.creation_time,
        shell.mvhd.modification_time,
    );
    let mut writer = judged(
        Writer::progressive(plan.clone(), layout, file_type(data), header, fuzz_limits()),
        "the progressive writer refuses a plan it read",
    )?;
    let mut out = vec![0u8; within_size(writer.file_len())?];
    for write in writer.header() {
        place(&mut out, &write);
    }
    if let Some(lead) = lead {
        place(
            &mut out,
            &judged(writer.media_lead(lead), "the media lead")?,
        );
    }
    if let Some(leading) = leading {
        place(
            &mut out,
            &judged(writer.leading_mdats(leading), "the leading mdat boxes")?,
        );
    }
    for sample in run.samples.iter().filter(|sample| {
        plan.track(sample.track)
            .is_some_and(|track| sample.index < track.tables.sample_count)
    }) {
        let bytes = sample_bytes(data, sample);
        for write in judged(
            writer.push(sample.track, sample.index, bytes),
            "pushing a sample the reader delivered",
        )? {
            place(&mut out, &write);
        }
    }
    for write in judged(writer.finish(), "finishing the progressive file")? {
        place(&mut out, &write);
    }
    Ok((writer, out))
}

fn rewrite_hybrid(data: &[u8], run: &Run) -> Rewrite<Vec<u8>> {
    let (progressive, mut out) = progressive_part(data, run)?;
    let mut writer = judged(
        Writer::fragments_after(&progressive, fuzz_limits()),
        "continuing a hybrid movie with its fragments",
    )?;
    writer.set_index_layout(run.index.clone(), run.fragments.len());
    write_fragments(data, run, &mut writer, &mut out)?;
    Ok(out)
}

fn rewrite_fragmented(data: &[u8], run: &Run) -> Rewrite<Vec<u8>> {
    let plan = typed_plan(run);
    let shell = plan
        .shell()
        .expect("a plan read from a file carries a shell")
        .clone();
    let setups: Vec<TrackSetup> = plan
        .tracks()
        .iter()
        .map(|track| track.setup.clone())
        .collect();
    let timescale = shell
        .mvhd
        .timescale
        .expect("a strict read refuses a zero movie timescale");
    let mut writer = judged(
        Writer::fragmented(setups, timescale, fuzz_limits()),
        "the fragmented writer refuses a plan it read",
    )?;
    writer.set_file_type(file_type(data));
    writer.set_movie_shell(shell);
    let init = judged(writer.init(), "the init segment")?;
    within_size(init.len() as u64)?;
    writer.set_index_layout(run.index.clone(), run.fragments.len());
    writer.set_position(init.len() as u64);
    let mut out = init;
    write_fragments(data, run, &mut writer, &mut out)?;
    Ok(out)
}

/// Every fragment of `run` through `writer`, then its trailer.
fn write_fragments(
    data: &[u8],
    run: &Run,
    writer: &mut FragmentedWriter,
    out: &mut Vec<u8>,
) -> Rewrite<()> {
    for fragment in &run.fragments {
        writer.set_sequence_number(fragment.sequence_number);
        writer.set_fragment_layout(fragment.layout.clone());
        let mut samples: Vec<&SampleRef> = fragment.samples.iter().collect();
        samples.sort_by_key(|sample| (sample.track.value(), sample.index));
        let mut based: Vec<TrackId> = Vec::new();
        for sample in &samples {
            if !based.contains(&sample.track) {
                based.push(sample.track);
                judged(
                    writer.set_base_decode_time(sample.track, sample.decode_time),
                    "the base decode time of a fragment track",
                )?;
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
                judged(
                    writer.set_base_decode_time(track.track_id, base),
                    "the base decode time of a traf with no sample",
                )?;
            }
        }
        for sample in samples {
            judged(
                writer.push(
                    sample.track,
                    SampleMeta {
                        duration: sample.duration,
                        composition_offset: sample.composition_offset,
                        sync: sample.sync,
                        aux: sample.aux.clone(),
                        description_index: sample.description_index,
                    },
                    sample_bytes(data, sample),
                ),
                "pushing a fragment sample the reader delivered",
            )?;
        }
        let Some(fragment) = judged(writer.flush(), "flushing a fragment")? else {
            continue;
        };
        out.extend_from_slice(&fragment.bytes);
        within_size(out.len() as u64)?;
    }
    out.extend_from_slice(&judged(writer.trailer(), "the trailer")?);
    Ok(())
}

/// The track facts that live on the wire. `typed` and `registered` are two
/// *parses* of an entry's carried bytes (one of which a malformed `stsd` can
/// suppress), so they are derived data: the assertion compares the four-CC and
/// the bytes, which is what the rewrite has to preserve.
fn wire_tracks(mut tracks: Vec<TrackInfo>) -> Vec<TrackInfo> {
    for track in &mut tracks {
        for entry in &mut track.entries {
            entry.typed = None;
            entry.registered = None;
        }
    }
    tracks
}

fn descriptors(data: &[u8], run: &Run) -> BTreeMap<(u32, u32), (SampleRef, Vec<u8>)> {
    run.samples
        .iter()
        .map(|sample| {
            let mut keyed = sample.clone();
            keyed.offset = 0;
            (
                (sample.track.value(), sample.index),
                (keyed, sample_bytes(data, sample).to_vec()),
            )
        })
        .collect()
}

fuzz_target!(|data: &[u8]| {
    let Some(source) = drive(data) else {
        return;
    };
    let Ok(rewritten) = rewrite(data, &source) else {
        return;
    };
    let Some(read_back) = drive(&rewritten) else {
        panic!("the writer's output does not read back");
    };
    assert_eq!(
        wire_tracks(read_back.tracks.clone()),
        wire_tracks(source.tracks.clone()),
        "the rewrite describes different tracks"
    );
    let want = descriptors(data, &source);
    let got = descriptors(&rewritten, &read_back);
    assert_eq!(
        got.len(),
        want.len(),
        "the rewrite describes a different sample count"
    );
    for (key, expected) in &want {
        let actual = got
            .get(key)
            .unwrap_or_else(|| panic!("the rewrite has no sample {key:?}"));
        assert_eq!(
            actual, expected,
            "the rewrite describes sample {key:?} differently"
        );
    }
});
