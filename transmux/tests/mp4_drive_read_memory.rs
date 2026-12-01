//! `drive_read_seek` and the CLI reader grow their buffer as bytes arrive: a
//! `moov` header that declares more than the file holds costs what the file
//! delivered, not the declared size.
use std::io::{Cursor, Error};
use test_alloc::ThreadCapped;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, drive_read_seek};

const ALLOC_BUDGET: usize = 64 << 20;

#[global_allocator]
static ALLOC: ThreadCapped<ALLOC_BUDGET> = ThreadCapped::new();

const DECLARED_MOOV_BYTES: u32 = 200 << 20;
const PEAK_ALLOWANCE: usize = 1 << 20;

fn image_declaring_a_huge_moov() -> Vec<u8> {
    let mut image = Vec::new();
    image.extend_from_slice(&DECLARED_MOOV_BYTES.to_be_bytes());
    image.extend_from_slice(b"moov");
    image
}

#[test]
fn a_moov_declaring_more_than_the_file_holds_costs_what_was_read() {
    let image = image_declaring_a_huge_moov();
    let mut demux = Mp4Demux::seekable(Mp4DemuxConfig::new(test_harness::isobmff_limits()));
    let base = ThreadCapped::<ALLOC_BUDGET>::live();
    ThreadCapped::<ALLOC_BUDGET>::reset_peak();
    let verdict = drive_read_seek::<_, Error>(&mut demux, &mut Cursor::new(&image), |_, _| Ok(()))
        .expect("an in-memory reader cannot fail");
    let peak = ThreadCapped::<ALLOC_BUDGET>::peak() - base;
    assert!(
        peak < PEAK_ALLOWANCE,
        "a {DECLARED_MOOV_BYTES}-byte moov header over {} bytes held {peak} bytes ({verdict:?})",
        image.len()
    );
}
