//! The channel schedule: an ordered list of entries (programme / ad / slate).
//!
//! The wire/data format here is deliberately **ours to define** — issue
//! [#748](https://github.com/fishloa/rust-broadcast/issues/748)'s
//! design-decision comment: SCTE 224 (ESNI) covers policy/blackout
//! signalling, not channel assembly, and adopting it would be cargo-culting a
//! standard that does not answer this question. There is no applicable open
//! standard for "ordered list of sources with planned starts" to transcribe,
//! so [`Schedule`] is a plain in-memory model, not a wire type: it has no
//! `Parse`/`Serialize` pair, and it is deliberately minimal — enough to plan
//! [transitions](crate::transition) and the SCTE-35 cues they imply, nothing
//! about rights, geography, or blackout rules.

use crate::error::{Error, Result};
use alloc::string::String;
use alloc::vec::Vec;

use broadcast_core::timescale::{Rounding, Timescale, rescale_u64};

/// A media position: ticks on the schedule's own timescale.
///
/// A tick count alone does not name an instant; the timescale it is counted
/// in travels with it, so a playhead cannot be read as one clock's ticks
/// while it was produced on another's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Playhead {
    /// Ticks since the schedule's start.
    pub ticks: u64,
    /// Ticks per second.
    pub timescale: Timescale,
}

impl Playhead {
    /// The position `ticks` into a schedule counted `timescale` ticks per second.
    #[must_use]
    pub fn new(ticks: u64, timescale: Timescale) -> Self {
        Self { ticks, timescale }
    }
}

/// What kind of content a [`ScheduleEntry`] carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum EntryKind {
    /// Regular programme content.
    Programme,
    /// An advertisement — a scheduled ad-break asset.
    Ad,
    /// Filler/slate content played when nothing else is scheduled (e.g. a
    /// hold slide, or gap-filler between programme and ad).
    Slate,
}

impl EntryKind {
    /// Stable label.
    pub fn name(&self) -> &'static str {
        match self {
            EntryKind::Programme => "programme",
            EntryKind::Ad => "ad",
            EntryKind::Slate => "slate",
        }
    }
}
broadcast_core::impl_spec_display!(EntryKind);

/// Caller-supplied opaque identity for a source's codec configuration (its
/// `avcC`/`hvcC`/`esds`, etc.), used only for equality comparison.
///
/// This crate never parses codec-configuration bitstreams — the "no
/// transcoding or conforming" non-goal in issue #748's design decision — so
/// it cannot compute this itself. The caller (whatever demuxed the source,
/// e.g. `transmux`'s init-segment parsing) computes a stable fingerprint of
/// its own config and passes it here; a change in fingerprint between
/// consecutive entries is exactly what
/// [`TransitionPlan::discontinuity`](crate::transition::TransitionPlan::discontinuity)
/// treats as a discontinuity to signal downstream (e.g. via
/// `broadcast_hls::mark_init_discontinuities`) — never something this crate
/// re-encodes or conforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CodecConfigId(u64);

impl CodecConfigId {
    /// Build a caller-chosen config fingerprint.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// The caller-chosen fingerprint.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One entry in the schedule: a source, its kind, and when it is planned to
/// start on the shared channel timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ScheduleEntry {
    /// Caller-chosen identity for the source this entry plays (e.g. an asset
    /// id or URI) — opaque to this crate beyond equality/display.
    pub id: String,
    /// What kind of content this entry is.
    pub kind: EntryKind,
    /// The channel-timeline instant this entry is scheduled to start at, in
    /// the caller's clock unit.
    ///
    /// [`Schedule`]/[`crate::transition::TransitionPlan`] themselves never
    /// interpret this unit — the rebase arithmetic is unit-agnostic. But if
    /// this value (via [`crate::transition::TransitionPlan::rebase`]) ends up
    /// passed to [`crate::scte35::build_splice_insert`] to emit a SCTE-35 cue,
    /// it **must** already be 90 kHz ticks: `splice_time()`/`break_duration()`
    /// are fixed 90 kHz fields (ANSI/SCTE 35 2023r1 §9.8.1/§9.8.2), and
    /// `build_splice_insert` takes a `broadcast_common::clock33::Clock33`,
    /// which validates the 33-bit range but not the unit — a 27 MHz or
    /// millisecond channel clock produces a technically well-formed but
    /// silently wrong-by-a-fixed-factor cue (PLAY-W1, #1126). Convert with
    /// `scte35_splice::time::duration_to_ticks`/`ticks_to_duration` first if
    /// the channel clock isn't already 90 kHz.
    pub planned_start: u64,
    /// The PTS value the source's own first presented sample carries, in the
    /// same clock unit as [`Self::planned_start`] (and subject to the same
    /// 90 kHz requirement before it reaches [`crate::scte35`]). Needed to
    /// compute the PTS-rebase offset at the transition into this entry — see
    /// [`crate::transition`].
    pub source_start_pts: u64,
    /// Codec-config identity, for discontinuity detection at the transition
    /// into this entry.
    pub codec_config: CodecConfigId,
}

