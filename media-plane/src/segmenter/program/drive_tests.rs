use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::time::Duration;

use broadcast_core::stage::{Demand, Instant, Stage};

use crate::ingress::{IngestConfig, IngestDriver, IngestSession, ProgramId, SessionEvent};
use crate::segmenter::program::{
    ProgramSegmenter, SegmenterConfig, SegmenterEvent, SegmenterHost, SiblingTrunks,
    drive_program_segmenters,
};
use crate::trunk::Trunk;
use crate::ts_session::TsIngestSession;

const TWO_PROGRAMME_CAPTURE: &str = "ts/tnt-5w-12732v-isi6-10s.ts";
const CHUNK_BYTES: usize = 64 * 1024;
const STEP_NANOS: u64 = 1_000_000_000;

#[derive(Default)]
struct RecordingHost {
    batches: RefCell<Vec<(ProgramId, Vec<SegmenterEvent>)>>,
    reconnects: RefCell<Vec<ProgramId>>,
    reconnect: RefCell<HashMap<ProgramId, Duration>>,
}

impl RecordingHost {
    fn events_for(&self, program: ProgramId) -> Vec<SegmenterEvent> {
        self.batches
            .borrow()
            .iter()
            .filter(|(p, _)| *p == program)
            .flat_map(|(_, events)| events.iter().cloned())
            .collect()
    }
}

impl SiblingTrunks for RecordingHost {
    fn build_audio_followers(
        &self,
        trunk: &Trunk,
        mapped: &[(usize, transmux::pipeline::TrackSpec)],
        target_duration: Duration,
        part_target: Duration,
        now: Instant,
    ) -> Vec<crate::segmenter::audio::AudioFollower> {
        SiblingTrunks::build_audio_followers(&(), trunk, mapped, target_duration, part_target, now)
    }

    fn build_subtitle_followers(
        &self,
        trunk: &Trunk,
        tracks: &[transmux::pipeline::TrackSpec],
        now: Instant,
    ) -> Vec<crate::segmenter::subtitle::SubtitleFollower> {
        SiblingTrunks::build_subtitle_followers(&(), trunk, tracks, now)
    }
}

impl SegmenterHost for RecordingHost {
    fn segmenter_events(&self, program: ProgramId, events: Vec<SegmenterEvent>) {
        self.batches.borrow_mut().push((program, events));
    }

    fn set_audio_part_target(&self, _trunk: &Trunk, _rendition: usize, _part_target: Duration) {}

    fn reconnect_media_start(&self, program: ProgramId) -> Duration {
        self.reconnects.borrow_mut().push(program);
        self.reconnect
            .borrow()
            .get(&program)
            .copied()
            .unwrap_or(Duration::ZERO)
    }
}

fn segmenter_config() -> SegmenterConfig {
    SegmenterConfig::new(super::test_limits(), super::test_targets())
        .with_container(transmux::Container::Fmp4)
        .with_target_duration(Duration::from_secs(1))
        .with_part_target(Duration::from_millis(250))
}

fn ingest_config() -> IngestConfig {
    IngestConfig::for_test(crate::ts_session::test_support::handshake())
        .with_trunk(crate::trunk::TrunkConfig::new(
            crate::trunk::TrunkLimits::for_profile(broadcast_core::Profile::Headend),
        ))
        .with_max_programs(test_harness::values::nz(2))
}

fn ts_session() -> TsIngestSession {
    TsIngestSession::new(crate::ts_session::test_support::session_limits(
        test_harness::collect::ts_limits(),
    ))
}

fn drive_until_drained<S: IngestSession>(
    driver: &IngestDriver<S>,
    host: &RecordingHost,
    config: &SegmenterConfig,
    segmenters: &mut HashMap<ProgramId, ProgramSegmenter>,
) -> (usize, usize, bool) {
    let mut parts = 0;
    let mut segments = 0;
    let (mut p, mut s, mut more) = drive_program_segmenters(driver, host, config, segmenters);
    parts += p;
    segments += s;
    while more {
        (p, s, more) = drive_program_segmenters(driver, host, config, segmenters);
        parts += p;
        segments += s;
    }
    (parts, segments, more)
}

fn feed_capture<S: for<'a> Stage<In<'a> = &'a [u8]> + IngestSession>(
    driver: &mut IngestDriver<S>,
    bytes: &[u8],
    host: &RecordingHost,
    config: &SegmenterConfig,
    segmenters: &mut HashMap<ProgramId, ProgramSegmenter>,
) {
    for (index, chunk) in bytes.chunks(CHUNK_BYTES).enumerate() {
        let now = Instant::from_nanos(u64::try_from(index + 1).unwrap_or(u64::MAX) * STEP_NANOS);
        driver.feed(chunk, now);
        drive_until_drained(driver, host, config, segmenters);
    }
}

fn track_ids(specs: &[transmux::pipeline::TrackSpec]) -> Vec<u32> {
    let mut ids: Vec<u32> = specs.iter().map(|s| s.track_id.value()).collect();
    ids.sort_unstable();
    ids
}

