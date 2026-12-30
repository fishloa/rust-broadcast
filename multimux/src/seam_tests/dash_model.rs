//! The live MPD of `dash` and `ll_dash` against a model (issue #5385): a made-up source
//! ([`source`]) runs through the real ingest, segmenter, route and router, and at many moments a
//! player that knows the MPD alone ([`client`]) says what it would ask for and where it would
//! present it. What it says must agree with the samples that are then served.
//!
//! Each scenario fails with the rules it broke, the first seed and the first MPD. A fault that
//! is known and older than the timeline is a rule of its own, left out of the scenarios and
//! checked by an ignored test: `cargo test -p multimux --all-features --lib dash_model::old_ -- --ignored`.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use broadcast_core::stage::{Demand, Instant, Stage};
use media_plane::ingress::{IngestDriver, IngestSession, ProgramId, SessionEvent};
use media_plane::trunk::RetentionClass;
use test_harness::collect::{CollectMode, media_from_mp4};
use transmux::pipeline::{Sample, TrackSpec};

use crate::route::{RouteConfig, RouteHandle};
use crate::source::{DriverProgress, advance_route, release_route};
use client::{Entry, Offer, View};
use source::{Random, Shape, Silent, Source, number_of};

mod client;
mod source;

const PROGRAM: ProgramId = ProgramId::new(0);
/// A frame of either track and the time to the next look at the source: what "at the same time"
/// means between things the source does not do on one tick.
const FRAME_S: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Rule {
    Served,
    SaysEmpty,
    Complete,
    NotYet,
    InTime,
    EarliestShown,
    Together,
    Lasting,
    Told,
    OnePeriod,
    PeriodKept,
    PeriodsInOrder,
    Depth,
    Clock,
    Published,
    OldLostSegment,
}

impl Rule {
    const fn is_old(self) -> bool {
        matches!(self, Self::OldLostSegment)
    }

    const fn text(self) -> &'static str {
        match self {
            Self::Served => {
                "a closed segment the MPD lists is served and holds samples of the track"
            }
            Self::SaysEmpty => {
                "a listed segment without samples of the track says so in a fragment"
            }
            Self::Complete => "each segment of the window is listed by every track it holds",
            Self::NotYet => "nothing is offered before there is something of it",
            Self::InTime => "media is presented when the source made it, to the rounding of a tick",
            Self::EarliestShown => "S@t is the earliest presentation time in the segment",
            Self::Together => "a segment's samples are as far apart as the source made them",
            Self::Lasting => "S@d is how long the segment's samples last",
            Self::Told => "what an MPD said of a segment stays true in the next",
            Self::OnePeriod => "a segment number stays in its Period",
            Self::PeriodKept => "a Period keeps its start, its offsets and the ids of its sets",
            Self::PeriodsInOrder => "Periods and the segments in them do not overlap",
            Self::Depth => {
                "timeShiftBufferDepth covers the segments listed, the delay asked for and, until the window is full, its capacity"
            }
            Self::Clock => "the presentation runs with the clock from availabilityStartTime on",
            Self::Published => "another MPD has a later publishTime",
            Self::OldLostSegment => "old: a segment lost in a reconnect counts as long as it was",
        }
    }
}

struct Scenario {
    name: &'static str,
    seeds: u64,
    soak_seeds: u64,
    shape: Shape,
    /// When the first MPD is asked for, and at most how long after one the next, seconds.
    first_request: f64,
    every: f64,
    jumps: bool,
    reconnects: bool,
}

const PICTURES: &[(u32, u32)] = &[
    (90_000, 3600),
    (90_000, 3003),
    (12_800, 512),
    (30_000, 1001),
    (24_001, 960),
];

const STEADY: Scenario = Scenario {
    name: "steady",
    seeds: 24,
    soak_seeds: 120,
    shape: Shape {
        pictures: PICTURES,
        reordered: false,
        silent: Silent::Nothing,
        seconds: 60.0,
    },
    first_request: 0.0,
    every: 3.0,
    jumps: false,
    reconnects: false,
};
const RECONNECTS: Scenario = Scenario {
    name: "reconnects and reloads",
    reconnects: true,
    ..STEADY
};

