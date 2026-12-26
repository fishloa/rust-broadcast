//! A live origin whose fragments, manifest or both fail for a while, on injected time.

use std::ops::Range;
use std::time::Duration;

use broadcast_net::backoff::{BackoffSteps, RetrySchedule};
use smooth_runtime::{
    Action, FetchFailure, Output, RequestId, Retry, SmoothClient, SmoothClientConfig, SmoothTuning,
};

use test_harness::smooth_live::{self, AUDIO, TICKS_PER_SECOND, VIDEO};

use crate::common::{code, now};

const SECOND: u64 = 1_000_000;
/// Every chunk but those of a stream given its own length.
const CHUNK_S: u64 = 2;
const FIRST_EDGE: u64 = 100;
/// The longest wait between two tries of [`backoff`], and a refresh or two.
const FEW_SECONDS: u64 = 10;

fn backoff() -> RetrySchedule {
    let steps = [500, 1_000, 2_000, 4_000, 8_000].map(Duration::from_millis);
    let steps = BackoffSteps {
        steps: steps.to_vec(),
        cap: Duration::from_secs(8),
    };
    RetrySchedule::from_steps(&steps.steps, steps.cap, 0).expect("a valid backoff")
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Answer {
    Ok,
    Status(u16),
    Lost,
    /// Nothing for this many microseconds, then a time-out.
    Hang(u64),
    /// The body after this many microseconds.
    Slow(u64),
}

/// Asked with the second a request arrives at.
type Outage = Box<dyn Fn(usize, u64) -> Answer>;
/// The chunks a stream lists, from the stream, the second, the chunks its window holds, and how
/// many manifests were served before.
type Lists = Box<dyn Fn(usize, u64, Range<u64>, u64) -> Range<u64>>;

struct Origin {
    /// Chunks each stream keeps.
    window: [u64; 2],
    /// Seconds of each stream's chunks.
    chunk_s: [u64; 2],
    fragments: Outage,
    manifest: Outage,
    lists: Lists,
    live_until: u64,
    /// From this second on, the chunks are numbered from this one.
    restart: Option<(u64, u64)>,
    /// The streams the manifest leaves out, and when.
    missing: Vec<(usize, Range<u64>)>,
}

impl Origin {
    fn new(window: u64) -> Self {
        Self {
            window: [window; 2],
            chunk_s: [CHUNK_S; 2],
            fragments: Box::new(|_, _| Answer::Ok),
            manifest: Box::new(|_, _| Answer::Ok),
            lists: Box::new(|_, _, held, _| held),
            live_until: u64::MAX,
            restart: None,
            missing: Vec::new(),
        }
    }

    fn fragments(mut self, outage: impl Fn(usize, u64) -> Answer + 'static) -> Self {
        self.fragments = Box::new(outage);
        self
    }

    fn manifest(mut self, outage: impl Fn(usize, u64) -> Answer + 'static) -> Self {
        self.manifest = Box::new(outage);
        self
    }

    fn lists(
        mut self,
        lists: impl Fn(usize, u64, Range<u64>, u64) -> Range<u64> + 'static,
    ) -> Self {
        self.lists = Box::new(lists);
        self
    }

    /// The chunks of `stream` the origin holds at `at`.
    fn held(&self, stream: usize, at: u64) -> Range<u64> {
        let at = (at / SECOND).min(self.live_until);
        if let Some((second, first)) = self.restart
            && at >= second + self.chunk_s[stream]
        {
            let edge = first + (at - second) / self.chunk_s[stream];
            return first.max(edge.saturating_sub(self.window[stream]))..edge;
        }
        let at = self.restart.map_or(at, |(second, _)| at.min(second));
        let edge = (FIRST_EDGE * CHUNK_S + at) / self.chunk_s[stream];
        edge - self.window[stream]..edge
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Played {
    Chunk {
        stream: usize,
        chunk: u64,
        second: u64,
    },
    Discontinuity,
}

enum Reply {
    Manifest(Option<([Range<u64>; 2], Vec<u8>)>),
    Fragment(Result<Vec<u8>, Option<u16>>),
}

/// The manifest `body` without the `StreamIndex` of `stream`.
fn without(body: Vec<u8>, stream: usize) -> Vec<u8> {
    let kind = ["Type=\"video\"", "Type=\"audio\""][stream];
    let text = String::from_utf8(body).expect("utf8");
    let parts = text.split_inclusive("</StreamIndex>");
    let kept = parts.map(|part| {
        if part.contains(kind) {
            &part[..part.find("<StreamIndex").expect("a stream")]
        } else {
            part
        }
    });
    kept.collect::<String>().into_bytes()
}

struct Sim {
    client: SmoothClient,
    origin: Origin,
    now: u64,
    replies: Vec<(u64, RequestId, Reply)>,
    retries: Vec<(u64, Retry)>,
    /// The newest lists the client was given.
    listed: [Range<u64>; 2],
    manifests: u64,
    /// Second, stream and chunk of each fragment asked for.
    asked: Vec<(u64, usize, u64)>,
    played: Vec<Played>,
    ended: bool,
}

impl Sim {
    fn new(origin: Origin) -> Self {
        let profile = broadcast_core::Profile::Server;
        let config = SmoothClientConfig::new(
            "http://origin.test/Manifest",
            isobmff::Limits::for_profile(profile),
            SmoothTuning::for_profile(profile),
        );
        Self {
            client: SmoothClient::new(config),
            origin,
            now: 0,
            replies: Vec::new(),
            retries: Vec::new(),
            listed: [0..0, 0..0],
            manifests: 0,
            asked: Vec::new(),
            played: Vec::new(),
            ended: false,
        }
    }

    fn serve(&mut self, action: Action) {
        let second = self.now / SECOND;
        match action {
            Action::FetchManifest { id, .. } => {
                let answer = (self.origin.manifest)(VIDEO, second);
                let lists = [VIDEO, AUDIO].map(|stream| {
                    let held = self.origin.held(stream, self.now);
                    (self.origin.lists)(stream, second, held, self.manifests)
                });
                let live = second < self.origin.live_until;
                let mut body = smooth_live::manifest(&lists, self.origin.chunk_s, live);
                for (stream, when) in &self.origin.missing {
                    if when.contains(&second) {
                        body = without(body, *stream);
                    }
                }
                let (wait, ok) = match answer {
                    Answer::Ok => (0, true),
                    Answer::Slow(wait) => (wait, true),
                    Answer::Hang(wait) => (wait, false),
                    Answer::Status(_) | Answer::Lost => (0, false),
                };
                self.manifests += u64::from(ok);
                let reply = Reply::Manifest(ok.then_some((lists, body)));
                self.replies.push((self.now + wait, id, reply));
            }
            Action::FetchFragment {
                id, stream, start, ..
            } => {
                let stream = stream.get();
                let chunk = start / (self.origin.chunk_s[stream] * TICKS_PER_SECOND);
                assert!(
                    self.listed[stream].contains(&chunk),
                    "stream {stream} asked for chunk {chunk} at {second} s, listed {:?}",
                    self.listed[stream]
                );
                self.asked.push((second, stream, chunk));
                let held = self.origin.held(stream, self.now).contains(&chunk);
                let (wait, result) = match (self.origin.fragments)(stream, second) {
                    Answer::Status(status) => (0, Err(Some(status))),
                    Answer::Lost => (0, Err(None)),
                    Answer::Hang(wait) => (wait, Err(None)),
                    Answer::Ok | Answer::Slow(_) if !held => (0, Err(Some(404))),
                    Answer::Ok => (0, Ok(smooth_live::fragment(stream, start))),
                    Answer::Slow(wait) => (wait, Ok(smooth_live::fragment(stream, start))),
                };
                let reply = Reply::Fragment(result);
                self.replies.push((self.now + wait, id, reply));
            }
            _ => panic!("unexpected action"),
        }
    }

    fn deliver(&mut self, id: RequestId, reply: Reply) {
        let at = now(self.now);
        let failure = |status: Option<u16>| FetchFailure {
            status: status.map(code),
        };
        match reply {
            Reply::Manifest(Some((lists, body))) => {
                self.listed = lists;
                self.client.on_manifest(id, &body, at);
            }
            Reply::Manifest(None) => self.client.on_failure(id, failure(None), at),
            Reply::Fragment(Ok(body)) => self.client.on_fragment(id, &body, at),
            Reply::Fragment(Err(status)) => self.client.on_failure(id, failure(status), at),
        }
    }

    fn drain(&mut self) {
        while let Some(output) = self.client.next_output() {
            match output {
                Output::Retry(retry) => {
                    let wait = backoff().delay_for_attempt(retry.attempt() - 1);
                    let wait = u64::try_from(wait.as_micros()).expect("small");
                    self.retries.push((self.now + wait, retry));
                }
                Output::Sample { track, sample } => {
                    let stream = usize::try_from(track.value() - 1).expect("small");
                    let dts = sample.timing.and_then(|t| t.dts()).expect("a time");
                    let dts = u64::try_from(dts).expect("positive");
                    let ticks = self.origin.chunk_s[stream] * TICKS_PER_SECOND;
                    if dts % ticks == 0 {
                        self.played.push(Played::Chunk {
                            stream,
                            chunk: dts / ticks,
                            second: self.now / SECOND,
                        });
                    }
                }
                Output::Discontinuity => self.played.push(Played::Discontinuity),
                Output::Ended => self.ended = true,
                Output::Fatal(error) => panic!("fatal at {} s: {error}", self.now / SECOND),
                _ => {}
            }
        }
    }

    fn run(mut self, seconds: u64) -> Self {
        for _ in 0..100_000 {
            loop {
                let due = |at: u64| at <= self.now;
                if let Some(i) = self.replies.iter().position(|r| due(r.0)) {
                    let (_, id, reply) = self.replies.remove(i);
                    self.deliver(id, reply);
                } else if let Some(i) = self.retries.iter().position(|r| due(r.0)) {
                    let (_, retry) = self.retries.remove(i);
                    self.client.retry(retry);
                } else if let Some(action) = self.client.poll(now(self.now)) {
                    self.serve(action);
                } else {
                    self.drain();
                    break;
                }
                self.drain();
            }
            let next = self
                .replies
                .iter()
                .map(|r| r.0)
                .chain(self.retries.iter().map(|r| r.0))
                .chain(self.client.next_deadline().map(|at| at.as_micros()))
                .min();
            match next {
                Some(at) if at <= seconds * SECOND => self.now = at.max(self.now + 1),
                Some(_) => return self,
                None => {
                    assert!(self.ended, "nothing left to do at {} s", self.now / SECOND);
                    return self;
                }
            }
        }
        panic!("the client never lets time pass");
    }

    fn chunks(&self, stream: usize) -> Vec<(u64, u64)> {
        let of = |p: &Played| match *p {
            Played::Chunk {
                stream: s,
                chunk,
                second,
            } if s == stream => Some((chunk, second)),
            _ => None,
        };
        self.played.iter().filter_map(of).collect()
    }

    fn discontinuities(&self) -> usize {
        let is = |p: &&Played| matches!(p, Played::Discontinuity);
        self.played.iter().filter(is).count()
    }

    /// The first second from `from` on in which `stream` plays.
    fn resumes(&self, stream: usize, from: u64) -> u64 {
        let chunks = self.chunks(stream);
        let at = chunks.iter().find(|(_, second)| *second >= from);
        at.expect("it plays again").1
    }

    /// Nothing is played twice or out of order, and the live edge is reached.
    fn assert_in_order_to_the_edge(&self, label: &str) {
        for stream in [VIDEO, AUDIO] {
            let chunks = self.chunks(stream);
            let ascending = chunks.windows(2).all(|w| w[1].0 > w[0].0);
            assert!(ascending, "{label}: stream {stream} {chunks:?}");
            let edge = self.origin.held(stream, self.now).end;
            let last = chunks.last().expect("plays").0;
            assert!(
                edge - last <= 2,
                "{label}: stream {stream} at {last} of {edge}"
            );
        }
    }

    fn assert_nothing_lost(&self, label: &str) {
        self.assert_in_order_to_the_edge(label);
        for stream in [VIDEO, AUDIO] {
            let chunks = self.chunks(stream);
            let whole = chunks.windows(2).all(|w| w[1].0 == w[0].0 + 1);
            assert!(whole, "{label}: stream {stream} {chunks:?}");
        }
        assert_eq!(self.discontinuities(), 0, "{label}");
    }

    /// The media time in seconds each stream goes on from after its jump.
    fn jumps_to(&self, stream: usize) -> Vec<u64> {
        let chunks = self.chunks(stream);
        let jumps = chunks.windows(2).filter(|w| w[1].0 != w[0].0 + 1);
        jumps
            .map(|w| w[1].0 * self.origin.chunk_s[stream])
            .collect()
    }

    /// Both streams jumped once, to the same time, with the discontinuity between. The two may be
    /// apart by the `hang` in which only one of them was answered.
    fn assert_one_jump_together(&self, label: &str, hang: u64) {
        self.assert_in_order_to_the_edge(label);
        let jumps = [VIDEO, AUDIO].map(|stream| self.jumps_to(stream));
        assert_eq!(jumps[VIDEO].len(), 1, "{label}: {jumps:?}");
        assert_eq!(jumps[AUDIO].len(), 1, "{label}: {jumps:?}");
        let apart = jumps[VIDEO][0].abs_diff(jumps[AUDIO][0]);
        let longest = self.origin.chunk_s.into_iter().max().expect("two");
        assert!(apart <= longest + hang, "{label}: {jumps:?}");
        assert_eq!(self.discontinuities(), 1, "{label}");
        let at = self.played.iter().position(|p| *p == Played::Discontinuity);
        let (before, after) = self.played.split_at(at.expect("one"));
        let ends = |part: &[Played], stream: usize| {
            let of = |p: &Played| matches!(p, Played::Chunk { stream: s, .. } if *s == stream);
            part.iter().filter(|p| of(p)).count()
        };
        for stream in [VIDEO, AUDIO] {
            let chunks = self.chunks(stream);
            let (last, first) = (ends(before, stream) - 1, ends(before, stream));
            assert!(ends(after, stream) > 0, "{label}");
            assert_ne!(chunks[first].0, chunks[last].0 + 1, "{label}: misplaced");
        }
    }
}

const DOWN: u64 = 20;

fn while_down(outage: u64, how: Answer) -> impl Fn(usize, u64) -> Answer + 'static {
    move |_, second| {
        if (DOWN..DOWN + outage).contains(&second) {
            how
        } else {
            Answer::Ok
        }
    }
}

fn hang_s(how: Answer) -> u64 {
    match how {
        Answer::Hang(wait) => wait / SECOND,
        _ => 0,
    }
}

const FAILURES: [Answer; 4] = [
    Answer::Status(404),
    Answer::Status(503),
    Answer::Lost,
    Answer::Hang(5 * SECOND),
];

#[test]
fn a_fragment_outage_of_any_length_is_recovered_from() {
    for how in FAILURES {
        for (window, outage) in [
            (8, 5),
            (8, 10),
            (8, 14),
            (8, 17),
            (8, 20),
            (8, 40),
            (8, 300),
            (30, 20),
            (30, 40),
            (30, 58),
            (30, 70),
            (30, 90),
            (3, 20),
        ] {
            let label = format!("{how:?}, window {} s, outage {outage} s", window * CHUNK_S);
            let origin = Origin::new(window).fragments(while_down(outage, how));
            let sim = Sim::new(origin).run(DOWN + outage + 60);
            sim.assert_in_order_to_the_edge(&label);
            let end = DOWN + outage;
            let hang = hang_s(how);
            for stream in [VIDEO, AUDIO] {
                let wait = sim.resumes(stream, end) - end;
                assert!(
                    wait <= FEW_SECONDS + hang,
                    "{label}: resumes after {wait} s"
                );
            }
            println!(
                "{label}: back after {} s, {} asked for in the outage",
                sim.resumes(VIDEO, end) - end,
                sim.asked
                    .iter()
                    .filter(|a| (DOWN..end).contains(&a.0))
                    .count()
            );
            assert!(sim.discontinuities() <= 1, "{label}: {:?}", sim.played);
            if outage > window * CHUNK_S {
                sim.assert_one_jump_together(&label, hang_s(how));
            }
        }
    }
}

#[test]
fn an_outage_well_within_the_window_loses_nothing() {
    for how in FAILURES {
        for (window, outage) in [(8, 5), (30, 20)] {
            let origin = Origin::new(window).fragments(while_down(outage, how));
            let sim = Sim::new(origin).run(120);
            sim.assert_nothing_lost(&format!("{how:?} {window} {outage}"));
        }
    }
}

#[test]
fn an_outage_of_manifest_and_fragments_is_recovered_from() {
    for how in FAILURES {
        for (window, outage) in [(8, 5), (8, 20), (8, 24), (30, 20)] {
            let label = format!("{how:?}, window {window}, outage {outage}");
            let origin = Origin::new(window)
                .fragments(while_down(outage, how))
                .manifest(while_down(outage, how));
            let sim = Sim::new(origin).run(DOWN + outage + 60);
            sim.assert_in_order_to_the_edge(&label);
            let end = DOWN + outage;
            for stream in [VIDEO, AUDIO] {
                let wait = sim.resumes(stream, end) - end;
                assert!(wait <= 2 * FEW_SECONDS, "{label}: resumes after {wait} s");
            }
            if outage > window * CHUNK_S {
                sim.assert_one_jump_together(&label, hang_s(how));
            } else {
                sim.assert_nothing_lost(&label);
            }
        }
    }
}

/// The stream that has no fault plays on, whole, and is not held up.
#[test]
fn an_outage_of_one_stream_leaves_the_other_alone() {
    for how in FAILURES {
        for failing in [VIDEO, AUDIO] {
            for outage in [20, 60] {
                let label = format!("{how:?}, stream {failing}, {outage} s");
                let down = while_down(outage, how);
                let origin = Origin::new(8).fragments(move |stream, second| {
                    if stream == failing {
                        down(stream, second)
                    } else {
                        Answer::Ok
                    }
                });
                let sim = Sim::new(origin).run(DOWN + outage + 60);
                sim.assert_in_order_to_the_edge(&label);
                let healthy = sim.chunks(1 - failing);
                let whole = healthy.windows(2).all(|w| w[1].0 == w[0].0 + 1);
                assert!(whole, "{label}: {healthy:?}");
                let held_up = healthy.windows(2).map(|w| w[1].1 - w[0].1).max();
                assert!(
                    held_up <= Some(2 * CHUNK_S + hang_s(how)),
                    "{label}: {held_up:?}"
                );
                let end = DOWN + outage;
                let wait = sim.resumes(failing, end) - end;
                assert!(wait <= FEW_SECONDS + 5, "{label}: {wait} s");
                assert_eq!(sim.jumps_to(failing).len(), 1, "{label}");
                assert_eq!(sim.discontinuities(), 1, "{label}");
            }
        }
    }
}

/// Lists only its newest `keep` chunks in the manifests of `short`.
fn shrinks(short: Range<u64>, keep: u64) -> impl Fn(usize, u64, Range<u64>, u64) -> Range<u64> {
    move |_, _, held, manifest| {
        if short.contains(&manifest) {
            held.end - keep..held.end
        } else {
            held
        }
    }
}

#[test]
fn a_manifest_that_shrinks_for_a_refresh_and_grows_again_costs_nothing() {
    for keep in [0, 1, 2, 5] {
        for first in 15..60 {
            let label = format!("{keep} chunks from manifest {first}");
            let origin = Origin::new(8).lists(shrinks(first..first + 1, keep));
            Sim::new(origin).run(60).assert_nothing_lost(&label);
            if keep == 1 || first > 25 {
                continue;
            }
            let outage = if keep == 0 { 6 } else { 8 };
            let failing = Origin::new(8)
                .lists(shrinks(first..first + 1, keep))
                .fragments(while_down(outage, Answer::Status(404)));
            Sim::new(failing).run(60).assert_nothing_lost(&label);
        }
    }
}

#[test]
fn a_window_that_shrinks_for_good_is_believed_in_the_end() {
    let origin = Origin::new(30)
        .fragments(while_down(20, Answer::Status(404)))
        .lists(|_, second, held, _| {
            if second < DOWN + 10 {
                held
            } else {
                held.end - 3..held.end
            }
        });
    let sim = Sim::new(origin).run(100);
    sim.assert_one_jump_together("shrinks for good", 0);
    assert!(sim.resumes(VIDEO, DOWN + 20) <= DOWN + 20 + FEW_SECONDS);
}

/// Each stream goes on where its own window lets it, both within the same few seconds, with one
/// discontinuity between them.
fn assert_both_resume(sim: Sim, end: u64, how: Answer, label: &str) {
    sim.assert_in_order_to_the_edge(label);
    for stream in [VIDEO, AUDIO] {
        let wait = sim.resumes(stream, end) - end;
        assert!(wait <= FEW_SECONDS + hang_s(how), "{label}: {wait} s");
        assert!(sim.jumps_to(stream).len() <= 1, "{label}");
    }
    assert_eq!(sim.discontinuities(), 1, "{label}");
}

#[test]
fn streams_whose_windows_differ_play_whole_and_resume() {
    for window in [[3, 30], [30, 3], [8, 3], [3, 8]] {
        let mut origin = Origin::new(8);
        origin.window = window;
        Sim::new(origin)
            .run(60)
            .assert_nothing_lost(&format!("{window:?}"));
        for how in FAILURES {
            let label = format!("{how:?}, windows {window:?}");
            let mut origin = Origin::new(8).fragments(while_down(20, how));
            origin.window = window;
            assert_both_resume(Sim::new(origin).run(100), DOWN + 20, how, &label);
        }
    }
}

#[test]
fn streams_whose_chunks_differ_in_length_resume() {
    for chunk_s in [[2, 5], [5, 2], [2, 1], [4, 6]] {
        for how in FAILURES {
            let label = format!("{how:?}, chunks of {chunk_s:?} s");
            let mut origin = Origin::new(8).fragments(while_down(70, how));
            origin.chunk_s = chunk_s;
            origin.window = chunk_s.map(|s| 30 / s);
            assert_both_resume(Sim::new(origin).run(150), DOWN + 70, how, &label);
        }
    }
}

fn is_empty_for(
    empty: usize,
    seconds: Range<u64>,
) -> impl Fn(usize, u64, Range<u64>, u64) -> Range<u64> {
    move |stream, second, held, _| {
        if stream == empty && seconds.contains(&second) {
            held.end..held.end
        } else {
            held
        }
    }
}

#[test]
fn a_list_that_is_empty_for_a_while_costs_nothing_the_window_still_holds() {
    for empty in [VIDEO, AUDIO] {
        let label = format!("stream {empty}");
        let origin = Origin::new(8).lists(is_empty_for(empty, 10..22));
        Sim::new(origin).run(60).assert_nothing_lost(&label);
        let failing = Origin::new(8)
            .lists(is_empty_for(empty, 22..28))
            .fragments(while_down(6, Answer::Status(404)));
        Sim::new(failing).run(60).assert_nothing_lost(&label);
    }
}

/// A stream with nothing listed at the join starts at the live edge once it has a list.
#[test]
fn a_list_that_is_empty_at_the_join_starts_at_the_live_edge() {
    for empty in [VIDEO, AUDIO] {
        for window in [8, 500] {
            let mut origin = Origin::new(8).lists(is_empty_for(empty, 0..6));
            origin.window = [window.min(FIRST_EDGE - 1); 2];
            let sim = Sim::new(origin).run(60);
            sim.assert_nothing_lost(&format!("stream {empty}, window {window}"));
            let first = [VIDEO, AUDIO].map(|stream| sim.chunks(stream)[0].0);
            assert_eq!(first[1 - empty], FIRST_EDGE - 3);
            let edge = FIRST_EDGE + 6 / CHUNK_S;
            assert!((edge - 3..edge).contains(&first[empty]), "{first:?}");
        }
    }
}

/// Joining while no fragment is served.
#[test]
fn an_outage_at_the_join_is_recovered_from() {
    for how in FAILURES {
        for failing in [None, Some(VIDEO), Some(AUDIO)] {
            for outage in [10, 40, 120] {
                let label = format!("{how:?}, stream {failing:?}, {outage} s");
                let origin = Origin::new(8).fragments(move |stream, second| {
                    if second < outage && failing.is_none_or(|f| f == stream) {
                        how
                    } else {
                        Answer::Ok
                    }
                });
                let sim = Sim::new(origin).run(outage + 60);
                sim.assert_in_order_to_the_edge(&label);
                for stream in [VIDEO, AUDIO] {
                    let wait = sim.resumes(stream, outage) - outage;
                    assert!(wait <= FEW_SECONDS + 5, "{label}: {wait} s");
                }
            }
        }
    }
}

/// A fetch that is still running when its chunk leaves the window is played if it arrives.
#[test]
fn a_chunk_in_flight_when_it_leaves_the_window_is_played_if_it_arrives() {
    let slow = |stream: usize, second: u64| {
        if stream == VIDEO && second == DOWN {
            Answer::Slow(17 * SECOND)
        } else {
            Answer::Ok
        }
    };
    let sim = Sim::new(Origin::new(8).fragments(slow)).run(100);
    sim.assert_in_order_to_the_edge("slow");
    let (slow_chunk, _) = sim
        .asked
        .iter()
        .find(|a| a.0 >= DOWN && a.1 == VIDEO)
        .map(|a| (a.2, a.0))
        .expect("asked");
    let video = sim.chunks(VIDEO);
    assert!(video.iter().any(|c| c.0 == slow_chunk), "{video:?}");
    assert!(sim.discontinuities() <= 1);
}

#[test]
fn a_chunk_that_hangs_until_it_has_left_the_window_is_given_up() {
    let hung = |stream: usize, second: u64| {
        if stream == VIDEO && second == DOWN {
            Answer::Hang(17 * SECOND)
        } else {
            Answer::Ok
        }
    };
    let sim = Sim::new(Origin::new(8).fragments(hung)).run(100);
    let hung = |a: &&(u64, usize, u64)| a.1 == VIDEO && a.2 == FIRST_EDGE + DOWN / CHUNK_S - 1;
    assert!((1..=2).contains(&sim.asked.iter().filter(hung).count()));
    sim.assert_in_order_to_the_edge("hung");
    assert_eq!(sim.discontinuities(), 1);
}

/// The outage ends at each tenth of a second around the refresh in which the chunk being tried
/// leaves the window.
#[test]
fn an_outage_that_ends_with_a_refresh_plays_nothing_twice() {
    for outage in 10..22 {
        for manifest_wait in [0, SECOND / 10, SECOND / 2, SECOND] {
            for how in FAILURES {
                let label = format!("{how:?}, {outage} s, manifest after {manifest_wait} us");
                let origin = Origin::new(8)
                    .fragments(while_down(outage, how))
                    .manifest(move |_, _| Answer::Slow(manifest_wait));
                let sim = Sim::new(origin).run(100);
                sim.assert_in_order_to_the_edge(&label);
                assert!(sim.discontinuities() <= 1, "{label}: {:?}", sim.played);
                assert_eq!(
                    sim.jumps_to(VIDEO).len(),
                    sim.jumps_to(AUDIO).len(),
                    "{label}"
                );
            }
        }
    }
}

#[test]
fn a_presentation_that_ends_in_an_outage_ends() {
    for how in FAILURES {
        let mut origin =
            Origin::new(8)
                .fragments(while_down(20, how))
                .lists(|_, second, held, _| {
                    if second < 30 {
                        held
                    } else {
                        held.end - 1..held.end
                    }
                });
        origin.live_until = 30;
        let sim = Sim::new(origin).run(300);
        assert!(sim.ended, "{how:?}");
        assert_eq!(sim.discontinuities(), 1, "{how:?}");
    }
}

/// Video of long chunks beside audio of short ones with a window of two, which is often late.
fn long_and_short(video: impl Fn(u64) -> Answer + 'static) -> Origin {
    let mut origin = Origin::new(8).fragments(move |stream, second| match stream {
        VIDEO => video(second),
        _ => Answer::Slow(SECOND * 9 / 10),
    });
    origin.chunk_s = [6, 1];
    origin.window = [8, 2];
    origin
}

/// The other stream breaks at every refresh; that must not take the failing one's chunks away.
#[test]
fn a_stream_beside_one_that_breaks_all_the_time_recovers() {
    for outage in [1, 3, 11, 30, 60] {
        for start in DOWN..DOWN + 6 {
            for (how, manifest_too) in [
                (Answer::Status(503), false),
                (Answer::Lost, true),
                (Answer::Hang(5 * SECOND), false),
            ] {
                let down = move |second: u64| (start..start + outage).contains(&second);
                let mut origin =
                    long_and_short(move |s| if down(s) { how } else { Answer::Slow(SECOND) });
                if manifest_too && outage < 10 {
                    origin = origin.manifest(move |_, s| if down(s) { how } else { Answer::Ok });
                }
                let sim = Sim::new(origin).run(start + outage + 120);
                let label = format!("{how:?} for {outage} s from {start}");
                let wait = sim.resumes(VIDEO, start + outage) - (start + outage);
                assert!(wait <= FEW_SECONDS + 10, "{label}: {wait} s");
                let video = sim.chunks(VIDEO);
                let last = video.last().expect("plays").1;
                assert!(sim.now / SECOND - last <= 14, "{label}: {video:?}");
            }
        }
    }
}

/// The encoder's clock steps forward: the list then has only the new chunks, few at first.
#[test]
fn a_forward_step_is_followed_at_once() {
    for at in 20..24 {
        let mut origin = Origin::new(8);
        origin.restart = Some((at, 50_000));
        let sim = Sim::new(origin).run(60);
        for stream in [VIDEO, AUDIO] {
            let chunks = sim.chunks(stream);
            let new = chunks.iter().find(|c| c.0 >= 50_000).expect("followed");
            assert_eq!(new.0, 50_000, "from the first");
            assert!(new.1 - at <= CHUNK_S + 1, "after {} s", new.1 - at);
        }
        assert_eq!(sim.discontinuities(), 1);
    }
}

/// The old timeline's chunks are not asked for once the list is that of a new one: the origin
/// stub fails the test on any request the newest list does not name.
#[test]
fn a_restart_in_an_outage_asks_only_for_what_is_listed() {
    for at in [22, 25, 31] {
        let mut origin = Origin::new(8).fragments(while_down(20, Answer::Status(404)));
        origin.restart = Some((at, 7));
        let sim = Sim::new(origin).run(100);
        let chunks = sim.chunks(VIDEO);
        assert!(chunks.last().expect("plays").0 < 100, "{chunks:?}");
        assert!(sim.resumes(VIDEO, DOWN + 20) <= DOWN + 20 + FEW_SECONDS);
        assert_eq!(sim.discontinuities(), 1);
    }
}

/// How long a stream may be missing before it is dropped is counted in refreshes, and those come
/// no faster on a slow link than one after each round of fetches.
#[test]
fn a_stream_missing_for_a_while_on_a_slow_link_is_kept() {
    for (from, glitch) in (30..40).flat_map(|from| [(from, 0), (from, 10), (from, 11)]) {
        let mut origin = Origin::new(8).fragments(move |_, second| match second {
            second if second == glitch => Answer::Status(503),
            _ => Answer::Slow(SECOND),
        });
        origin.missing = vec![(AUDIO, from..from + 8)];
        let sim = Sim::new(origin).run(100);
        sim.assert_nothing_lost(&format!("from {from}, glitch {glitch}"));
    }
}

/// Refreshes made because one stream fails do not count against another that is missing.
#[test]
fn a_stream_missing_while_another_fails_is_kept() {
    let origin_with = |failing: bool| {
        let mut origin = Origin::new(30).fragments(move |stream, second| {
            if failing && stream == VIDEO && (DOWN..DOWN + 20).contains(&second) {
                Answer::Status(503)
            } else {
                Answer::Ok
            }
        });
        origin.missing = vec![(AUDIO, DOWN + 2..DOWN + 14)];
        origin
    };
    Sim::new(origin_with(true)).run(100).assert_nothing_lost("");
    let alone = Sim::new(origin_with(false)).run(100);
    assert!(alone.chunks(AUDIO).last().expect("played").1 <= DOWN + 2);
}

/// An event that ends while its last chunks fail is played to its end, with what can be had.
#[test]
fn an_event_that_ends_in_an_outage_is_no_error() {
    for how in [Answer::Status(503), Answer::Status(404), Answer::Lost] {
        for outage in [16, 20, 30, 40, 60] {
            let mut origin = Origin::new(8).fragments(while_down(outage, how));
            origin.live_until = DOWN + outage / 2;
            let edge = origin.held(VIDEO, origin.live_until * SECOND).end;
            let sim = Sim::new(origin).run(600);
            assert!(sim.ended, "{how:?}, {outage} s");
            if outage <= 30 {
                for stream in [VIDEO, AUDIO] {
                    let last = sim.chunks(stream).last().expect("plays").0;
                    assert_eq!(last, edge - 1, "{how:?}, {outage} s, stream {stream}");
                }
            }
        }
    }
}

/// Fetches are under way when it starts. The manifest is asked for while they fail, and its
/// failures then do not count: the session has the full number of tries once nothing else is left.
#[test]
fn an_outage_of_everything_on_a_slow_link_is_survived() {
    let slow = 1_600_000;
    for outage in [25, 40] {
        for start in DOWN + 1..DOWN + 4 {
            let down = move |second: u64| (start..start + outage).contains(&second);
            let origin = Origin::new(30)
                .fragments(move |_, s| {
                    if down(s) {
                        Answer::Hang(slow)
                    } else {
                        Answer::Slow(slow)
                    }
                })
                .manifest(move |_, s| if down(s) { Answer::Lost } else { Answer::Ok });
            let sim = Sim::new(origin).run(200);
            let label = format!("{outage} s from {start}");
            for stream in [VIDEO, AUDIO] {
                let wait = sim.resumes(stream, start + outage) - (start + outage);
                assert!(wait <= FEW_SECONDS + 2, "{label}: {wait} s");
            }
        }
    }
}

/// Giving up a chunk does not start the caller's backoff again.
#[test]
fn a_short_window_does_not_make_more_requests_of_a_failing_server() {
    let count = |window: u64| {
        let origin = Origin::new(window).fragments(while_down(120, Answer::Status(503)));
        let sim = Sim::new(origin).run(DOWN + 120);
        sim.asked.iter().filter(|a| a.0 >= DOWN).count()
    };
    assert!(count(2) <= count(100) + 4, "{} {}", count(2), count(100));
}

/// A chunk that has left a short window meanwhile is looked up before it is asked for again: a
/// server that answers 404 gets hardly more requests than one that answers 503.
#[test]
fn a_short_window_does_not_make_more_requests_of_a_server_that_has_nothing() {
    let count = |window: u64, status: u16| {
        let origin = Origin::new(window).fragments(while_down(120, Answer::Status(status)));
        let sim = Sim::new(origin).run(DOWN + 120);
        let asked = sim.asked.iter().filter(|a| a.0 >= DOWN).count();
        (asked, sim.manifests)
    };
    let ((missing, manifests), (failing, _)) = (count(2, 404), count(2, 503));
    println!("{missing} and {manifests} manifests, {failing}");
    assert!(4 * missing <= 5 * failing, "{missing} {failing}");
}

/// Playback goes on as far behind the newest chunk as a live join, not at the end of the window.
#[test]
fn a_lost_stream_joins_the_live_edge() {
    let origin = Origin::new(30).fragments(while_down(70, Answer::Status(404)));
    let sim = Sim::new(origin).run(120);
    let (first, second) = *sim
        .chunks(VIDEO)
        .iter()
        .find(|c| c.1 >= DOWN + 70)
        .expect("plays again");
    let newest = sim.origin.held(VIDEO, second * SECOND).end - 1;
    let lost = sim.asked.iter().find(|a| a.1 == VIDEO && a.2 == first);
    let joined_at = lost.expect("asked").0;
    let edge_then = sim.origin.held(VIDEO, joined_at * SECOND).end - 1;
    assert!(
        (1..=3).contains(&(edge_then - first)),
        "{first} of {edge_then}"
    );
    assert!(newest >= edge_then);
}

/// Every try that counts is made once nothing else is left to fetch.
#[test]
fn a_manifest_that_fails_while_fragments_do_gets_all_its_tries_afterwards() {
    let origin = Origin::new(30)
        .fragments(|stream, second| {
            if stream == VIDEO && (DOWN..DOWN + 45).contains(&second) {
                Answer::Lost
            } else {
                Answer::Ok
            }
        })
        .manifest(|_, second| {
            if (DOWN + 1..DOWN + 45).contains(&second) {
                Answer::Lost
            } else {
                Answer::Ok
            }
        });
    let sim = Sim::new(origin).run(120);
    assert!(sim.resumes(VIDEO, DOWN + 45) <= DOWN + 45 + FEW_SECONDS);
}

/// The wait of a chunk that was given up does not cut that of the one after it short.
#[test]
fn a_chunk_given_up_leaves_no_early_retry_behind() {
    for window in [3, 4, 8] {
        let origin = Origin::new(window).fragments(while_down(120, Answer::Status(404)));
        let sim = Sim::new(origin).run(DOWN + 120);
        let asked = |a: &&(u64, usize, u64)| a.0 >= DOWN + 20 && a.1 == VIDEO;
        let asked: Vec<_> = sim.asked.iter().filter(asked).collect();
        assert!(asked.len() <= 80, "window {window}: {}", asked.len());
    }
}

/// A try that is slow, not dead, is played when it arrives, also when the chunk has left the
/// window in the meantime.
#[test]
fn a_slow_retry_that_leaves_the_window_is_played_if_it_arrives() {
    let origin = Origin::new(8).fragments(|stream, second| match (stream, second) {
        (VIDEO, DOWN) => Answer::Status(503),
        (VIDEO, second) if (DOWN + 1..DOWN + 3).contains(&second) => Answer::Slow(16 * SECOND),
        _ => Answer::Ok,
    });
    let sim = Sim::new(origin).run(100);
    sim.assert_in_order_to_the_edge("slow retry");
    let tried = FIRST_EDGE + DOWN / CHUNK_S - 1;
    let video = sim.chunks(VIDEO);
    assert!(video.iter().any(|c| c.0 == tried), "{video:?}");
}

/// The manifest is back, and names more audio than the link brings in a minute, while the last try
/// of a video chunk that has left the window still fails. Video does not wait for the audio.
#[test]
fn a_stream_that_catches_up_does_not_hold_back_the_other() {
    let slow = 3_600_000;
    for end in 248..256 {
        let mut origin = Origin::new(30)
            .fragments(move |stream, second| {
                if stream == VIDEO && (132..end).contains(&second) {
                    Answer::Hang(slow)
                } else {
                    Answer::Slow(slow)
                }
            })
            .manifest(|_, second| {
                if (132..251).contains(&second) {
                    Answer::Lost
                } else {
                    Answer::Ok
                }
            });
        origin.chunk_s = [4, 4];
        let sim = Sim::new(origin).run(330);
        let wait = sim.resumes(VIDEO, end) - end;
        assert!(wait <= 20, "until {end}: {wait} s");
        let video = sim.chunks(VIDEO);
        let played = video.iter().map(|c| c.1).filter(|second| *second >= end);
        let played: Vec<u64> = played.chain([330]).collect();
        let longest = played.windows(2).map(|w| w[1] - w[0]).max();
        assert!(longest <= Some(16), "until {end}: {video:?}");
    }
}

#[test]
fn a_live_client_with_no_stream_left_still_asks_for_the_manifest() {
    let mut origin = Origin::new(8);
    origin.missing = vec![(VIDEO, 20..200), (AUDIO, 20..200)];
    let sim = Sim::new(origin).run(60);
    assert!(sim.now > 50 * SECOND);
}