fn initial_specs(events: &[SegmenterEvent]) -> Vec<u32> {
    events
        .iter()
        .find_map(|event| match event {
            SegmenterEvent::TrackSpecs(specs) => Some(track_ids(specs)),
            _ => None,
        })
        .expect("the segmenter announces its initial track specs")
}

#[test]
fn two_programmes_in_one_input_each_get_their_own_segmenter_and_events() {
    let bytes = test_fixtures::read(TWO_PROGRAMME_CAPTURE);
    let mut driver = IngestDriver::new(ts_session(), ingest_config());
    let host = RecordingHost::default();
    let config = segmenter_config();
    let mut segmenters: HashMap<ProgramId, ProgramSegmenter> = HashMap::new();
    feed_capture(&mut driver, &bytes, &host, &config, &mut segmenters);

    assert_eq!(segmenters.len(), 2, "two programmes are segmented");
    let zero = ProgramId::new(0);
    let one = ProgramId::new(1);
    let zero_specs = initial_specs(&host.events_for(zero));
    let one_specs = initial_specs(&host.events_for(one));
    assert!(!zero_specs.is_empty() && !one_specs.is_empty());
    assert!(
        zero_specs.iter().all(|id| !one_specs.contains(id)),
        "each programme's events carry its own tracks: {zero_specs:?} vs {one_specs:?}"
    );
    for program in [zero, one] {
        let trunk = driver.trunk(program).expect("programme trunk");
        assert!(
            trunk.last_closed_segment().is_some(),
            "programme {program:?} segments its own media"
        );
        assert!(
            segmenters[&program].segments_produced > 0,
            "programme {program:?} has its own segmenter"
        );
        assert!(
            host.events_for(program)
                .iter()
                .any(|event| matches!(event, SegmenterEvent::Init(_))),
            "programme {program:?} gets its own init events"
        );
    }
    assert_eq!(host.reconnects.borrow().len(), 2);
    assert!(host.reconnects.borrow().contains(&zero));
    assert!(host.reconnects.borrow().contains(&one));
}

struct LateSecondProgram {
    inner: TsIngestSession,
    queued: VecDeque<SessionEvent>,
    held: VecDeque<SessionEvent>,
    feeds: u32,
    release_after: u32,
    released: bool,
}

impl LateSecondProgram {
    fn new(release_after: u32) -> Self {
        Self {
            inner: ts_session(),
            queued: VecDeque::new(),
            held: VecDeque::new(),
            feeds: 0,
            release_after,
            released: false,
        }
    }

    fn drain_inner(&mut self) {
        while let Some(event) = self.inner.poll() {
            if !self.released && belongs_to_late_programme(&event) {
                self.held.push_back(event);
            } else {
                self.queued.push_back(event);
            }
        }
    }
}

fn belongs_to_late_programme(event: &SessionEvent) -> bool {
    let early = ProgramId::new(0);
    match event {
        SessionEvent::NewProgram { program, .. }
        | SessionEvent::Sample { program, .. }
        | SessionEvent::TracksChanged { program, .. }
        | SessionEvent::Discontinuity { program } => *program != early,
        SessionEvent::Damage {
            program: Some(program),
            ..
        } => *program != early,
        _ => false,
    }
}

impl Stage for LateSecondProgram {
    type In<'a> = &'a [u8];
    type Out = SessionEvent;
    type Error = Infallible;

    fn demand(&self) -> Demand {
        self.inner.demand()
    }

    fn feed(&mut self, input: &[u8], now: Instant) -> Result<(), Infallible> {
        self.feeds += 1;
        self.inner.feed(input, now)?;
        if !self.released && self.feeds >= self.release_after {
            self.released = true;
            let mut released: VecDeque<SessionEvent> = std::mem::take(&mut self.held);
            released.extend(self.queued.drain(..));
            self.queued = released;
        }
        self.drain_inner();
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.queued.pop_front()
    }

    fn finish(&mut self) -> Result<(), Infallible> {
        self.inner.finish()?;
        if !self.released {
            self.released = true;
            let mut released: VecDeque<SessionEvent> = std::mem::take(&mut self.held);
            released.extend(self.queued.drain(..));
            self.queued = released;
        }
        self.drain_inner();
        Ok(())
    }
}

impl IngestSession for LateSecondProgram {
    type Request = bytes::Bytes;
}