/// An ordered schedule: entries strictly increasing by `planned_start`.
///
/// This crate does not sort entries for you — [`Schedule::push`] rejects an
/// out-of-order entry immediately, so a caller building a schedule sees
/// ordering mistakes at construction time rather than as a silently
/// misordered playout later.
///
/// By default the schedule's tick unit is the caller's own and a [`Playhead`]
/// is read in it, whatever timescale the playhead names. Declare the unit with
/// [`Schedule::with_timescale`] and a playhead on any other timescale is
/// converted into it before it is compared with an entry, so one instant gets
/// one answer in 90 kHz, microseconds or nanoseconds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Schedule {
    entries: Vec<ScheduleEntry>,
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    timescale: Option<Timescale>,
}

#[cfg(feature = "serde")]
#[derive(serde::Deserialize)]
struct ScheduleWire {
    entries: Vec<ScheduleEntry>,
    #[serde(default)]
    timescale: Option<u32>,
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Schedule {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> core::result::Result<Self, D::Error> {
        use serde::de::Error as _;
        let wire = ScheduleWire::deserialize(deserializer)?;
        let mut schedule = match wire.timescale {
            Some(value) => {
                Schedule::with_timescale(Timescale::try_new(value).map_err(D::Error::custom)?)
            }
            None => Schedule::new(),
        };
        for entry in wire.entries {
            schedule.push(entry).map_err(D::Error::custom)?;
        }
        Ok(schedule)
    }
}

impl Schedule {
    /// An empty schedule.
    #[must_use]
    pub fn new() -> Self {
        Schedule {
            entries: Vec::new(),
            timescale: None,
        }
    }

    /// An empty schedule whose `planned_start` values count `timescale` ticks
    /// per second.
    #[must_use]
    pub fn with_timescale(timescale: Timescale) -> Self {
        Schedule {
            entries: Vec::new(),
            timescale: Some(timescale),
        }
    }

    /// The declared unit of `planned_start`, if any.
    #[must_use]
    pub fn timescale(&self) -> Option<Timescale> {
        self.timescale
    }

    /// `now` in this schedule's ticks, rounded down: an entry is active from
    /// exactly its `planned_start`, so an instant a fraction of a tick before
    /// it is still the previous entry's. Without a declared timescale the tick
    /// count is taken as it is.
    pub(crate) fn ticks_of(&self, now: Playhead) -> u64 {
        match self.timescale {
            Some(own) => rescale_u64(now.ticks, now.timescale, own, Rounding::Floor),
            None => now.ticks,
        }
    }

    /// Append `entry`. Errors with [`Error::OutOfOrder`] if `entry` does not
    /// start strictly after the schedule's current last entry.
    pub fn push(&mut self, entry: ScheduleEntry) -> Result<()> {
        if let Some(last) = self.entries.last()
            && entry.planned_start <= last.planned_start
        {
            return Err(Error::OutOfOrder {
                prev: last.planned_start,
                next: entry.planned_start,
            });
        }
        self.entries.push(entry);
        Ok(())
    }

    /// The entries, in schedule order.
    #[must_use]
    pub fn entries(&self) -> &[ScheduleEntry] {
        &self.entries
    }

    /// Number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the schedule has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entry active at `pts` — the last entry whose `planned_start <=
    /// pts` — or `None` if `pts` precedes every entry (or the schedule is
    /// empty).
    #[must_use]
    pub fn active_at(&self, pts: u64) -> Option<&ScheduleEntry> {
        self.active_index_at(pts).map(|i| &self.entries[i])
    }

