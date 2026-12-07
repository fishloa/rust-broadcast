#![no_main]

use std::collections::VecDeque;
use std::convert::Infallible;
use test_harness::values::{nz, timescale};

use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Demand, Instant, Stage};
use bytes::Bytes;
use libfuzzer_sys::fuzz_target;
use media_plane::{
    HandshakePolicy, IngestDriver, IngestSession, ProgramId, RetentionClass, SessionEvent,
    TrunkConfig,
};
use transmux::pipeline::{DataCarriage, DataIdentity};
use transmux::{CodecConfig, Sample, TrackSpec};

/// A session whose entire event stream is fuzzer-controlled: `feed` decodes
/// its input into zero or more [`SessionEvent`]s and never fails. This
/// drives [`IngestDriver`]'s program/track dispatch (`drain()`) -- the part
/// of `media-plane` that turns a remote peer's *reported* program/track
/// identifiers straight into per-program bookkeeping -- under an arbitrary
/// announce/sample/finish sequence, not just the handful of hand-written
/// scripts the unit tests cover.
struct FuzzSession {
    pending: VecDeque<SessionEvent>,
}

impl Stage for FuzzSession {
    type In<'a> = &'a [u8];
    type Out = SessionEvent;
    type Error = Infallible;

    fn feed(&mut self, input: &[u8], _now: Instant) -> Result<(), Infallible> {
        // One 5-byte record per event: [kind, program_lo, program_hi, track_id, sample_byte].
        for rec in input.chunks(5) {
            if rec.len() < 5 {
                break;
            }
            let program = ProgramId::new(u16::from_le_bytes([rec[1], rec[2]]) as u32);
            match rec[0] % 3 {
                0 => self.pending.push_back(SessionEvent::Established),
                1 => self.pending.push_back(SessionEvent::NewProgram {
                    program,
                    tracks: vec![TrackSpec::new(
                        TrackId::new(u32::from(rec[3])),
                        timescale(90_000),
                        CodecConfig::Data {
                            identity: DataIdentity::Ts {
                                stream_type: 0x06,
                                descriptors: Vec::new(),
                                carriage: DataCarriage::Pes,
                            },
                        },
                    )],
                }),
                _ => self.pending.push_back(SessionEvent::Sample {
                    program,
                    track_id: TrackId::new(u32::from(rec[3])),
                    retention: if rec[4] % 2 == 0 {
                        RetentionClass::Timed
                    } else {
                        RetentionClass::Sparse
                    },
                    sample: Sample::new(
                        Bytes::copy_from_slice(&[rec[4]; 1]),
                        Some(0),
                        Some(0),
                        Some(1),
                        true,
                    )
                    .expect("valid timing"),
                }),
            }
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.pending.pop_front()
    }

    fn finish(&mut self) -> Result<(), Infallible> {
        Ok(())
    }

    fn demand(&self) -> Demand {
        Demand::Next { hint: 4096 }
    }
}

/// Takes the default `poll_transmit` (nothing to send).
impl IngestSession for FuzzSession {
    type Request = Bytes;
}

// `IngestDriver` (media-plane step 3f acceptance): must never panic under an
// arbitrary sequence of `Established`/`NewProgram`/`Sample` events, however
// many distinct `ProgramId`s a (fuzzer-modelled) session reports. Small,
// fixed `TrunkConfig` capacities and a capped input length keep *this
// harness's* memory bounded regardless of how many distinct programs a
// given input announces -- this target is checking `IngestDriver` doesn't
// panic, not re-litigating the unbounded-Trunk-per-distinct-`ProgramId`
// allocation already reported (not fixed) in the step 3f report; see that
// report for why no such per-session program cap exists in the driver
// itself.
fuzz_target!(|data: &[u8]| {
    let capped = &data[..data.len().min(4096)];
    let session = FuzzSession {
        pending: VecDeque::new(),
    };
    let trunk_config = TrunkConfig::new(
        media_plane::trunk::TrunkLimits::for_profile(broadcast_core::Profile::Headend)
            .with_timed_capacity(nz(8))
            .with_sparse_capacity(nz(4))
            .with_segment_capacity(nz(4))
            .with_event_capacity(nz(4))
            .with_part_capacity(nz(4))
            .with_waiter_capacity(nz(64))
            .with_handover_log_capacity(nz(32))
            .with_track_change_log_capacity(nz(1024))
            .with_stall_ingest_max_wait(std::time::Duration::from_secs(1)),
    );
    let handshake = HandshakePolicy::establish_by(Instant::from_nanos(u64::MAX));
    // `max_programs` (issue #803) bounds how many `Trunk`s one session may
    // mint -- the fifth unbounded-allocation vector this workspace has had.
    // A small ceiling is ample for one fuzz input.
    let mut driver = IngestDriver::new(
        session,
        media_plane::IngestConfig::for_profile(broadcast_core::Profile::Headend, handshake)
            .with_trunk(trunk_config)
            .with_max_programs(nz(64)),
    );

    driver.feed(capped, Instant::ZERO);
    driver.on_deadline(Instant::from_nanos(1));
    driver.finish();
});
