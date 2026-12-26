//! A live packager whose media time goes back within one Period, or that gives a new Period the
//! `@id` of the one before, behind edges that may serve older copies of its MPD (#5258).

use std::cell::RefCell;
use std::rc::Rc;

use broadcast_net::failures::Failure;

use super::synth::{MPD_URL, Pool};
use super::world::{HttpReq, HttpResp, MICROS, Origin, Outcome, xs_datetime_ms};

pub const UTC_URL: &str = "http://utc.test/xsdate";
pub const SEGMENT_US: i64 = 2 * MICROS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    None,
    /// The media time goes back by this many segments. `listed` keeps the segments before it in
    /// the list, as Shaka Packager and nginx-rtmp do.
    Back {
        segments: i64,
        listed: bool,
    },
    /// The media time starts at 0 again every so many segments, all in one list.
    Loop(i64),
    /// The old Period is replaced by a new one of the same `@id`.
    SamePeriodId,
    /// The same, with the old Period still listed until its segments leave the window.
    TwoPeriodsOfOneId,
    /// The Period ends and the next one, of another `@id`, is listed this many segments later.
    NextPeriod {
        late: i64,
    },
}

/// What is wrong with a malformed list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// A last segment at time 0 that does not exist.
    StrayZero,
    /// An earlier segment is listed again at the end.
    Repeated,
    Reversed,
    /// The newest segments come first.
    Rotated,
}

/// The segments answered, in order: `(audio, segment)`.
pub type Served = Rc<RefCell<Vec<(bool, i64)>>>;

pub struct GoesBack {
    pub ast_us: i64,
    pub window: i64,
    /// The first segment after the change.
    pub at: i64,
    pub change: Change,
    /// The first segment with the old media times again.
    pub returns_at: i64,
    /// How many segments each MPD answer in turn is behind.
    pub behind: Vec<i64>,
    /// While these are the newest segments, only the copy furthest behind answers.
    pub only_copies: core::ops::Range<i64>,
    /// From this segment on no MPD changes any more.
    pub frozen_from: i64,
    /// Whether a copy states its own `@publishTime`, not that of the MPD it copies.
    pub stamped: bool,
    /// The lists of the MPDs answered from the first of these segments until the second are
    /// malformed, all of them or every second one.
    pub malformed: Option<(Fault, i64, i64)>,
    /// The packager makes no segment for this many, from [`Self::at`] on.
    pub pause: i64,
    /// How far `@publishTime` goes back at the change, in seconds.
    pub published_back: i64,
    /// Whether every MPD lists its last Period twice.
    pub period_twice: bool,
    pub served: Served,
    pool: Pool,
    mpds: usize,
}

impl GoesBack {
    pub fn new(ast_us: i64, window: i64, at: i64, change: Change) -> Self {
        Self {
            ast_us,
            window,
            at,
            change,
            returns_at: i64::MAX,
            behind: vec![0],
            only_copies: i64::MAX..i64::MAX,
            frozen_from: i64::MAX,
            stamped: false,
            malformed: None,
            pause: 0,
            published_back: 0,
            period_twice: false,
            served: Served::default(),
            pool: Pool::load(),
            mpds: 0,
        }
    }

    /// The media time of `segment`, in segments.
    fn media_index(&self, segment: i64) -> i64 {
        match self.change {
            Change::Back { segments, .. } if (self.at..self.returns_at).contains(&segment) => {
                segment - segments
            }
            Change::Loop(length) if segment >= self.at => (segment - self.at) % length,
            Change::SamePeriodId | Change::TwoPeriodsOfOneId | Change::NextPeriod { .. }
                if segment >= self.at =>
            {
                segment - self.at
            }
            _ => segment,
        }
    }

    fn complete(&self, at_us: i64) -> i64 {
        let segments = at_us / SEGMENT_US;
        if segments < self.at {
            segments
        } else {
            (segments - self.pause).max(self.at)
        }
    }

    /// The media times of a list, in segments.
    fn times(&self, listed: core::ops::Range<i64>) -> Vec<i64> {
        let last = listed.end - 1;
        let mut times: Vec<i64> = listed.map(|segment| self.media_index(segment)).collect();
        let faulty = |(_, from, until): &(Fault, i64, i64)| {
            (*from..*until).contains(&last) && (until - from == 1 || last % 2 == 0)
        };
        match self.malformed.filter(faulty).map(|(fault, ..)| fault) {
            Some(Fault::StrayZero) => times.push(0),
            Some(Fault::Repeated) => times.push(times[times.len() / 2]),
            Some(Fault::Reversed) => times.reverse(),
            Some(Fault::Rotated) => times.rotate_right(2),
            None => {}
        }
        times
    }

    fn listed(&self, complete: i64) -> core::ops::Range<i64> {
        let first = (complete - self.window).max(0);
        let changed = [self.returns_at, self.at]
            .into_iter()
            .find(|at| complete > *at);
        match (self.change, changed) {
            (Change::None | Change::Loop(_) | Change::Back { listed: true, .. }, _) | (_, None) => {
                first..complete
            }
            (_, Some(at)) => first.max(at)..complete,
        }
    }

