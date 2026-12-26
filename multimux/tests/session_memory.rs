//! What the replaced sessions of a route keep in memory (#5246): every
//! reconnect binds a fresh `Trunk`, and the one it replaces is freed once
//! nothing lists its segments any more.

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use media_plane::ProgramId;
use media_plane::trunk::Trunk;
use multimux::route::{RouteConfig, RouteHandle};
use test_alloc::ProcessPeak;
use transmux::ll_hls::{PartInfo, SegmentInfo};

#[global_allocator]
static ALLOC: ProcessPeak = ProcessPeak::new();

/// The allocator counts the whole process, so the tests take turns.
static TURN: Mutex<()> = Mutex::new(());

const PROGRAM: ProgramId = ProgramId::new(0);
const PARTS: u32 = 4;

struct Rig {
    route: RouteHandle,
    trunks: Vec<Weak<Trunk>>,
    segment_bytes: usize,
    segment_duration: Duration,
}

impl Rig {
    fn new(window: usize, segment_bytes: usize) -> Self {
        let segment_duration = Duration::from_secs(4);
        Rig {
            route: RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(segment_duration)
                    .with_part_target(segment_duration / PARTS)
                    .with_window_segments(window),
            ),
            trunks: Vec::new(),
            segment_bytes,
            segment_duration,
        }
    }

    fn session(&mut self, segments: u32) {
        let trunk = self.route.publish_new_program(PROGRAM);
        self.route.set_init(PROGRAM, vec![0xA1; 8]);
        let part = self.segment_bytes / PARTS as usize;
        for seq in 1..=segments {
            for index in 0..PARTS {
                self.route.add_part(
                    PROGRAM,
                    PartInfo::new(
                        vec![0; part],
                        self.segment_duration / PARTS,
                        seq,
                        broadcast_hls::PartIndex::new(index),
                    ),
                );
            }
            self.route
                .add_segment(
                    PROGRAM,
                    SegmentInfo::new(vec![0; self.segment_bytes], self.segment_duration, seq)
                        .with_part_count(PARTS),
                )
                .expect("published");
        }
        self.route.release_program(PROGRAM, &trunk);
        self.trunks.push(Arc::downgrade(&trunk));
    }

    fn live(&self) -> usize {
        self.trunks.iter().filter(|t| t.strong_count() > 0).count()
    }
}

/// Reconnect until `count` sessions ran and report what is left: live Trunks and bytes.
fn after(
    rig: &mut Rig,
    before: usize,
    sessions: &mut u32,
    count: u32,
    segments: u32,
) -> [usize; 2] {
    while *sessions < count {
        rig.session(segments);
        *sessions += 1;
    }
    let live = rig.live();
    rig.trunks.retain(|t| t.strong_count() > 0);
    rig.trunks.shrink_to_fit();
    [live, ALLOC.live() - before]
}

/// The segments of the replaced sessions still in the window, two a session, plus the last
/// replaced session and the serving one: that many Trunks however often the source reconnects.
#[test]
fn live_trunks_and_bytes_do_not_grow_with_the_number_of_reconnects() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    const WINDOW: usize = 8;
    const SEGMENTS: u32 = 2;
    let before = ALLOC.live();
    let mut rig = Rig::new(WINDOW, 64 * 1024);
    let mut sessions = 0;
    let [ten, hundred, thousand] =
        [10, 100, 1000].map(|n| after(&mut rig, before, &mut sessions, n, SEGMENTS));
    eprintln!("[Trunks, bytes] after 10, 100, 1000: {ten:?} {hundred:?} {thousand:?}");
    let bound = WINDOW / SEGMENTS as usize + 2;
    for [trunks, bytes] in [ten, hundred, thousand] {
        assert!(
            trunks <= bound,
            "{trunks} Trunks alive, at most {bound} needed"
        );
        assert!(
            bytes < ten[1] + ten[1] / 10,
            "{bytes} bytes, {} after ten",
            ten[1]
        );
    }
}

/// A long window with a reconnect after every segment retains one session per listed segment,
/// and what they hold is a small multiple of the media the window lists.
#[test]
fn a_long_window_bounds_the_sessions_within_it() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    const WINDOW: usize = 200;
    const SEGMENT_BYTES: usize = 256 * 1024;
    let before = ALLOC.live();
    let mut rig = Rig::new(WINDOW, SEGMENT_BYTES);
    let mut sessions = 0;
    let [trunks, bytes] = after(&mut rig, before, &mut sessions, 1000, 1);
    eprintln!(
        "{trunks} Trunks, {bytes} bytes for a window of {}",
        WINDOW * SEGMENT_BYTES
    );
    assert!(trunks <= WINDOW + 2, "{trunks} Trunks");
    assert!(bytes < 3 * WINDOW * SEGMENT_BYTES, "{bytes} bytes");
}
