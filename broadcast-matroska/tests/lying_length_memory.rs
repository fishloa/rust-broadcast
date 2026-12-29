#![cfg(feature = "std")]
//! A source that ends early costs the forward driver only what it delivered,
//! never the length an element header declares.

use std::io::Cursor;
use std::time::Duration;

use broadcast_matroska::Limits;
use broadcast_matroska::driver::{DriverStep, ForwardReader};
use broadcast_matroska::reader::Mode;
use broadcast_matroska::writer::{
    InfoSpec, Layout, TrackSpec, Write, Writer, info_element, tracks_element,
};
use test_alloc::ThreadCapped;

const BUDGET: usize = 64 * 1024 * 1024;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

const TRACKS_ID: [u8; 4] = [0x16, 0x54, 0xAE, 0x6B];
const DECLARED_BYTES: usize = 8 * 1024 * 1024;
const EIGHT_BYTE_SIZE_MARKER: u8 = 0x01;
const SIZE_FIELD_BYTES: usize = 8;
const HELD_BUDGET: usize = 1024 * 1024;

fn start_of_a_file() -> Vec<u8> {
    let info = info_element(&InfoSpec::new(1_000_000, 0.0)).expect("info");
    let specs = [TrackSpec {
        track_number: 1,
        track_uid: 1,
        track_type: 1,
        codec_id: "V_VP9",
        codec_private: None,
        default_duration_ns: None,
        codec_delay_ns: None,
        seek_pre_roll_ns: None,
        video: Some((16, 16)),
        audio: None,
    }];
    let tracks = tracks_element(&specs).expect("tracks");
    let mut writer =
        Writer::new(Layout::new(Duration::from_millis(1)), &info, &tracks).expect("writer");
    let mut bytes = Vec::new();
    for write in writer.finish().expect("finish") {
        if let Write::Append(chunk) = write {
            bytes.extend_from_slice(&chunk);
        }
    }
    bytes
}

fn declared_tracks_size() -> [u8; SIZE_FIELD_BYTES] {
    let mut field = (DECLARED_BYTES as u64).to_be_bytes();
    field[0] = EIGHT_BYTE_SIZE_MARKER;
    field
}

#[test]
fn a_tracks_header_that_lies_about_its_size_costs_only_the_bytes_present() {
    let mut bytes = start_of_a_file();
    let at = bytes
        .windows(TRACKS_ID.len())
        .rposition(|w| w == TRACKS_ID)
        .expect("tracks id");
    bytes.truncate(at + TRACKS_ID.len());
    bytes.extend_from_slice(&declared_tracks_size());
    let mut reader = ForwardReader::new(
        Cursor::new(bytes),
        Mode::Permissive,
        Limits::for_profile(broadcast_core::Profile::Headend)
            .with_max_master_bytes(DECLARED_BYTES as u64 * 2),
    );
    ThreadCapped::<BUDGET>::reset_peak();
    while !matches!(reader.step(), Ok(DriverStep::Done) | Err(_)) {}
    let peak = ThreadCapped::<BUDGET>::peak();
    assert!(
        peak < HELD_BUDGET,
        "peak {peak} bytes: the declared {DECLARED_BYTES} were reserved before they were read"
    );
}

struct InterruptedNow {
    inner: Cursor<Vec<u8>>,
    interrupt: bool,
}

impl std::io::Read for InterruptedNow {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.interrupt = !self.interrupt;
        if self.interrupt {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        self.inner.read(buf)
    }
}

#[test]
fn a_read_the_system_interrupts_is_tried_again() {
    let mut reader = ForwardReader::new(
        InterruptedNow {
            inner: Cursor::new(start_of_a_file()),
            interrupt: false,
        },
        Mode::Strict,
        Limits::for_profile(broadcast_core::Profile::Headend),
    );
    loop {
        match reader.step() {
            Ok(DriverStep::Done) => break,
            Ok(_) => {}
            Err(error) => panic!("{error}"),
        }
    }
}
