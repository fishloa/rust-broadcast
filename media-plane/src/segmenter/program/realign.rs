//! Keeps the tracks of a programme on one timeline when the source's own
//! timeline jumps.
//!
//! The segmenters, the separate audio renditions and the subtitle renditions
//! cut by comparing decode times, so a source that goes back would leave a
//! rendition waiting for a time that never comes. The watched track (video, or
//! the first audio track) decides that there is a jump: from there its samples
//! go on where the content before the jump ended. The other tracks may cross
//! the jump earlier or later. Each keeps the old line until a sample of its own
//! is nearer to the new one, and a track that crosses first waits, bounded, for
//! the watched track to say whether there is a jump at all.

use std::collections::{HashMap, VecDeque};

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale};
use transmux::Sample;
use transmux::TimelineJumpConfig;

#[derive(Debug, Clone, Copy)]
struct Line {
    raw_end_us: i128,
    offset_us: i128,
    epoch: u64,
}

#[derive(Debug)]
struct Waiting {
    track: TrackId,
    timescale: Timescale,
    sample: Sample,
    raw_us: i128,
    crossed: Option<Crossed>,
}

/// Which way a track went that left its line before the watched track did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Crossed {
    Back,
    Forward,
}

#[derive(Debug)]
pub(super) struct Realign {
    thresholds: Option<TimelineJumpConfig>,
    max_waiting: usize,
    epoch: u64,
    offset_us: i128,
    watched_us: Option<i128>,
    before_jump_us: i128,
    lines: HashMap<TrackId, Line>,
    waiting: VecDeque<Waiting>,
    waiting_since_us: i128,
    waiting_epoch: u64,
}

fn us(ticks: i64, timescale: Timescale) -> i128 {
    rescale(
        i128::from(ticks),
        timescale,
        Timescale::MICROS,
        Rounding::Nearest,
    )
}

fn time_us(sample: &Sample, timescale: Timescale) -> Option<i128> {
    let timing = sample.timing?;
    timing
        .dts()
        .or(timing.pts())
        .map(|ticks| us(ticks, timescale))
}

fn end_us(sample: &Sample, timescale: Timescale, start_us: i128) -> i128 {
    let duration = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
    start_us + us(i64::from(duration), timescale)
}

fn shift(sample: &mut Sample, by_us: i128, timescale: Timescale) {
    let ticks = rescale(by_us, Timescale::MICROS, timescale, Rounding::Nearest);
    if let Some(timing) = sample.timing.as_mut() {
        timing.shift(i64::try_from(ticks).unwrap_or(0));
    }
}

fn span_us(span: std::time::Duration) -> i128 {
    i128::try_from(span.as_micros()).unwrap_or(i128::MAX)
}

impl Realign {
    pub(super) fn new(thresholds: Option<TimelineJumpConfig>, max_waiting: usize) -> Self {
        Self {
            thresholds,
            max_waiting,
            epoch: 0,
            offset_us: 0,
            watched_us: None,
            before_jump_us: 0,
            lines: HashMap::new(),
            waiting: VecDeque::new(),
            waiting_since_us: 0,
            waiting_epoch: 0,
        }
    }

    pub(super) fn has_seen(&self, track: TrackId) -> bool {
        self.lines.contains_key(&track)
    }

    /// Places a sample of the watched track; `jump` says that it opens a new
    /// timeline.
    pub(super) fn watched(
        &mut self,
        track: TrackId,
        sample: &mut Sample,
        timescale: Timescale,
        jump: bool,
    ) {
        let Some(raw_us) = time_us(sample, timescale) else {
            return;
        };
        if jump && let Some(line) = self.lines.get(&track) {
            self.offset_us = line.raw_end_us + line.offset_us - raw_us;
            self.before_jump_us = line.raw_end_us;
            self.epoch += 1;
        }
        self.watched_us = Some(raw_us);
        self.put(track, sample, timescale, raw_us, self.offset_us, self.epoch);
    }

    /// Places a sample of any other track. `None` when it has to wait:
    /// [`Self::settled`] hands it back.
    pub(super) fn other(
        &mut self,
        track: TrackId,
        mut sample: Sample,
        timescale: Timescale,
    ) -> Option<Sample> {
        let Some(raw_us) = time_us(&sample, timescale) else {
            return Some(sample);
        };
        let queued = self.waiting.iter().any(|w| w.track == track);
        let crossed = self.crossed_first(track, raw_us);
        if queued || crossed.is_some() {
            if self.waiting.is_empty() {
                self.waiting_epoch = self.epoch;
                self.waiting_since_us = self.watched_us.unwrap_or(raw_us);
            }
            self.waiting.push_back(Waiting {
                track,
                timescale,
                sample,
                raw_us,
                crossed,
            });
            return None;
        }
        self.follow(track, &mut sample, timescale, raw_us);
        Some(sample)
    }

    /// The waiting samples in order, once the watched track has shown which
    /// timeline they are on or has gone on for too long without doing so.
    pub(super) fn settled(&mut self) -> Vec<(TrackId, Sample)> {
        let slack = self.slack_us();
        let gone_on = self
            .watched_us
            .is_some_and(|watched| (watched - self.waiting_since_us).abs() > slack);
        let followed = self.waiting.iter().any(|w| {
            w.crossed == Some(Crossed::Forward)
                && self
                    .watched_us
                    .is_some_and(|watched| (watched - w.raw_us).abs() <= slack)
        });
        if self.epoch != self.waiting_epoch
            || gone_on
            || followed
            || self.waiting.len() > self.max_waiting
        {
            self.release()
        } else {
            Vec::new()
        }
    }

    pub(super) fn release(&mut self) -> Vec<(TrackId, Sample)> {
        std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|w| {
                let mut sample = w.sample;
                self.follow(w.track, &mut sample, w.timescale, w.raw_us);
                (w.track, sample)
            })
            .collect()
    }

    fn slack_us(&self) -> i128 {
        self.thresholds.map_or(0, |t| span_us(t.forward_slack))
    }

    fn crossed_first(&self, track: TrackId, raw_us: i128) -> Option<Crossed> {
        let thresholds = self.thresholds?;
        let line = self.lines.get(&track)?;
        let watched = self.watched_us?;
        if line.epoch != self.epoch {
            return None;
        }
        let step = raw_us - line.raw_end_us;
        let slack = span_us(thresholds.forward_slack);
        if step < -span_us(thresholds.backward) {
            Some(Crossed::Back)
        } else if step > slack && (raw_us - watched).abs() > slack {
            Some(Crossed::Forward)
        } else {
            None
        }
    }

    fn follow(&mut self, track: TrackId, sample: &mut Sample, timescale: Timescale, raw_us: i128) {
        let on_old = self.lines.get(&track).copied().filter(|line| {
            let watched = self.watched_us.unwrap_or(raw_us);
            line.epoch != self.epoch
                && (raw_us - self.before_jump_us).abs() < (raw_us - watched).abs()
        });
        let (offset_us, epoch) = on_old.map_or((self.offset_us, self.epoch), |line| {
            (line.offset_us, line.epoch)
        });
        self.put(track, sample, timescale, raw_us, offset_us, epoch);
    }

    fn put(
        &mut self,
        track: TrackId,
        sample: &mut Sample,
        timescale: Timescale,
        raw_us: i128,
        offset_us: i128,
        epoch: u64,
    ) {
        self.lines.insert(
            track,
            Line {
                raw_end_us: end_us(sample, timescale, raw_us),
                offset_us,
                epoch,
            },
        );
        if offset_us != 0 {
            shift(sample, offset_us, timescale);
        }
    }
}