    /// Index form of [`Self::active_at`], for [`crate::transition`] to also
    /// reach the *next* entry without a second lookup.
    pub(crate) fn active_index_at(&self, pts: u64) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let idx = self.entries.partition_point(|e| e.planned_start <= pts);
        if idx == 0 { None } else { Some(idx - 1) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_config_id_accessor_round_trip() {
        assert_eq!(CodecConfigId::new(7).get(), 7);
    }

    fn entry(id: &str, kind: EntryKind, planned_start: u64) -> ScheduleEntry {
        ScheduleEntry {
            id: id.into(),
            kind,
            planned_start,
            source_start_pts: 0,
            codec_config: CodecConfigId::new(1),
        }
    }

    #[test]
    fn push_accepts_strictly_increasing_starts() {
        let mut sched = Schedule::new();
        sched
            .push(entry("prog-1", EntryKind::Programme, 0))
            .unwrap();
        sched.push(entry("ad-1", EntryKind::Ad, 1_000)).unwrap();
        assert_eq!(sched.len(), 2);
        assert!(!sched.is_empty());
    }

    #[test]
    fn push_rejects_non_increasing_start() {
        let mut sched = Schedule::new();
        sched
            .push(entry("prog-1", EntryKind::Programme, 1_000))
            .unwrap();
        let err = sched.push(entry("ad-1", EntryKind::Ad, 1_000)).unwrap_err();
        match err {
            Error::OutOfOrder { prev, next } => {
                assert_eq!(prev, 1_000);
                assert_eq!(next, 1_000);
            }
            other => panic!("expected OutOfOrder, got {other:?}"),
        }

        let err = sched.push(entry("ad-2", EntryKind::Ad, 500)).unwrap_err();
        assert!(matches!(
            err,
            Error::OutOfOrder {
                prev: 1_000,
                next: 500
            }
        ));
    }

    #[test]
    fn active_at_finds_the_last_entry_starting_at_or_before_pts() {
        let mut sched = Schedule::new();
        sched
            .push(entry("prog-1", EntryKind::Programme, 0))
            .unwrap();
        sched.push(entry("ad-1", EntryKind::Ad, 1_000)).unwrap();
        sched
            .push(entry("prog-2", EntryKind::Programme, 2_000))
            .unwrap();

        assert_eq!(sched.active_at(0).unwrap().id, "prog-1");
        assert_eq!(sched.active_at(999).unwrap().id, "prog-1");
        assert_eq!(sched.active_at(1_000).unwrap().id, "ad-1");
        assert_eq!(sched.active_at(1_999).unwrap().id, "ad-1");
        assert_eq!(sched.active_at(2_000).unwrap().id, "prog-2");
        assert_eq!(sched.active_at(1_000_000).unwrap().id, "prog-2");
    }

    #[test]
    fn the_same_instant_gets_the_same_answer_on_any_timescale() {
        use crate::transition::next_transition;
        let mut sched = Schedule::with_timescale(broadcast_core::timescale!(90_000));
        sched.push(entry("a", EntryKind::Programme, 0)).unwrap();
        sched.push(entry("b", EntryKind::Ad, 90_000)).unwrap();
        sched
            .push(entry("c", EntryKind::Programme, 180_001))
            .unwrap();
        let from_of = |ticks: u64, scale: Timescale| {
            next_transition(&sched, Playhead::new(ticks, scale)).map(|t| t.from.id.clone())
        };
        let just_before_b_micros = from_of(999_999, Timescale::MICROS);
        assert_eq!(just_before_b_micros.as_deref(), Some("a"));
        assert_eq!(from_of(1_000_000, Timescale::MICROS).as_deref(), Some("b"));
        assert_eq!(
            from_of(1_000_000_000, Timescale::NANOS).as_deref(),
            Some("b")
        );
        assert_eq!(from_of(999_999_999, Timescale::NANOS).as_deref(), Some("a"));
        assert_eq!(
            from_of(1_001, broadcast_core::timescale!(1_001)).as_deref(),
            Some("b")
        );
        assert_eq!(
            from_of(1_000, broadcast_core::timescale!(1_001)).as_deref(),
            Some("a")
        );
        assert_eq!(
            from_of(44_100, broadcast_core::timescale!(44_100)).as_deref(),
            Some("b")
        );
        assert_eq!(
            from_of(44_099, broadcast_core::timescale!(44_100)).as_deref(),
            Some("a")
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn deserialize_refuses_what_push_refuses() {
        use alloc::string::ToString;
        let out_of_order = r#"{"entries":[
            {"id":"a","kind":"Programme","planned_start":10,"source_start_pts":0,"codec_config":1},
            {"id":"b","kind":"Ad","planned_start":5,"source_start_pts":0,"codec_config":1}]}"#;
        let err = serde_json::from_str::<Schedule>(out_of_order).unwrap_err();
        assert!(
            err.to_string()
                .contains(&Error::OutOfOrder { prev: 10, next: 5 }.to_string())
        );
        let equal = out_of_order.replace("\"planned_start\":5", "\"planned_start\":10");
        assert!(serde_json::from_str::<Schedule>(&equal).is_err());
        let mut ok = Schedule::new();
        ok.push(entry("a", EntryKind::Programme, 1)).unwrap();
        ok.push(entry("b", EntryKind::Ad, 2)).unwrap();
        let json = serde_json::to_string(&ok).unwrap();
        assert!(!json.contains("timescale"));
        assert_eq!(serde_json::from_str::<Schedule>(&json).unwrap(), ok);
        let scaled = Schedule::with_timescale(Timescale::MICROS);
        let json = serde_json::to_string(&scaled).unwrap();
        assert_eq!(serde_json::from_str::<Schedule>(&json).unwrap(), scaled);
        assert!(serde_json::from_str::<Schedule>(r#"{"entries":[],"timescale":0}"#).is_err());
    }

    #[test]
    fn active_at_before_the_first_entry_is_none() {
        let mut sched = Schedule::new();
        sched
            .push(entry("prog-1", EntryKind::Programme, 1_000))
            .unwrap();
        assert!(sched.active_at(999).is_none());
    }

    #[test]
    fn empty_schedule_has_no_active_entry() {
        let sched = Schedule::new();
        assert!(sched.is_empty());
        assert!(sched.active_at(0).is_none());
    }

    #[test]
    fn label_convention() {
        assert_eq!(EntryKind::Programme.name(), "programme");
        assert_eq!(alloc::format!("{}", EntryKind::Ad), "ad");
        assert_eq!(EntryKind::Slate.name(), "slate");
    }
}
