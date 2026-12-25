//! A source that renumbers its programme for ever costs a bounded amount of
//! memory (#5188), and each new programme is admitted.

#![cfg(feature = "test-support")]

use broadcast_core::ids::TrackId;
use broadcast_core::{Profile, stage::Instant};
use media_plane::ingress::{IngestDriver, SessionEvent};
use media_plane::ts_session::test_support::{handshake, track_spec, trunk_config};
use media_plane::ts_session::{HeldLimits, ProgramTracker};
use transmux::ProgramNumber;

#[global_allocator]
static ALLOC: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

const RENUMBERINGS: u16 = 2_000;
const MAX_PROGRAMS: usize = 4;
/// Id, hash-table slack and nothing else; a kept programme was about 5.7 KB.
const MAX_BYTES_PER_PROGRAMME: usize = 256;

struct Replay(std::collections::VecDeque<SessionEvent>);

impl broadcast_core::stage::Stage for Replay {
    type In<'a> = SessionEvent;
    type Out = SessionEvent;
    type Error = std::convert::Infallible;

    fn feed(&mut self, input: SessionEvent, _now: Instant) -> Result<(), Self::Error> {
        self.0.push_back(input);
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.0.pop_front()
    }

    fn finish(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn demand(&self) -> broadcast_core::stage::Demand {
        broadcast_core::stage::Demand::Next { hint: 1 }
    }
}

impl media_plane::ingress::IngestSession for Replay {
    type Request = ();
}

#[test]
fn a_renumbering_source_keeps_only_ids() {
    let mut tracker = ProgramTracker::new(HeldLimits::for_profile(Profile::Server));
    let mut driver = IngestDriver::new(
        Replay(std::collections::VecDeque::new()),
        media_plane::ingress::IngestConfig::for_profile(Profile::Server, handshake())
            .with_trunk(trunk_config())
            .with_max_programs(std::num::NonZeroUsize::new(MAX_PROGRAMS).expect("non-zero")),
    );
    let mut step = |number: u16| {
        let track = TrackId::new(u32::from(number));
        if number > 1 {
            tracker.track_removed(TrackId::new(u32::from(number - 1)));
        }
        let mut spec = track_spec(track);
        spec.program_number = Some(ProgramNumber::new(number));
        tracker.track_added(spec);
        tracker.tracks_resolved();
        while let Some(event) = tracker.poll() {
            driver.feed(event, Instant::ZERO);
        }
        (driver.program_count(), driver.refused_program_count())
    };
    let warm = 2 * u16::try_from(MAX_PROGRAMS).expect("small");
    for number in 1..=warm {
        step(number);
    }
    let before = ALLOC.live();
    for number in warm + 1..=RENUMBERINGS {
        assert_eq!(step(number), (MAX_PROGRAMS, 0), "programme {number}");
    }
    let grown = ALLOC.live().saturating_sub(before);
    assert!(
        grown < usize::from(RENUMBERINGS) * MAX_BYTES_PER_PROGRAMME,
        "{grown} bytes kept after {RENUMBERINGS} renumberings"
    );
}