#[test]
fn a_programme_that_appears_late_gets_its_segmenter_when_it_arrives() {
    const LATE_AFTER_FEEDS: u32 = 10;
    let bytes = test_fixtures::read(TWO_PROGRAMME_CAPTURE);
    let mut driver = IngestDriver::new(LateSecondProgram::new(LATE_AFTER_FEEDS), ingest_config());
    let host = RecordingHost::default();
    let config = segmenter_config();
    let mut segmenters: HashMap<ProgramId, ProgramSegmenter> = HashMap::new();
    let mut first_early_feed = None;
    let mut saw_late = false;
    for (index, chunk) in bytes.chunks(CHUNK_BYTES).enumerate() {
        let feed = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let now = Instant::from_nanos(u64::from(feed) * STEP_NANOS);
        driver.feed(chunk, now);
        drive_until_drained(&driver, &host, &config, &mut segmenters);
        let zero = segmenters.contains_key(&ProgramId::new(0));
        let one = segmenters.contains_key(&ProgramId::new(1));
        if feed < LATE_AFTER_FEEDS {
            if zero {
                first_early_feed.get_or_insert(feed);
            }
            assert!(!one, "the late programme has not arrived yet");
            assert!(
                host.events_for(ProgramId::new(1)).is_empty(),
                "no event for the late programme before it arrives"
            );
        }
        if feed == LATE_AFTER_FEEDS {
            saw_late = true;
            assert!(
                first_early_feed.is_some(),
                "the early programme arrived before the late one"
            );
            assert!(
                zero && one,
                "the late programme gets its segmenter when it arrives"
            );
            assert!(
                !host.events_for(ProgramId::new(1)).is_empty(),
                "the late programme gets its own events"
            );
        }
        if feed > LATE_AFTER_FEEDS {
            assert!(zero && one);
        }
    }
    assert!(saw_late && first_early_feed.is_some_and(|feed| feed < LATE_AFTER_FEEDS));
    assert!(
        driver
            .trunk(ProgramId::new(1))
            .is_some_and(|t| t.segment_len() > 0),
        "the late programme segments its media"
    );
}

#[test]
fn the_end_flushes_the_last_segment() {
    let bytes = test_fixtures::read(TWO_PROGRAMME_CAPTURE);
    let mut driver = IngestDriver::new(ts_session(), ingest_config());
    let host = RecordingHost::default();
    let config = segmenter_config();
    let mut segmenters: HashMap<ProgramId, ProgramSegmenter> = HashMap::new();
    feed_capture(&mut driver, &bytes, &host, &config, &mut segmenters);
    let before: HashMap<ProgramId, usize> = segmenters
        .iter()
        .map(|(&program, segmenter)| (program, segmenter.segments_produced))
        .collect();

    driver.finish();
    let (parts, segments, more) = drive_until_drained(&driver, &host, &config, &mut segmenters);
    assert!(!more);
    assert!(parts > 0, "the flush publishes the trailing parts");
    assert_eq!(
        segments,
        segmenters.len(),
        "the end flushes one last segment for every programme"
    );
    for (program, segmenter) in &segmenters {
        assert!(
            segmenter.segments_produced > before[program],
            "programme {program:?} closed its last segment at the end"
        );
        assert!(
            driver
                .trunk(*program)
                .is_some_and(|trunk| trunk.last_closed_segment().is_some()),
            "programme {program:?} serves the flushed segment"
        );
    }
}

#[test]
fn events_arrive_in_the_order_the_loop_produces_them() {
    let bytes = test_fixtures::read(TWO_PROGRAMME_CAPTURE);
    let mut driver = IngestDriver::new(ts_session(), ingest_config());
    let host = RecordingHost::default();
    let config = segmenter_config();
    let mut segmenters: HashMap<ProgramId, ProgramSegmenter> = HashMap::new();
    feed_capture(&mut driver, &bytes, &host, &config, &mut segmenters);

    let zero = ProgramId::new(0);
    let batches = host.batches.borrow();
    let mut zero_kinds = Vec::new();
    let mut seen_zero = false;
    for (program, events) in batches.iter() {
        let kinds = events.iter().map(|event| match event {
            SegmenterEvent::TrackSpecs(_) => "TrackSpecs",
            SegmenterEvent::TracksActive(_) => "TracksActive",
            SegmenterEvent::BeginTrackSpecs { .. } => "BeginTrackSpecs",
            SegmenterEvent::Init(_) => "Init",
            SegmenterEvent::InitFrom { .. } => "InitFrom",
            SegmenterEvent::PartTarget(_) => "PartTarget",
            SegmenterEvent::ClosedCaptions { .. } => "ClosedCaptions",
            SegmenterEvent::TsIdrMissing(_) => "TsIdrMissing",
            SegmenterEvent::OutputFailed(_) => "OutputFailed",
            SegmenterEvent::Damage(_) => "Damage",
        });
        zero_kinds.extend(kinds.filter(|_| *program == zero));
        if *program == zero && !events.is_empty() {
            if !seen_zero {
                seen_zero = true;
                assert_eq!(
                    events.len(),
                    2,
                    "the first events are the track specs and the init segment"
                );
                assert!(matches!(events[0], SegmenterEvent::TrackSpecs(_)));
                assert!(matches!(events[1], SegmenterEvent::Init(_)));
            } else {
                assert!(
                    events
                        .iter()
                        .all(|event| !matches!(event, SegmenterEvent::TrackSpecs(_)))
                        || events
                            .iter()
                            .any(|event| matches!(event, SegmenterEvent::BeginTrackSpecs { .. })),
                    "a later track set arrives as a change, not as the initial specs"
                );
            }
        }
    }
    assert_eq!(
        &zero_kinds[..7],
        &[
            "TrackSpecs",
            "Init",
            "PartTarget",
            "InitFrom",
            "BeginTrackSpecs",
            "TracksActive",
            "PartTarget",
        ],
        "the receiver sees the segmenter's events in the order the loop produces them"
    );
}
