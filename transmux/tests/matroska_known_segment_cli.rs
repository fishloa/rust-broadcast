//! A Matroska file whose Segment declares a size above the CLI's element cap
//! (as mkvmerge and ffmpeg write any file over 256 MiB) converts exactly as
//! the same file with an unknown-size Segment does.
#![cfg(feature = "cli")]

use std::fs::File;

use transmux::cli::{CliResult, Container, Emit, Opts, OutputFormat, run_seekable};

const OVER_THE_CAP: u64 = (256 << 20) + (16 << 20);

#[derive(Default)]
struct Digest {
    bytes: u64,
    hash: u64,
}

impl Emit for Digest {
    fn append(&mut self, bytes: &[u8]) -> CliResult<()> {
        self.bytes += bytes.len() as u64;
        for byte in bytes {
            self.hash = self.hash.rotate_left(5) ^ u64::from(*byte);
        }
        Ok(())
    }
    fn patch(&mut self, _offset: u64, _bytes: &[u8]) -> CliResult<()> {
        Ok(())
    }
    fn side(&mut self, _name: &str, _bytes: &[u8]) -> CliResult<()> {
        Ok(())
    }
    fn rename_side(&mut self, _from: &str, _to: &str) -> CliResult<()> {
        Ok(())
    }
    fn text(&mut self, _text: &str) -> CliResult<()> {
        Ok(())
    }
    fn seekable(&self) -> bool {
        true
    }
}

fn convert(path: &std::path::Path) -> Digest {
    let mut file = File::open(path).expect("open");
    let len = file.metadata().expect("metadata").len();
    let opts = Opts {
        format: OutputFormat::Ts,
        ..Opts::default()
    };
    let mut digest = Digest::default();
    run_seekable(&mut file, Container::WebM, Some(len), &opts, &mut digest).expect("convert");
    digest
}

#[test]
fn a_known_size_segment_over_the_element_cap_converts_like_an_unknown_size_one() {
    if std::env::var_os("RUST_BROADCAST_SOAK").is_none() {
        eprintln!("SKIPPED: set RUST_BROADCAST_SOAK=1 to convert a 272 MiB file");
        return;
    }
    let dir = test_fixtures::process::scratch_dir("transmux-mkv-known-segment");
    let path = dir.join("big.mkv");
    let made = test_harness::big_media::write_big_mkv(
        &path,
        &test_fixtures::path("mkv/h264-aac.mkv"),
        OVER_THE_CAP,
    );
    assert!(made.bytes > 256 << 20);
    let unknown = convert(&path);
    assert!(unknown.bytes > 0, "the unknown-size file converts");
    test_harness::big_media::seal_mkv_segment_size(&path);
    let known = convert(&path);
    assert_eq!((known.bytes, known.hash), (unknown.bytes, unknown.hash));
}
