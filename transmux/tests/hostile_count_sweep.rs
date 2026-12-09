//! Hostile-count sweep over the committed MP4 fixtures (#1130).
//!
//! For every ISO-BMFF box in every committed `.mp4`/`.m4s` fixture, overwrite
//! each 4-byte word in the 16 bytes after the box's fourcc (the FullBox
//! version/flags, `entry_count`, `sample_count`, `data_offset` ... region)
//! with an inflated value, and demux the result through `Mp4Demux` and
//! `Mp4Demux`. Each parse runs under a per-thread live-byte cap, so a
//! declared count that reaches the allocator as `count * size_of::<Entry>()`
//! aborts the test binary instead of passing silently.
//!
//! This is the sweep that found the zero-width `trun` hole (a 20-byte `trun`
//! declaring `0x1000_0000` samples asked for a 10 GB `Vec` out of
//! `ll-chunked.mp4`; see `trun_zero_width_alloc_bound.rs` for the pinned
//! repro). It checks nothing about the *result* — only that no hostile count
//! turns into an unbounded allocation or loop. Shards are assigned per work
//! item (file, offset, pattern), interleaving every fixture across all shards.

use std::path::{Path, PathBuf};

use test_alloc::ThreadCapped;

/// 128 MiB live bytes per thread: far above anything these <= 100 KB inputs
/// legitimately need, far below what an inflated count asks for.
#[global_allocator]
static ALLOC: ThreadCapped<{ 128 << 20 }> = ThreadCapped::new();

const INFLATED: [[u8; 4]; 2] = [[0xFF, 0xFF, 0xFF, 0xFF], [0x10, 0x00, 0x00, 0x00]];
/// Bytes after each fourcc whose 4-byte words are overwritten.
const REGION: usize = 16;
/// Skip fixtures larger than this (keeps the debug-build runtime low).
const MAX_FIXTURE_LEN: u64 = 100_000;
/// In a PR run a fixture larger than this sweeps only every
/// [`LARGE_FIXTURE_STRIDE`]th box (the small fixtures, where nearly all the
/// distinct box types live, are swept in full); `RUST_BROADCAST_SOAK` sweeps
/// every box of every fixture.
const FULL_SWEEP_LEN: usize = 30_000;
const LARGE_FIXTURE_STRIDE: usize = 4;
const SHARDS: usize = 8;

#[derive(Clone, Copy)]
struct WorkItem {
    file: usize,
    at: usize,
    pattern: [u8; 4],
}

fn box_stride(len: usize) -> usize {
    if len > FULL_SWEEP_LEN && std::env::var_os("RUST_BROADCAST_SOAK").is_none() {
        LARGE_FIXTURE_STRIDE
    } else {
        1
    }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|x| x == "mp4" || x == "m4s")
            && std::fs::metadata(&p).is_ok_and(|m| m.len() <= MAX_FIXTURE_LEN)
        {
            out.push(p);
        }
    }
}

/// Offsets of the first byte after every plausible fourcc: a 4-byte ASCII
/// lowercase/digit word preceded by a plausible 32-bit box size.
fn after_fourcc(data: &[u8]) -> Vec<usize> {
    let mut v = Vec::new();
    for i in 4..data.len().saturating_sub(8) {
        let cc = &data[i..i + 4];
        let size =
            u32::from_be_bytes([data[i - 4], data[i - 3], data[i - 2], data[i - 1]]) as usize;
        if cc
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && cc[0].is_ascii_lowercase()
            && size >= 8
            && size <= data.len()
        {
            v.push(i + 4);
        }
    }
    v
}

fn build_work_items(files: &[PathBuf]) -> Vec<WorkItem> {
    let mut items = Vec::new();
    for (file, path) in files.iter().enumerate() {
        let data = std::fs::read(path).unwrap();
        for start in after_fourcc(&data)
            .into_iter()
            .step_by(box_stride(data.len()))
        {
            for word in (0..REGION).step_by(4) {
                let at = start + word;
                if at + 4 > data.len() {
                    break;
                }
                for pattern in INFLATED {
                    items.push(WorkItem { file, at, pattern });
                }
            }
        }
    }
    items
}

fn sweep_shard(shard: usize) {
    let root = test_fixtures::path("mp4");
    let mut files = Vec::new();
    collect(&root, &mut files);
    files.sort();
    assert!(files.len() >= 10, "only {} fixtures found", files.len());

    let items = build_work_items(&files);
    let mut data = Vec::new();
    let mut current = usize::MAX;
    let mut parses = 0usize;
    for item in items.into_iter().skip(shard).step_by(SHARDS) {
        if item.file != current {
            current = item.file;
            data = std::fs::read(&files[current]).unwrap();
        }
        let mut m = data.clone();
        m[item.at..item.at + 4].copy_from_slice(&item.pattern);
        let _ =
            test_harness::collect::media_from_mp4(&m, test_harness::collect::CollectMode::Seekable);
        let _ = test_harness::collect::media_from_mp4(
            &m,
            test_harness::collect::CollectMode::Sequential { chunk: 64 * 1024 },
        );
        parses += 1;
    }
    eprintln!("hostile_count_sweep shard {shard}: {parses} mutated parses");
    assert!(parses > 250, "shard {shard} ran only {parses} parses");
}

macro_rules! shard_tests {
    ($($name:ident => $n:expr),*) => {
        $(
            #[test]
            fn $name() {
                sweep_shard($n);
            }
        )*
    };
}

shard_tests!(
    inflated_counts_never_become_unbounded_allocations_shard_0 => 0,
    inflated_counts_never_become_unbounded_allocations_shard_1 => 1,
    inflated_counts_never_become_unbounded_allocations_shard_2 => 2,
    inflated_counts_never_become_unbounded_allocations_shard_3 => 3,
    inflated_counts_never_become_unbounded_allocations_shard_4 => 4,
    inflated_counts_never_become_unbounded_allocations_shard_5 => 5,
    inflated_counts_never_become_unbounded_allocations_shard_6 => 6,
    inflated_counts_never_become_unbounded_allocations_shard_7 => 7
);