fn soaking() -> bool {
    std::env::var_os("RUST_BROADCAST_SOAK").is_some()
}

#[derive(Default)]
struct Broken(BTreeMap<Rule, (BTreeSet<u64>, String)>);

impl Broken {
    fn note(&mut self, rule: Rule, seed: u64, what: impl FnOnce() -> String) {
        let (seeds, _) = self
            .0
            .entry(rule)
            .or_insert_with(|| (BTreeSet::new(), what()));
        seeds.insert(seed);
    }
}

/// Runs `scenario` and fails with every rule of `judged` it broke.
async fn holds(scenario: Scenario, judged: impl Fn(Rule) -> bool) {
    let seeds = if soaking() {
        scenario.soak_seeds
    } else {
        scenario.seeds
    };
    let mut broken = Broken::default();
    for seed in 1..=seeds {
        Run::new(&scenario, seed).play(&scenario, &mut broken).await;
    }
    let mut failures = String::new();
    for (rule, (hit, first)) in broken.0.iter().filter(|(rule, _)| judged(**rule)) {
        let seed = hit.first().expect("a seed");
        failures += &format!(
            "\n{}, seed {seed} ({} of {seeds} seeds): broken {rule:?}: {}\n    {first}\n",
            scenario.name,
            hit.len(),
            rule.text(),
        );
    }
    assert!(failures.is_empty(), "{failures}");
}

struct Script(std::cell::RefCell<VecDeque<SessionEvent>>);

impl Stage for Script {
    type In<'a> = &'a [u8];
    type Out = SessionEvent;
    type Error = Infallible;

    fn demand(&self) -> Demand {
        Demand::Next {
            hint: crate::source::INGEST_DEMAND_BYTES,
        }
    }

    fn feed(&mut self, _: &[u8], _: Instant) -> Result<(), Infallible> {
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.0.borrow_mut().pop_front()
    }

