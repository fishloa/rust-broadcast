//! Differential evidence for #4924: a forward-only MP4 demuxer delivers the
//! samples a seekable read of the same bytes delivers, however the input is
//! chunked, with or without a declared length and a read window, and without
//! consulting its advisory demand hint.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use broadcast_core::stage::{Instant, Stage};
use core::num::NonZeroUsize;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input, drive_slice};
use transmux::{DemuxEvent, Error};

const EXTENSIONS: &[&str] = &["mp4", "m4s", "mov"];
const CHUNKS: &[usize] = &[1000, 64 * 1024];
const WINDOW: usize = 1024 * 1024;
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x100_0000_01b3;

/// Per track, in that track's order: the sample count and a digest over
/// every sample's timing and bytes. Tracks are compared apart because a
/// forward-only read hands samples out in file order and a seekable one in
/// decode order.
type Outcome = BTreeMap<u32, (usize, u64)>;

#[derive(Default)]
struct Fold(Outcome);

impl Fold {
    fn mix(digest: &mut u64, value: u64) {
        *digest ^= value;
        *digest = digest.wrapping_mul(FNV_PRIME);
    }

    fn event(&mut self, event: DemuxEvent) {
        let DemuxEvent::Sample {
            track_id, sample, ..
        } = event
        else {
            return;
        };
        let (count, digest) = self.0.entry(track_id.value()).or_insert((0, FNV_OFFSET));
        *count += 1;
        for byte in format!("{:?}", sample.timing).bytes() {
            Self::mix(digest, u64::from(byte));
        }
        Self::mix(
            digest,
            u64::try_from(sample.data.len()).expect("length fits"),
        );
        for byte in &sample.data {
            Self::mix(digest, u64::from(*byte));
        }
    }
}

fn samples(outcome: &Outcome) -> usize {
    outcome.values().map(|(count, _)| count).sum()
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| EXTENSIONS.contains(&ext))
        {
            out.push(path);
        }
    }
}

fn fixtures() -> Vec<PathBuf> {
    let mut files = Vec::new();
    walk(&test_fixtures::root(), &mut files);
    if let Some(private) = test_fixtures::private_root() {
        walk(&private, &mut files);
    }
    files.sort();
    files
}

fn config(total_len: Option<u64>, window: Option<NonZeroUsize>) -> Mp4DemuxConfig {
    Mp4DemuxConfig::new(test_harness::isobmff_limits())
        .with_total_len(total_len)
        .with_read_window(window)
}

fn seekable(bytes: &[u8]) -> Result<Outcome, String> {
    let total_len = u64::try_from(bytes.len()).expect("length fits");
    let mut demux = Mp4Demux::seekable(config(Some(total_len), None));
    let mut fold = Fold::default();
    let outer: Result<_, core::convert::Infallible> = drive_slice(&mut demux, bytes, |_, event| {
        fold.event(event);
        Ok(())
    });
    match outer {
        Ok(Ok(())) => Ok(fold.0),
        Ok(Err(err)) => Err(err.to_string()),
        Err(never) => match never {},
    }
}

fn sequential(
    bytes: &[u8],
    chunk: usize,
    total_len: Option<u64>,
    window: Option<NonZeroUsize>,
) -> Result<Outcome, Error> {
    let mut demux = Mp4Demux::sequential(config(total_len, window));
    let mut fold = Fold::default();
    for piece in bytes.chunks(chunk.max(1)) {
        demux.feed(Mp4Input::Next(piece), Instant::ZERO)?;
        while let Some(event) = demux.poll() {
            fold.event(event);
        }
    }
    demux.finish()?;
    while let Some(event) = demux.poll() {
        fold.event(event);
    }
    Ok(fold.0)
}

/// The one refusal a forward-only read owes no seekable read: the track
/// table comes after the media it describes, so the media has gone by.
fn moov_after_mdat(err: &Error) -> bool {
    matches!(
        err,
        Error::UnsupportedFeature("moov after mdat over a forward-only source")
    )
}

