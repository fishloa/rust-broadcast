//! Differential evidence for #4924: a forward-only MP4 demuxer fed in fixed
//! chunks delivers exactly the samples a whole-buffer feed delivers, without
//! consulting its advisory demand hint.

use std::path::{Path, PathBuf};

use broadcast_core::stage::{Instant, Stage};
use transmux::DemuxEvent;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};

const EXTENSIONS: &[&str] = &["mp4", "m4s", "mov"];
const CHUNKS: &[usize] = &[1000, 64 * 1024];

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

fn run(bytes: &[u8], chunk: usize) -> Option<(usize, u64)> {
    let total_len = u64::try_from(bytes.len()).ok()?;
    let config = Mp4DemuxConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(total_len))
        .with_read_window(None);
    let mut demux = Mp4Demux::sequential(config);
    let mut count = 0usize;
    let mut digest = 0xcbf2_9ce4_8422_2325u64;
    let mut fold = |demux: &mut Mp4Demux| {
        while let Some(event) = demux.poll() {
            if let DemuxEvent::Sample { sample, .. } = event {
                count += 1;
                digest ^= u64::try_from(sample.data.len()).unwrap_or(u64::MAX);
                digest = digest.wrapping_mul(0x100_0000_01b3);
                for byte in &sample.data {
                    digest ^= u64::from(*byte);
                    digest = digest.wrapping_mul(0x100_0000_01b3);
                }
            }
        }
    };
    for piece in bytes.chunks(chunk) {
        if demux.feed(Mp4Input::Next(piece), Instant::ZERO).is_err() {
            return None;
        }
        fold(&mut demux);
    }
    demux.finish().ok()?;
    fold(&mut demux);
    Some((count, digest))
}

#[test]
fn chunked_sequential_mp4_matches_whole_buffer_on_every_fixture() {
    let files = fixtures();
    assert!(!files.is_empty(), "no MP4 fixtures reachable");
    let mut compared = 0usize;
    for path in files {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Some(whole) = run(&bytes, bytes.len().max(1)) else {
            continue;
        };
        if whole.0 == 0 {
            continue;
        }
        for &chunk in CHUNKS {
            let Some(chunked) = run(&bytes, chunk) else {
                continue;
            };
            assert_eq!(
                chunked,
                whole,
                "{} chunk {chunk}: {chunked:?} != {whole:?}",
                path.display()
            );
            compared += 1;
        }
    }
    assert!(compared > 100, "only {compared} fixture comparisons ran");
}
