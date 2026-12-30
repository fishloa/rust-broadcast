//! What a DASH player learns from a live MPD and nothing else: which segments there are, where
//! each is presented and when it may be asked for. Written from the standard
//! (`private/specs-verified/dash/23009-1-2026/05-3-9-5-segment-information-derivation.md`,
//! `05-3-9-6-segment-timeline.md` and `05-3-2-period.md`), never from the code that renders the MPD.

use broadcast_core::ParseWith;
use broadcast_dash::{Mpd, Period};
use test_harness::dash::timeline::listed_segments;

/// Times are seconds on the presentation timeline, whose zero is `MPD@availabilityStartTime`.
pub struct View {
    pub published: Option<jiff::Timestamp>,
    pub depth: f64,
    pub periods: Vec<Span>,
    pub offers: Vec<Offer>,
}

/// One Period: `end` is set when the MPD states its `@duration`.
pub struct Span {
    pub id: String,
    pub start: f64,
    pub end: Option<f64>,
}

/// One Representation in one Period.
pub struct Offer {
    pub period: String,
    pub set: Option<u64>,
    pub init: String,
    pub scale: f64,
    /// `@presentationTimeOffset`, `None` as absent.
    pub offset: Option<u64>,
    pub start: f64,
    /// How long before its end a segment may be asked for: `@availabilityTimeOffset`.
    pub ahead: f64,
    /// The segments of the `SegmentTimeline`.
    pub entries: Vec<Entry>,
    /// Without one, `@startNumber` and `@duration`.
    pub nominal: Option<(u64, f64)>,
    pub media: String,
}

pub struct Entry {
    pub number: u64,
    pub start: f64,
    pub end: f64,
}

impl Offer {
    /// Where media time `ticks` is presented.
    pub fn presents(&self, ticks: i64) -> f64 {
        self.start + (ticks as f64 - self.offset.unwrap_or(0) as f64) / self.scale
    }

    pub fn url(&self, number: u64) -> String {
        self.media.replace("$Number$", &number.to_string())
    }

    pub fn entry(&self, number: u64) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.number == number)
    }

    /// The newest number a player computes from `@duration` at `now`.
    pub fn nominal_number(&self, now: f64) -> Option<u64> {
        let (first, lasting) = self.nominal?;
        let ended = ((now - self.start) / lasting).floor();
        (ended >= 1.0).then(|| first + ended as u64 - 1)
    }
}

impl View {
    pub fn read(xml: &str) -> Self {
        let mpd = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
            .unwrap_or_else(|error| panic!("{error}: {xml}"));
        let seconds = |of: Option<std::time::Duration>| of.unwrap_or_default().as_secs_f64();
        let periods = mpd.periods.iter().map(|period| Span {
            id: period.id.clone().unwrap_or_default().to_string(),
            start: seconds(period.start),
            end: period
                .duration
                .map(|_| seconds(period.start) + seconds(period.duration)),
        });
        View {
            published: mpd.publish_time,
            depth: seconds(mpd.time_shift_buffer_depth),
            periods: periods.collect(),
            offers: mpd.periods.iter().flat_map(offers).collect(),
        }
    }
}

fn offers(period: &Period) -> Vec<Offer> {
    let start = period.start.unwrap_or_default().as_secs_f64();
    let mut offers = Vec::new();
    for set in &period.adaptation_sets {
        for representation in &set.representations {
            let template = representation
                .segment
                .template
                .as_ref()
                .expect("a SegmentTemplate");
            let base = &template.multi.base;
            let named = |name: &Option<String>| {
                let name = name.as_deref().expect("a template");
                name.replace("$RepresentationID$", representation.id.as_str())
            };
            let mut offer = Offer {
                period: period.id.clone().unwrap_or_default().to_string(),
                set: set.id,
                init: named(&template.initialization),
                media: named(&template.media),
                scale: f64::from(base.effective_timescale().get()),
                offset: base.presentation_time_offset,
                start,
                ahead: base.availability_time_offset.unwrap_or(0.0),
                entries: Vec::new(),
                nominal: None,
            };
            if template.multi.timeline.is_some() {
                let listed = listed_segments(template).into_iter().map(|segment| Entry {
                    number: segment.number,
                    start: offer.presents(segment.t as i64),
                    end: offer.presents((segment.t + segment.d) as i64),
                });
                offer.entries = listed.collect();
            } else {
                let lasting = template.multi.duration.expect("@duration") as f64 / offer.scale;
                offer.nominal = Some((template.multi.start_number.unwrap_or(1), lasting));
            }
            offers.push(offer);
        }
    }
    offers
}
