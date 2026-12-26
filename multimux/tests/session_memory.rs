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
        self.trunks
            .iter()
            .filter(|t| t.strong_count() > 0)
            .count()
    }
}

#[test]
#[ignore = "measurement"]
fn measure() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    for (label, segments, count) in [
        ("4 Mbit/s, a full window per session", 10, 20u32),
        ("4 Mbit/s, 2 segments per session (every 10 s)", 2, 60),
        ("4 Mbit/s, no closed segment", 0, 1000),
    ] {
        let before = ALLOC.live();
        let mut rig = Rig::new(8, 2_000_000);
        for n in 1..=count {
            rig.session(segments);
            if n == 1 || n == count / 2 || n == count {
                eprintln!(
                    "{label}: {n} sessions, {} Trunks, {} KiB",
                    rig.live(),
                    (ALLOC.live() - before) / 1024
                );
            }
        }
    }
}
