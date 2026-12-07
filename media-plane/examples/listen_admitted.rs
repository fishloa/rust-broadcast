//! Admit in-memory push sessions with `ListenDriver` and `AdmittedDriver`.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Demand, Instant as StageInstant, Stage};
use bytes::Bytes;
use media_plane::ingress::{AdmittedDriver, IngestConfig, IngestDriver, ListenDriver, Listener};
use media_plane::{
    HandshakePolicy, IngestSession, ProgramId, SampleCursorItem, SessionEvent, Trunk, TrunkConfig,
    TrunkLimits,
};
use transmux::pipeline::{CodecConfig, DataCarriage, DataIdentity, Sample, TrackSpec};

const PROGRAM: ProgramId = ProgramId::new(1);
const TRACK: TrackId = TrackId::new(7);
const MAX_SESSIONS: usize = 2;
const MAX_PROGRAMS: usize = 2;
const TIMESCALE: u32 = 90_000;
const STREAM_TYPE: u8 = 0x06;
const SAMPLE_BYTES: usize = 4;
const SAMPLE_DURATION: u32 = 1;
const FEED_INSTANT: u64 = 1;
const CAPACITY: usize = 16;
const STALL_WAIT_SECS: u64 = 30;

struct LocalSession {
    pending: VecDeque<SessionEvent>,
    fed: bool,
}

impl Stage for LocalSession {
    type In<'a> = &'a [u8];
    type Out = SessionEvent;
    type Error = Infallible;

    fn feed(&mut self, _input: &[u8], _now: StageInstant) -> Result<(), Infallible> {
        if !self.fed {
            self.fed = true;
            self.pending.push_back(SessionEvent::NewProgram {
                program: PROGRAM,
                tracks: vec![track_spec()],
            });
            self.pending.push_back(SessionEvent::Sample {
                program: PROGRAM,
                track_id: TRACK,
                retention: media_plane::RetentionClass::Timed,
                sample: sample(),
            });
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
        Demand::Next { hint: SAMPLE_BYTES }
    }
}

impl IngestSession for LocalSession {
    type Request = Bytes;
}

struct LocalListener {
    waiting: VecDeque<LocalSession>,
}

impl Listener for LocalListener {
    type Session = LocalSession;
    type Error = Infallible;

    fn max_sessions(&self) -> usize {
        MAX_SESSIONS
    }

    fn poll_accept(&mut self) -> Result<Option<LocalSession>, Infallible> {
        Ok(self.waiting.pop_front())
    }
}

fn track_spec() -> TrackSpec {
    TrackSpec::new(
        TRACK,
        broadcast_core::timescale::Timescale::try_new(TIMESCALE).expect("non-zero timescale"),
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: STREAM_TYPE,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            },
        },
    )
}

fn sample() -> Sample {
    Sample::new(
        Bytes::from(vec![0xAB; SAMPLE_BYTES]),
        Some(0),
        Some(0),
        Some(SAMPLE_DURATION),
        true,
    )
    .expect("valid timing")
}

fn config() -> IngestConfig {
    IngestConfig::for_profile(
        broadcast_core::Profile::Headend,
        HandshakePolicy::establish_by(StageInstant::from_nanos(u64::MAX)),
    )
    .with_trunk(TrunkConfig::new(
        TrunkLimits::for_profile(broadcast_core::Profile::Headend)
            .with_timed_capacity(test_harness::values::nz(CAPACITY))
            .with_sparse_capacity(test_harness::values::nz(CAPACITY))
            .with_segment_capacity(test_harness::values::nz(CAPACITY))
            .with_event_capacity(test_harness::values::nz(CAPACITY))
            .with_part_capacity(test_harness::values::nz(CAPACITY))
            .with_waiter_capacity(test_harness::values::nz(CAPACITY))
            .with_handover_log_capacity(test_harness::values::nz(CAPACITY))
            .with_track_change_log_capacity(test_harness::values::nz(CAPACITY))
            .with_stall_ingest_max_wait(std::time::Duration::from_secs(STALL_WAIT_SECS)),
    ))
    .with_max_programs(test_harness::values::nz(MAX_PROGRAMS))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let listener = LocalListener {
        waiting: VecDeque::from([LocalSession {
            pending: VecDeque::from([SessionEvent::Established]),
            fed: false,
        }]),
    };
    let listen_driver = ListenDriver::new(listener, config());
    let mut driver = AdmittedDriver::<_, ()>::new(listen_driver, std::time::Instant::now());

    let admitted = driver.accept()?;
    let id = *admitted.first().expect("one session was waiting");
    driver.feed(id, b"local bytes", StageInstant::from_nanos(FEED_INSTANT));
    driver.finish(id);

    let session_driver: &IngestDriver<LocalSession> = driver.driver(id).expect("admitted session");
    let trunk: Arc<Trunk> = Arc::clone(
        session_driver
            .trunk(PROGRAM)
            .expect("the session announced its program"),
    );
    let mut cursor = trunk.subscribe_from_backlog();
    let mut track_id = None;
    while let Some(item) = cursor.poll() {
        if let SampleCursorItem::Timed { track_id: id, .. } = item {
            track_id = Some(id);
            break;
        }
    }
    let track_id = track_id.ok_or("the admitted session published a timed sample")?;
    println!(
        "admitted {} session(s), sample on track {}",
        admitted.len(),
        track_id.value()
    );
    assert_eq!(track_id, TRACK);
    assert_eq!(driver.session_count(), admitted.len());
    Ok(())
}