    fn finish(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

impl IngestSession for Script {
    type Request = bytes::Bytes;
}

/// One connection of the source.
struct Connection {
    driver: IngestDriver<Script>,
    progress: DriverProgress,
    /// Where its media lies on the presentation, seconds, less the source's own clock: by the rule
    /// that a segment lost counts as one target.
    shift: f64,
    start: f64,
    /// Closed segments by the trunk's own numbering.
    closed: u64,
}

impl Connection {
    fn new(tracks: Vec<TrackSpec>, window: usize, start: f64, now: f64) -> Self {
        let events = [
            SessionEvent::Established,
            SessionEvent::NewProgram {
                program: PROGRAM,
                tracks,
            },
        ];
        let config =
            crate::source::base_ingest_config(media_plane::ts_session::test_support::handshake())
                .with_trunk(crate::source::pull_trunk_config(window));
        Connection {
            driver: IngestDriver::new(Script(std::cell::RefCell::new(events.into())), config),
            progress: DriverProgress::new(),
            shift: start - now,
            start,
            closed: 0,
        }
    }

    /// The samples of the script arrive at `now`, seconds.
    async fn advance(&mut self, route: &RouteHandle, now: f64) {
        let arrived = Duration::from_secs_f64(now).as_nanos() as u64;
        self.driver.feed(&[], Instant::from_nanos(arrived));
        advance_route(&mut self.driver, route, &mut self.progress).await;
    }

    fn trunk(&self) -> &Arc<media_plane::Trunk> {
        self.driver.trunk(PROGRAM).expect("the program's trunk")
    }

    /// Where the media that is closed ends on the presentation, seconds.
    fn end(&self) -> f64 {
        let end = self.trunk().last_closed_segment_end();
        end.map_or(self.start, |end| {
            Duration::from_nanos(end.as_nanos()).as_secs_f64()
        })
    }
}

/// What a served segment of one track holds.
#[derive(Clone, Copy)]
struct Held {
    earliest: i64,
    /// Media time less the source's own clock, seconds, of the first sample, and how far any other
    /// sample's differs.
    lag: f64,
    uneven: f64,
    /// The samples' durations summed, and from the first one's decode time to the last one's end.
    lasting: f64,
    span: f64,
    connection: usize,
}

/// What earlier MPDs of one flavour said.
#[derive(Default)]
struct Told {
    segments: HashMap<(String, String, u64), Said>,
    period_of: HashMap<(String, u64), String>,
    /// The start of each Period.
    periods: HashMap<String, f64>,
    offers: HashMap<(String, String), (Option<u64>, Option<u64>)>,
    last: Option<(Option<jiff::Timestamp>, String)>,
}

struct Said {
    start: f64,
    lasting: f64,
    closed: bool,
}

struct Run {
    seed: u64,
    random: Random,
    source: Source,
    window: usize,
    target: f64,
    part: f64,
    route: Arc<RouteHandle>,
    app: axum::Router,
    connection: Connection,
    /// `(first sample, shift)` of each connection.
    connections: Vec<(usize, f64)>,
    /// The public numbers of the closed segments, oldest first.
    closed: Vec<u64>,
    /// Those that hold no media: time for which the source had nothing, listed by no MPD.
    without_media: BTreeSet<u64>,
    /// The segments still to close until the one the source's last jump opened has: which Period
    /// that one is in is not known before.
    unsettled: u64,
    inits: HashMap<String, Vec<u8>>,
    held: HashMap<(String, String), Option<Held>>,
    told: [Told; 2],
}

/// It answers a request for an MPD it cannot state yet at once: the hold has tests of its own
/// (`cold_mpd_hold`), and here each would wait it out.
fn route(target: f64, part: f64, window: usize) -> Arc<RouteHandle> {
    let config = RouteConfig::default()
        .with_target_duration(Duration::from_secs_f64(target))
        .with_part_target(Duration::from_secs_f64(part))
        .with_window_segments(window)
        .with_hold_cold_playlist(false);
    Arc::new(RouteHandle::new(config))
}

/// The router of `route` with both flavours of the MPD.
fn app(route: &Arc<RouteHandle>) -> axum::Router {
    let outputs: Vec<Arc<dyn crate::output::Output>> = vec![
        Arc::new(crate::output::dash::DashOutput),
        Arc::new(crate::output::ll_dash::LlDashOutput),
    ];
    let streams = [("cam".to_string(), (Arc::clone(route), outputs))];
    crate::origin::router(Arc::new(crate::origin::AppState::new(streams.into())))
}

impl Run {
    fn new(scenario: &Scenario, seed: u64) -> Self {
        let mut random = Random(seed);
        let target = random.one_of(&[1.0, 2.0, 4.0, 6.0]);
        let part = random.one_of(&[0.2, 0.333, 0.5]);
        let window = random.one_of(&[4, 8, 15]);
        let source = Source::new(&scenario.shape, &mut random);
        let route = route(target, part, window);
        Run {
            seed,
            app: app(&route),
            connection: Connection::new(source.specs(), window, 0.0, 0.0),
            random,
            source,
            window,
            target,
            part,
            route,
            connections: vec![(0, 0.0)],
            closed: Vec::new(),
            without_media: BTreeSet::new(),
            unsettled: 0,
            inits: HashMap::new(),
            held: HashMap::new(),
            told: Default::default(),
        }
    }

    async fn play(mut self, scenario: &Scenario, broken: &mut Broken) {
        const APART_S: (f64, f64) = (2.0, 30.0);
        let again = |random: &mut Random, wanted: bool, now: f64| {
            if wanted {
                now + random.between(APART_S.0, APART_S.1)
            } else {
                f64::MAX
            }
        };
        let mut request = scenario.first_request;
        let mut jump = again(&mut self.random, scenario.jumps, 0.0);
        let mut reconnect = again(&mut self.random, scenario.reconnects, 0.0);
        self.advance(0.0).await;
        loop {
            let now = self.source.now();
            if now >= scenario.shape.seconds {
                return;
            }
            if now >= reconnect {
                reconnect = again(&mut self.random, true, now);
                self.reconnect(now);
            }
            if now >= jump {
                jump = again(&mut self.random, true, now);
                self.source.jump();
                self.unsettled = 2;
            }
            if let Some((track_id, sample)) = self.source.next(&mut self.random) {
                let sample = SessionEvent::Sample {
                    program: PROGRAM,
                    track_id,
                    retention: RetentionClass::Timed,
                    sample,
                };
                self.connection
                    .driver
                    .session()
                    .0
                    .borrow_mut()
                    .push_back(sample);
            }
            self.advance(now).await;
            if now >= request {
                request = now + self.random.between(0.05, scenario.every);
                for low_latency in [false, true] {
                    self.look(now, low_latency, broken).await;
                }
            }
        }
    }

    async fn advance(&mut self, now: f64) {
        self.connection.advance(&self.route, now).await;
        let last = self.connection.trunk().last_closed_segment();
        let last = last.map_or(0, |segment| u64::from(segment.value()));
        if last > self.connection.closed {
            let epoch = self.route.epoch(PROGRAM).expect("a program");
            let new = self.connection.closed + 1..=last;
            for own in new {
                let public = epoch.seq_offset + own;
                self.closed.push(public);
                let seq = media_plane::ids::SegmentSeq::new(u32::try_from(own).expect("fits"));
                let entry = self.connection.trunk().segment(seq);
                // One that has left the log already has left the window too.
                if entry.is_none_or(|entry| entry.bytes.is_empty()) {
                    self.without_media.insert(public);
                }
            }
            self.unsettled = self.unsettled.saturating_sub(last - self.connection.closed);
            self.connection.closed = last;
        }
    }

    /// The connection ends in the middle of a segment, and the next one goes on, on this route or
    /// on the one a reload put in its place.
    fn reconnect(&mut self, now: f64) {
        release_route(&self.connection.driver, &self.route);
        if self.random.next().is_multiple_of(2) {
            let next = route(self.target, self.part, self.window);
            next.continue_from(&self.route);
            self.app = app(&next);
            self.route = next;
        }
        self.source.begin_group();
        let first_sample = self.source.shown.len();
        let start = self.connection.end() + self.target;
        let specs = self.source.specs();
        self.connection = Connection::new(specs, self.window, start, now);
        self.connections.push((first_sample, self.connection.shift));
    }

    async fn get(&self, name: &str) -> Option<Vec<u8>> {
        let (status, body) = crate::testutil::get_bytes(&self.app, &format!("/cam/{name}")).await;
        (status == StatusCode::OK).then_some(body)
    }

    /// What the segment `number` of `offer` holds, `None` for nothing of the track.
    async fn held(&mut self, offer: &Offer, number: u64) -> Option<Held> {
        let key = (offer.init.clone(), offer.url(number));
        if let Some(held) = self.held.get(&key) {
            return *held;
        }
        if !self.inits.contains_key(&offer.init) {
            let init = self.get(&offer.init).await.unwrap_or_default();
            self.inits.insert(offer.init.clone(), init);
        }
        let segment = self.get(&key.1).await.unwrap_or_default();
        let file = [&self.inits[&offer.init][..], &segment[..]].concat();
        let media = media_from_mp4(&file, CollectMode::Seekable).ok();
        let samples = media.and_then(|media| media.tracks.into_iter().next());
        let held = samples.and_then(|track| self.read(offer.scale, &track.samples));
        self.held.insert(key, held);
        held
    }

    fn read(&self, scale: f64, samples: &[Sample]) -> Option<Held> {
        let times = |sample: &Sample| {
            let timing = sample.timing.expect("a time");
            (
                timing.dts().expect("DTS"),
                timing.pts().expect("PTS"),
                i64::from(timing.duration().unwrap_or(0)),
            )
        };
        let lag =
            |sample: &Sample| times(sample).1 as f64 / scale - self.source.shown[number_of(sample)];
        let (first, last) = (samples.first()?, samples.last()?);
        let lasting: i64 = samples.iter().map(|sample| times(sample).2).sum();
        let number = number_of(first);
        Some(Held {
            earliest: samples.iter().map(|sample| times(sample).1).min()?,
            lag: lag(first),
            uneven: samples
                .iter()
                .map(|sample| (lag(sample) - lag(first)).abs())
                .fold(0.0, f64::max),
            lasting: lasting as f64 / scale,
            span: (times(last).0 + times(last).2 - times(first).0) as f64 / scale,
            connection: self
                .connections
                .partition_point(|(from, _)| *from <= number)
                - 1,
        })
    }

    /// Ask for one MPD and judge it.
    async fn look(&mut self, now: f64, low_latency: bool, broken: &mut Broken) {
        let name = if low_latency {
            "manifest-ll.mpd"
        } else {
            "manifest.mpd"
        };
        let window: Vec<u64> = self
            .closed
            .iter()
            .rev()
            .take(self.window)
            .filter(|number| !self.without_media.contains(number))
            .copied()
            .collect();
        let Some(xml) = self.get(name).await else {
            assert!(
                window.is_empty(),
                "{name} at {now:.3} s: no MPD with segments closed"
            );
            return;
        };
        let xml = String::from_utf8(xml).expect("text");
        let view = View::read(&xml);
        let seed = self.seed;
        let mut note = |rule: Rule, what: String| {
            broken.note(rule, seed, || {
                format!("{name} at {now:.3} s: {what}\n{xml}")
            });
        };
        let clock = now + self.connection.shift;
        self.judge_periods(&view, low_latency, &window, &mut note);
        for offer in &view.offers {
            for entry in &offer.entries {
                if !window.contains(&entry.number) {
                    self.judge_open(offer, entry, low_latency, clock, &mut note)
                        .await;
                }
            }
            self.judge_told(offer, low_latency, &window, &mut note);
        }
        self.judge_media(&view, &window, &mut note).await;
        let told = &mut self.told[usize::from(low_latency)];
        if let Some((published, before)) = &told.last
            && view.published <= *published
            && *before != xml
        {
            note(
                Rule::Published,
                format!("{:?} after {published:?}", view.published),
            );
        }
        told.last = Some((view.published, xml.clone()));
    }

    fn judge_periods(
        &mut self,
        view: &View,
        low_latency: bool,
        window: &[u64],
        note: &mut impl FnMut(Rule, String),
    ) {
        let told = &mut self.told[usize::from(low_latency)];
        for pair in view.periods.windows(2) {
            if pair[0].end.is_none_or(|end| end > pair[1].start + 1e-3) {
                let what = format!(
                    "Period {} ends at {:?}, {} starts at {}",
                    pair[0].id, pair[0].end, pair[1].id, pair[1].start
                );
                note(Rule::PeriodsInOrder, what);
            }
        }
        for period in &view.periods {
            let before = *told
                .periods
                .entry(period.id.clone())
                .or_insert(period.start);
            if before != period.start {
                let what = format!(
                    "Period {} started at {before}, now at {}",
                    period.id, period.start
                );
                note(Rule::PeriodKept, what);
            }
        }
        let mut listed = (f64::MAX, f64::MIN);
        for offer in &view.offers {
            let key = (offer.period.clone(), offer.media.clone());
            let now = (offer.offset, offer.set);
            let before = *told.offers.entry(key).or_insert(now);
            if before != now {
                let what = format!(
                    "{} of Period {}: offset and set {before:?}, now {now:?}",
                    offer.media, offer.period
                );
                note(Rule::PeriodKept, what);
            }
            for pair in offer.entries.windows(2) {
                if pair[1].start < pair[0].end - 0.5 / offer.scale || pair[0].end <= pair[0].start {
                    note(
                        Rule::PeriodsInOrder,
                        format!("{} and the segment after it", offer.url(pair[0].number)),
                    );
                }
            }
            for entry in offer
                .entries
                .iter()
                .filter(|entry| window.contains(&entry.number))
            {
                listed = (listed.0.min(entry.start), listed.1.max(entry.end));
            }
        }
        if listed.1 - listed.0 > view.depth + FRAME_S {
            let what = format!(
                "{} s for segments from {} to {}",
                view.depth, listed.0, listed.1
            );
            note(Rule::Depth, what);
        }
        // Segments are numbered from 1.
        let capacity = self.window as f64 * self.target;
        let published = self.closed.last().map_or(0, |newest| *newest as usize);
        if published < self.window && view.depth < capacity - FRAME_S {
            let what = format!(
                "{} s, the window is not full and holds {capacity} s",
                view.depth
            );
            note(Rule::Depth, what);
        }
        if view.delay > view.depth {
            let what = format!("{} s for a delay of {} s", view.depth, view.delay);
            note(Rule::Depth, what);
        }
    }

    /// A segment is under way and the part ring still holds its first part: with the first parts
    /// gone nothing can be fetched as the segment, so none is listed.
    fn whole_open_segment(&self) -> bool {
        let trunk = self.connection.trunk();
        trunk.open_segment().is_some_and(|segment| {
            trunk
                .parts_in_segment(segment)
                .first()
                .is_some_and(|part| part.part_index.value() == 0)
        })
    }

    /// The segment under way opens a Period of its own, which is listed once the segment closes.
    fn opens_a_period(&self) -> bool {
        let trunk = self.connection.trunk();
        let newest = trunk
            .last_closed_segment()
            .and_then(|seq| trunk.segment(seq));
        self.unsettled > 0
            || newest.is_some_and(|entry| entry.bytes.is_empty() || entry.break_after.is_some())
    }

    /// An entry that is no closed segment is the one under way, and only `ll_dash` has it.
    async fn judge_open(
        &self,
        offer: &Offer,
        entry: &Entry,
        low_latency: bool,
        clock: f64,
        note: &mut impl FnMut(Rule, String),
    ) {
        let trunk = self.connection.trunk();
        let next = self
            .route
            .epoch(PROGRAM)
            .map_or(0, |epoch| epoch.seq_offset)
            + self.connection.closed
            + 1;
        let what = || {
            format!(
                "{}, and the next to close is {next}",
                offer.url(entry.number)
            )
        };
        if !low_latency || entry.number != next {
            note(Rule::NotYet, what());
        } else if entry.end - offer.ahead < clock - FRAME_S && trunk.open_segment().is_none() {
            note(
                Rule::NotYet,
                format!("{} at {} has no part", what(), entry.end - offer.ahead),
            );
        } else if let Ok((status, _)) = tokio::time::timeout(
            // A segment under way is held; one that is not there is refused at once.
            Duration::from_millis(10),
            crate::testutil::get_bytes(&self.app, &format!("/cam/{}", offer.url(entry.number))),
        )
        .await
            && status != StatusCode::OK
        {
            note(
                Rule::Served,
                format!("{} answers {status}", offer.url(entry.number)),
            );
        }
    }

    fn judge_told(
        &mut self,
        offer: &Offer,
        low_latency: bool,
        window: &[u64],
        note: &mut impl FnMut(Rule, String),
    ) {
        let told = &mut self.told[usize::from(low_latency)];
        let tick = 1.01 / offer.scale;
        for entry in &offer.entries {
            let url = offer.url(entry.number);
            let of_track = (offer.media.clone(), entry.number);
            let period = told
                .period_of
                .entry(of_track)
                .or_insert_with(|| offer.period.clone());
            if *period != offer.period {
                note(
                    Rule::OnePeriod,
                    format!("{url} was in Period {period}, now in {}", offer.period),
                );
                period.clone_from(&offer.period);
            }
            let now = Said {
                start: entry.start,
                lasting: entry.end - entry.start,
                closed: window.contains(&entry.number),
            };
            let key = (offer.period.clone(), offer.media.clone(), entry.number);
            if let Some(before) = told.segments.get(&key) {
                let moved = (before.start - now.start).abs() > tick;
                if moved || (before.closed && (before.lasting - now.lasting).abs() > tick / 2.0) {
                    let what = format!(
                        "{url} from {} for {} (closed: {}), now from {} for {}",
                        before.start, before.lasting, before.closed, now.start, now.lasting
                    );
                    note(Rule::Told, what);
                }
            }
            told.segments.insert(key, now);
        }
    }

    async fn judge_media(
        &mut self,
        view: &View,
        window: &[u64],
        note: &mut impl FnMut(Rule, String),
    ) {
        let mut places: HashMap<usize, (f64, String)> = HashMap::new();
        for offer in &view.offers {
            let tick = 1.0 / offer.scale;
            for number in window.iter().rev().copied() {
                let in_period =
                    |other: &&Offer| other.period == offer.period && other.entry(number).is_some();
                if !view.offers.iter().any(|other| in_period(&other)) {
                    continue;
                }
                let url = offer.url(number);
                let held = self.held(offer, number).await;
                let (entry, held) = match (offer.entry(number), held) {
                    (Some(entry), Some(held)) => (entry, held),
                    (Some(_), None) => {
                        // Between two segments with the track, one without it keeps its number.
                        if offer
                            .entries
                            .iter()
                            .rfind(|entry| window.contains(&entry.number))
                            .is_some_and(|last| last.number == number)
                        {
                            note(
                                Rule::Served,
                                format!("{url} is the track's last and holds nothing of it"),
                            );
                        }
                        let body = self.get(&url).await.unwrap_or_default();
                        if !body.windows(4).any(|kind| kind == b"moof") {
                            note(Rule::SaysEmpty, format!("{url}: {} bytes", body.len()));
                        }
                        continue;
                    }
                    (None, Some(_)) => {
                        note(Rule::Complete, format!("{url} is not listed"));
                        continue;
                    }
                    (None, None) => continue,
                };
                if held.uneven > 2.0 * tick {
                    note(Rule::Together, format!("{url}: {} s", held.uneven));
                }
                let earliest = offer.presents(held.earliest);
                if (entry.start - earliest).abs() > 1.01 * tick {
                    note(
                        Rule::EarliestShown,
                        format!("{url}: stated {}, shown {earliest}", entry.start),
                    );
                }
                let stated = entry.end - entry.start;
                if stated < held.lasting - 1.01 * tick || stated > held.span + 1.01 * tick {
                    note(
                        Rule::Lasting,
                        format!("{url}: stated {stated}, its samples last {}", held.lasting),
                    );
                }
                // Where the source's zero lies on the presentation, as this segment has it.
                let zero = offer.presents(0) + held.lag;
                let (first, of) = places
                    .entry(held.connection)
                    .or_insert_with(|| (zero, url.clone()));
                // The offset, the decode time and the source's own times are each rounded to a tick.
                if (zero - *first).abs() > 3.0 * tick.max(1.0 / 44_100.0) {
                    note(
                        Rule::InTime,
                        format!("{url} is {} s from {of}", zero - *first),
                    );
                }
                let expected = self.connections[held.connection].1;
                if (zero - expected).abs() > FRAME_S {
                    note(
                        Rule::Clock,
                        format!("{url} is {} s from its place", zero - expected),
                    );
                } else if expected.abs() > FRAME_S {
                    note(
                        Rule::OldLostSegment,
                        format!("{url} is {expected} s from the clock"),
                    );
                }
            }
        }
        let missing = window.iter().find(|number| {
            !view
                .offers
                .iter()
                .any(|offer| offer.entry(**number).is_some())
        });
        if let Some(number) = missing {
            note(Rule::Complete, format!("no track lists segment {number}"));
        }
        let open = self.closed.last().map(|last| last + 1);
        let low_latency = view.offers.iter().any(|offer| offer.ahead > 0.0);
        if low_latency
            && !self.opens_a_period()
            && self.whole_open_segment()
            && self.connection.closed > 0
            && !view
                .offers
                .iter()
                .any(|offer| open.is_some_and(|open| offer.entry(open).is_some()))
        {
            note(
                Rule::Complete,
                "the segment under way is not listed".to_owned(),
            );
        }
    }
}

fn not_old(rule: Rule) -> bool {
    !rule.is_old()
}

#[tokio::test]
async fn a_steady_source() {
    holds(STEADY, not_old).await;
}

#[tokio::test]
async fn a_source_whose_clock_jumps() {
    let scenario = Scenario {
        name: "clock jumps",
        jumps: true,
        ..STEADY
    };
    holds(scenario, not_old).await;
}

#[tokio::test]
async fn sound_that_comes_late_ends_early_or_falls_silent() {
    let scenario = Scenario {
        name: "silences",
        shape: Shape {
            silent: Silent::Sound,
            ..STEADY.shape
        },
        ..STEADY
    };
    holds(scenario, not_old).await;
}

/// The segment in which the picture comes back is dated by it, and its sound may start earlier: by
/// so much the oldest segment may reach out of `timeShiftBufferDepth`.
#[tokio::test]
async fn a_picture_that_is_lost_while_the_sound_goes_on() {
    let scenario = Scenario {
        name: "lost pictures",
        shape: Shape {
            silent: Silent::Picture,
            ..STEADY.shape
        },
        ..STEADY
    };
    holds(scenario, |rule| not_old(rule) && rule != Rule::Depth).await;
}

/// After it a Period starts where its media does: later than the end of the one before by the time
/// for which nothing came. Around the hole a sound frame may be on the wrong side of it, and the
/// sound after it a step of the programme's clock (0.1 s) from its place; that is how the segments
/// are cut, and the MPD states them as they are.
#[tokio::test]
async fn an_outage_of_every_track() {
    let scenario = Scenario {
        name: "outages",
        shape: Shape {
            silent: Silent::Everything,
            ..STEADY.shape
        },
        ..STEADY
    };
    let of_the_cut = [Rule::Together, Rule::InTime];
    holds(scenario, |rule| {
        not_old(rule) && !of_the_cut.contains(&rule)
    })
    .await;
}

#[tokio::test]
async fn a_source_that_reconnects_and_a_route_that_is_reloaded() {
    holds(RECONNECTS, not_old).await;
}

#[tokio::test]
async fn a_first_request_long_after_the_start() {
    let scenario = Scenario {
        name: "late first request",
        first_request: STEADY.shape.seconds - 10.0,
        ..STEADY
    };
    holds(scenario, not_old).await;
}

/// The media time passes 2^32 ticks within the run.
#[tokio::test]
async fn media_time_past_32_bits() {
    let scenario = Scenario {
        name: "past 2^32",
        shape: Shape {
            pictures: &[(90_000_000, 3_600_000)],
            ..STEADY.shape
        },
        ..STEADY
    };
    holds(scenario, not_old).await;
}

#[tokio::test]
async fn pictures_decoded_in_another_order_than_shown() {
    let scenario = Scenario {
        name: "B-frames",
        shape: Shape {
            reordered: true,
            ..STEADY.shape
        },
        ..STEADY
    };
    holds(scenario, not_old).await;
}

/// Six hours under `RUST_BROADCAST_SOAK=1`.
#[tokio::test]
async fn a_source_of_many_hours() {
    if !soaking() {
        eprintln!("SKIPPED a_source_of_many_hours: set RUST_BROADCAST_SOAK=1");
        return;
    }
    let scenario = Scenario {
        name: "many hours",
        soak_seeds: 2,
        shape: Shape {
            seconds: 6.0 * 3600.0,
            ..STEADY.shape
        },
        every: 10.0,
        ..STEADY
    };
    holds(scenario, not_old).await;
}

#[tokio::test]
#[ignore = "#5392, old fault: a segment lost in a reconnect counts as one target, however long it was"]
async fn old_a_lost_segment_counts_as_a_whole_target() {
    holds(RECONNECTS, |rule| rule == Rule::OldLostSegment).await;
}