/// Every sequential configuration of `bytes` against the seekable read: the
/// same samples, or, in every configuration alike, the moov-after-mdat
/// refusal. Returns the configurations that delivered samples.
fn compare(name: &str, bytes: &[u8]) -> usize {
    let Ok(expected) = seekable(bytes) else {
        return 0;
    };
    if samples(&expected) == 0 {
        return 0;
    }
    let total = u64::try_from(bytes.len()).expect("length fits");
    let window = NonZeroUsize::new(WINDOW);
    let refused = sequential(bytes, bytes.len(), Some(total), None)
        .as_ref()
        .is_err_and(moov_after_mdat);
    let mut compared = 0;
    for chunk in CHUNKS.iter().copied().chain([bytes.len()]) {
        for total_len in [Some(total), None] {
            for read_window in [None, window] {
                let at = format!(
                    "{name}: chunk {chunk}, total_len {total_len:?}, window {read_window:?}"
                );
                match sequential(bytes, chunk, total_len, read_window) {
                    Ok(got) => {
                        assert!(!refused, "{at}: read what a whole feed refused");
                        assert_eq!(got, expected, "{at}");
                        compared += 1;
                    }
                    Err(err) => assert!(refused && moov_after_mdat(&err), "{at}: {err}"),
                }
            }
        }
    }
    compared
}

#[test]
fn sequential_mp4_matches_the_seekable_read_on_every_fixture() {
    let files = fixtures();
    assert!(!files.is_empty(), "no MP4 fixtures reachable");
    let mut compared = 0usize;
    for path in files {
        let bytes = std::fs::read(&path).expect("fixture reads");
        compared += compare(&path.display().to_string(), &bytes);
    }
    eprintln!("{compared} fixture comparisons");
    assert!(compared > 100, "only {compared} fixture comparisons ran");
}

fn find_box(bytes: &[u8], start: usize, end: usize, path: &[&[u8; 4]]) -> Vec<(usize, usize)> {
    const HEADER: usize = 8;
    let mut found = Vec::new();
    let mut at = start;
    while at + HEADER <= end {
        let size = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4 bytes")) as usize;
        if size < HEADER || at + size > end {
            break;
        }
        if &bytes[at + 4..at + HEADER] == path[0] {
            if path.len() == 1 {
                found.push((at + HEADER, at + size));
            } else {
                found.extend(find_box(bytes, at + HEADER, at + size, &path[1..]));
            }
        }
        at += size;
    }
    found
}

/// `h264-aac-prog.mp4` with its video track's `stco` rewritten: chunk 1 and
/// the last chunk both start at chunk 0's offset. ISO/IEC 14496-12:2026 places no
/// order or uniqueness on chunk offsets, so every sample still lies in the
/// file, some of them read twice and some far behind the read position.
fn overlapping_chunks() -> Vec<u8> {
    const FULLBOX: usize = 4;
    const COUNT: usize = 4;
    const ENTRY: usize = 4;
    let mut bytes = test_fixtures::read("mp4/h264-aac-prog.mp4");
    let stco = find_box(
        &bytes,
        0,
        bytes.len(),
        &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
    );
    let (body, _) = stco[0];
    let entries = body + FULLBOX + COUNT;
    let count = u32::from_be_bytes(bytes[body + FULLBOX..entries].try_into().expect("4 bytes"));
    assert!(count > 2, "video track has {count} chunks");
    let first: [u8; ENTRY] = bytes[entries..entries + ENTRY].try_into().expect("4 bytes");
    let last = entries + (count as usize - 1) * ENTRY;
    bytes[entries + ENTRY..entries + 2 * ENTRY].copy_from_slice(&first);
    bytes[last..last + ENTRY].copy_from_slice(&first);
    bytes
}

#[test]
fn chunks_sharing_and_reaching_back_to_earlier_bytes_are_read_forward_only() {
    let bytes = overlapping_chunks();
    let expected = seekable(&bytes).expect("seekable read");
    assert!(samples(&expected) > 0);
    let compared = compare("overlapping chunks", &bytes);
    assert_eq!(compared, (CHUNKS.len() + 1) * 4);
}