    fn mpd(&self, complete: i64, published: i64) -> String {
        let end = self.at * SEGMENT_US / MICROS;
        let (ended, new_period, id) = match self.change {
            Change::SamePeriodId => (false, complete > self.at, "P0"),
            Change::TwoPeriodsOfOneId => (complete > self.at, complete > self.at, "P0"),
            Change::NextPeriod { late } => (complete > self.at, complete > self.at + late, "P1"),
            _ => (false, false, "P0"),
        };
        let start = if new_period { end } else { 0 };
        let mut periods = String::new();
        let first = (complete - self.window).max(0);
        if ended && (first < self.at || !new_period) {
            let duration = format!(r#" duration="PT{end}S""#);
            periods += &self.period("P0", first.min(self.at)..self.at, 0, &duration);
        }
        if new_period || !ended {
            let id = if new_period { id } else { "P0" };
            for _ in 0..1 + usize::from(self.period_twice) {
                periods += &self.period(id, self.listed(complete), start, "");
            }
        }
        format!(
            r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" profiles="urn:mpeg:dash:profile:isoff-live:2011" type="dynamic" availabilityStartTime="{}" publishTime="{}" minimumUpdatePeriod="PT2S" timeShiftBufferDepth="PT{}S" suggestedPresentationDelay="PT6S" minBufferTime="PT2S" maxSegmentDuration="PT2S">{periods}<UTCTiming schemeIdUri="urn:mpeg:dash:utc:http-xsdate:2014" value="{UTC_URL}"/></MPD>"#,
            xs_datetime_ms(self.ast_us),
            xs_datetime_ms(self.ast_us + published),
            self.window * SEGMENT_US / MICROS,
        )
    }

    fn period(
        &self,
        id: &str,
        listed: core::ops::Range<i64>,
        start: i64,
        duration: &str,
    ) -> String {
        let times = self.times(listed);
        let set = |kind: &str, codecs: &str, timescale: i64| {
            let d = SEGMENT_US / MICROS * timescale;
            let entries: String = times
                .iter()
                .map(|time| format!(r#"<S t="{}" d="{d}"/>"#, time * d))
                .collect();
            format!(
                r#"<AdaptationSet contentType="{kind}" mimeType="{kind}/mp4" segmentAlignment="true" startWithSAP="1"><SegmentTemplate timescale="{timescale}" media="seg/{kind}/$Time$.m4s" initialization="seg/{kind}/init.mp4"><SegmentTimeline>{entries}</SegmentTimeline></SegmentTemplate><Representation id="{kind}" codecs="{codecs}" bandwidth="62440"/></AdaptationSet>"#
            )
        };
        format!(
            r#"<Period id="{id}" start="PT{start}S"{duration}>{}{}</Period>"#,
            set("video", "avc1.4d400d", 90_000),
            set("audio", "mp4a.40.2", 48_000),
        )
    }

    fn answer_mpd(&mut self, at_us: i64) -> HttpResp {
        let complete = self.complete(at_us).min(self.frozen_from);
        let behind = if self.only_copies.contains(&complete) {
            self.behind.iter().copied().max()
        } else {
            self.behind.get(self.mpds % self.behind.len()).copied()
        }
        .unwrap_or(0);
        self.mpds += 1;
        let copied = self
            .complete(at_us - behind * SEGMENT_US)
            .min(self.frozen_from - behind);
        let published = if self.stamped {
            at_us
        } else {
            at_us - behind * SEGMENT_US
        } - if copied > self.at {
            self.published_back * MICROS
        } else {
            0
        };
        HttpResp::ok(self.mpd(copied, published).into_bytes())
    }
}

impl Origin for GoesBack {
    fn serve(&mut self, at_utc_us: i64, req: &HttpReq) -> Outcome {
        if req.url == UTC_URL {
            return Outcome::Resp(HttpResp::ok(xs_datetime_ms(at_utc_us).into_bytes()));
        }
        let at_us = at_utc_us - self.ast_us;
        if req.url == MPD_URL {
            return Outcome::Resp(self.answer_mpd(at_us));
        }
        let mut parts = req.url.rsplit('/');
        let (Some(file), Some(kind)) = (parts.next(), parts.next()) else {
            return Outcome::Fail(Failure::Transport);
        };
        let audio = kind == "audio";
        let (init, media, timescale) = if audio {
            (&self.pool.audio_init, &self.pool.audio, 48_000)
        } else {
            (&self.pool.video_init, &self.pool.video, 90_000)
        };
        if file == "init.mp4" {
            return Outcome::Resp(HttpResp::ok(init.clone()));
        }
        let Some(time) = file
            .strip_suffix(".m4s")
            .and_then(|t| t.parse::<i64>().ok())
        else {
            return Outcome::Fail(Failure::Transport);
        };
        let index = time * MICROS / timescale / SEGMENT_US;
        let complete = self.complete(at_us);
        let segment = (0..complete).rev().find(|s| self.media_index(*s) == index);
        match segment {
            Some(segment) => {
                self.served.borrow_mut().push((audio, segment));
                let body = &media[segment as usize % media.len()];
                Outcome::Resp(HttpResp::ok(body.clone()))
            }
            None => Outcome::Resp(HttpResp::status(404)),
        }
    }
}
