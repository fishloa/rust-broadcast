use super::*;

/// One retention class's bounded, append-ordered log of `(track_id, Sample)`
/// entries.
///
/// Bench-identical bounding: when full, the oldest entry is evicted and
/// `base` (the count of entries ever evicted from *this* log) advances by
/// one; `published` is the count of entries ever pushed. A cursor's lag for
/// this class is computed purely from `base` vs. how much of it the cursor
/// has consumed — see [`SampleCursor::poll`].
pub(crate) struct BoundedLog<T> {
    pub(crate) entries: VecDeque<T>,
    pub(crate) base: u64,
    pub(crate) published: u64,
    pub(crate) capacity: usize,
}

impl<T> BoundedLog<T> {
    pub(crate) fn new(capacity: usize) -> Self {
        BoundedLog {
            entries: VecDeque::with_capacity(capacity),
            base: 0,
            published: 0,
            capacity,
        }
    }

    /// Push one entry, evicting the oldest if the log is already at
    /// `capacity`. Returns the evicted entry, if any.
    pub(crate) fn push(&mut self, entry: T) -> Option<T> {
        let evicted = if self.entries.len() == self.capacity {
            self.base += 1;
            self.entries.pop_front()
        } else {
            None
        };
        self.entries.push_back(entry);
        self.published += 1;
        evicted
    }
}

pub(crate) type ClassLog = BoundedLog<(TrackId, Sample)>;

/// Bound on [`WriterHandoverLog`]'s backlog — deliberately small and fixed:
/// a hand-off happens once per source reconnect, not per sample, so this is
/// nowhere near the hot path any other ring in this module bounds. A cursor
/// that falls more than this many reconnects behind before polling again
/// cannot report the exact discontinuity that was evicted — but it is never
/// silently swallowed: [`SampleCursor::poll`] reports it as ordinary
/// `Lagged` instead (this crate's existing "you fell behind, resynchronise"
/// signal), so the loss stays visible in-band rather than disappearing.
#[cfg(test)]
pub(crate) const WRITER_HANDOVER_LOG_CAPACITY: usize = 32;

/// One [`TrunkWriter`] hand-off: the `Timed`/`Sparse` publish position (each
/// class's [`ClassLog::published`] count) at the moment a *new* writer was
/// issued after a previous one was dropped — see
/// [`Trunk::writer`]. Recorded so an already-subscribed [`SampleCursor`] can
/// report the hand-off in-band, positioned exactly between the old writer's
/// last sample and the new writer's first: the same technique
/// [`SampleCursorItem::Lagged`]/[`Degraded`](SampleCursorItem::Degraded)
/// already use (a position counter compared against the cursor's own
/// progress, not a side channel a cursor could forget to check).
#[derive(Debug, Clone, Copy)]
pub(crate) struct WriterHandover {
    pub(crate) timed_at: u64,
    pub(crate) sparse_at: u64,
}

/// Bounded, append-ordered log of `WriterHandover` markers — identical
/// evict-then-push shape to [`ClassLog`]/[`SegmentLog`]/[`EventLog`]; `base`/
/// `published` mean exactly the same thing here as there.
pub(crate) type WriterHandoverLog = BoundedLog<WriterHandover>;

/// Hard cap on [`TrackChangeLog`]'s backlog. Markers are normally evicted by
/// the `Timed` ring (see [`TrackChangeLog::prune`]: one stays until the
/// oldest retained sample is at or past the next), so this only bites on
/// pathological flapping, where a marker is evicted while it still governs
/// retained samples; a cursor that needed it is then handed
/// [`SampleCursorItem::TracksLagged`].
#[cfg(test)]
pub(crate) const TRACK_CHANGE_LOG_CAPACITY: usize = 1024;

/// One [`TrunkWriter::set_tracks`] call: the `Timed` publish position at the
/// moment it happened, so a [`SampleCursor`] reports
/// [`SampleCursorItem::TracksChanged`] exactly between the last sample
/// published under the previous track set and the first published under this
/// one.
#[derive(Debug, Clone)]
pub(crate) struct TrackChange {
    pub(crate) timed_at: u64,
    pub(crate) generation: u64,
    pub(crate) tracks: Arc<[TrackSpec]>,
}

/// Bounded, append-ordered log of [`TrackChange`] markers; `base`/`published`
/// mean exactly what they do in [`ClassLog`].
pub(crate) type TrackChangeLog = BoundedLog<TrackChange>;

impl BoundedLog<TrackChange> {
    pub(crate) fn prune(&mut self, timed_base: u64) {
        while self
            .entries
            .get(1)
            .is_some_and(|next| next.timed_at <= timed_base)
        {
            self.entries.pop_front();
            self.base += 1;
        }
    }
}

/// One finished media segment recorded by the segment log, in playlist
/// order.
///
/// The discontinuity bit is the one a segmenter's
/// [`SegmentSummary`](transmux::mux_stage::SegmentSummary) reports; it is
/// carried as a plain `bool` here because nothing else a summary holds
/// describes a segment in *this* log: nothing in `transmux` computes a
/// segment's wall-clock duration, its `moof`/`mfhd` sequence number, or its
/// position on *this trunk's* absolute timeline — those are properties of
/// the log a segment lands in, not of the segmenter that produced its
/// bytes, so they are new fields here, supplied by whoever is feeding
/// [`SegmentWriter::publish_segment`], exactly as
/// `track_id`/[`RetentionClass`] are supplied by whoever feeds
/// [`TrunkWriter::publish`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SegmentEntry {
    /// The segment's encoded bytes. `Bytes`, not `Vec<u8>`, for the same
    /// reason as [`transmux::Sample::data`]: fan-out to every
    /// [`SegmentCursor`] reading this entry is a refcount bump, not a copy —
    /// see [Zero-copy fan-out](super#zero-copy-fan-out-honestly).
    pub bytes: Bytes,
    /// This segment's `moof`/`mfhd` sequence number (1-based, matching
    /// [`transmux::Segmenter`]'s own numbering) — what a consumer needs to
    /// name the segment in a playlist or manifest.
    pub sequence_number: SegmentSeq,
    /// This segment's duration, wall-clock — what a consumer needs for
    /// `#EXTINF`/`<S d="...">`.
    pub duration: Duration,
    /// This segment's start position on the trunk's absolute timeline.
    pub timeline_position: stage::Instant,
    /// The discontinuity bit from the segmenter itself — a media-timeline
    /// break before this segment (RFC 8216 §4.3.2.3).
    pub discontinuous: bool,
    /// The source's timeline breaks after this segment: the segment that
    /// follows is [`Self::discontinuous`] and starts this much later than
    /// this one ends, the time for which the source had nothing.
    pub break_after: Option<Duration>,
    /// The media time, on the `tfdt` clock, at which the segment starts: the
    /// segmenter's own, `None` for a segment that does not state it.
    pub media_start: Option<Duration>,
}

impl SegmentEntry {
    /// Build one segment log entry.
    pub fn new(
        bytes: impl Into<Bytes>,
        sequence_number: SegmentSeq,
        duration: Duration,
        timeline_position: stage::Instant,
        discontinuous: bool,
    ) -> Self {
        SegmentEntry {
            bytes: bytes.into(),
            sequence_number,
            duration,
            timeline_position,
            discontinuous,
            break_after: None,
            media_start: None,
        }
    }

    /// Set [`Self::break_after`].
    #[must_use]
    pub fn with_break_after(mut self, break_after: Option<Duration>) -> Self {
        self.break_after = break_after;
        self
    }

    /// Set [`Self::media_start`].
    #[must_use]
    pub fn with_media_start(mut self, media_start: Option<Duration>) -> Self {
        self.media_start = media_start;
        self
    }
}

/// The caller-chosen policy for what happens when a **pinning**
/// [`SegmentCursor`] (from [`Trunk::pin_segments`]) has not yet consumed an
/// entry the segment log needs to evict because it is at
/// [`TrunkConfig::segment_capacity`].
///
/// See [The DVR contradiction](super#the-dvr-contradiction-losslessness-from-retention-not-back-pressure)
/// for why this is a three-way, caller-chosen trade with no free option and
/// deliberately no fourth "just make it work" variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ArchiveOverrun {
    /// Evict the pinned entry anyway, and report the loss to this cursor as
    /// [`SegmentCursorItem::Gap`] on its next [`SegmentCursor::poll`]. The
    /// recording gets a hole; live ingest and every other cursor are
    /// unaffected. Availability over completeness, the same trade
    /// [`RetentionClass::Timed`]'s ordinary `Lagged` already makes for the
    /// sample ring.
    Gap,
    /// Apply real back-pressure: [`SegmentWriter::publish_segment`] blocks
    /// until this cursor consumes far enough to release its pin (or the
    /// cursor is dropped). **The only place in this entire design where a
    /// reader may block the writer** — opt-in only;
    /// choosing it means a wedged or malicious archive consumer can stall
    /// segment publication indefinitely.
    StallIngest,
    /// Drop this cursor's pin outright instead of gapping the recording or
    /// stalling ingest: the cursor is terminated (its next `poll` returns
    /// [`SegmentCursorItem::Terminated`], and every `poll` after that
    /// returns `None`) and the log continues without it.
    Terminate,
}

/// Per-pinning-cursor bookkeeping the segment log consults, at each
/// [`SegmentWriter::publish_segment`], to decide whether evicting the oldest
/// entry is safe.
pub(crate) struct PinState {
    /// This pin's own read progress: the same role [`SampleCursor`]'s local
    /// `*_consumed` fields play, made visible to the *writer* instead of
    /// staying purely cursor-local, because eviction has to consult it
    /// *before* evicting, not merely report loss after the fact.
    /// "Acknowledged" (module docs) means "returned by
    /// [`SegmentCursor::poll`]" — see the module docs' DVR section for why a
    /// separate ack-after-durable-write step was considered and rejected
    /// for this step.
    pub(crate) consumed: u64,
    /// The policy chosen at [`Trunk::pin_segments`] time.
    pub(crate) policy: ArchiveOverrun,
    /// Set once [`ArchiveOverrun::Terminate`] has fired for this pin; the
    /// next `poll` on the owning cursor reports
    /// [`SegmentCursorItem::Terminated`] and removes this entry.
    pub(crate) terminated: bool,
}

/// The segment log: a bounded, append-ordered log of [`SegmentEntry`]
/// values, plus the pin bookkeeping [`ArchiveOverrun`] needs.
///
/// Evict-then-push shape identical to [`ClassLog`] — `base`/`published`
/// mean exactly the same thing here as there — with one addition: a publish
/// that would evict an entry a pinning cursor has not yet consumed does not
/// evict unconditionally; [`SegmentWriter::publish_segment`] consults that
/// pin's [`ArchiveOverrun`] first.
pub(crate) struct SegmentLog {
    pub(crate) log: BoundedLog<SegmentEntry>,
    pub(crate) pins: HashMap<u64, PinState>,
    pub(crate) next_pin_id: u64,
}

impl SegmentLog {
    pub(crate) fn new(capacity: usize) -> Self {
        SegmentLog {
            log: BoundedLog::new(capacity),
            pins: HashMap::new(),
            next_pin_id: 0,
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        self.log.entries.len() >= self.log.capacity
    }

    pub(crate) fn sequence_error(
        &self,
        entry: &SegmentEntry,
    ) -> Option<NonMonotonicSequenceNumber> {
        let last = self.log.entries.back()?.sequence_number;
        (entry.sequence_number <= last).then_some(NonMonotonicSequenceNumber {
            attempted: entry.sequence_number,
            last_published: Some(last),
        })
    }

    pub(crate) fn eviction_is_held(&self) -> bool {
        let oldest = self.log.base;
        self.pins
            .values()
            .any(|pin| pin.at_risk(oldest, &[ArchiveOverrun::StallIngest]))
    }

    pub(crate) fn terminate_pins_at_risk(&mut self, policies: &[ArchiveOverrun]) -> usize {
        let oldest = self.log.base;
        self.pins
            .values_mut()
            .filter(|pin| pin.at_risk(oldest, policies))
            .map(|pin| pin.terminated = true)
            .count()
    }
}

impl PinState {
    fn at_risk(&self, oldest: u64, policies: &[ArchiveOverrun]) -> bool {
        !self.terminated && self.consumed <= oldest && policies.contains(&self.policy)
    }
}

/// How one [`EventEntry`] is currently addressable on the trunk's 90 kHz
/// absolute clock ([`timed_metadata::MediaTime`]) — the distinction
/// architecture-audit finding B1 exists to make honest. See
/// [The event log](super#the-event-log-90-khz-absolute-and-the-b1-crux) for
/// why these three states cannot be collapsed into one `MediaTime` without
/// reintroducing B1's silent-wrong-instant failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventAnchor {
    /// Already expressible on this trunk's 90 kHz absolute clock — a
    /// SCTE-35 `splice_time` PTS after [`timed_metadata::Timeline`]'s
    /// 33-bit wrap-unroll, or an `emsg` v1 (already-absolute)
    /// `presentation_time` on this same clock. The only variant
    /// [`Trunk::events_between`]/[`Trunk::events_in_segment`] can ever
    /// match against.
    Media(MediaTime),
    /// Segment-relative (`emsg` v0's `presentation_time_delta`, ISO/IEC
    /// 23009-1 §5.10.3.3): this event's media time is `delta` ticks after
    /// the *start* of segment `segment_number` — a start this entry does
    /// not know yet. Resolves in place, to that segment's own reported
    /// start, the instant [`SegmentWriter::note_segment_start`] reports it;
    /// until then it stays exactly this variant — addressable by
    /// `segment_number` (once a boundary exists), never by a fabricated
    /// media time.
    Segment {
        /// The target segment's sequence number — matches
        /// [`SegmentEntry::sequence_number`].
        segment_number: SegmentSeq,
        /// `presentation_time_delta`: ticks after that segment's start.
        delta: u64,
    },
    /// GPS/UTC wall-clock only (SCTE-35 `splice_schedule.utc_splice_time`,
    /// §9.7.4): this event has **no** media-timeline position at all, only
    /// an instant on the wall clock, until
    /// [`SegmentWriter::set_time_anchor`] gives the event log a
    /// [`TimeAnchor`] to translate through. **This is the B1 case** — see
    /// [The event log](super#the-event-log-90-khz-absolute-and-the-b1-crux).
    Utc {
        /// Milliseconds since the Unix epoch — matches
        /// [`TimeAnchor::utc_epoch_ms`]'s unit.
        utc_epoch_ms: i64,
    },
}

/// One entry in the event log: the owned, lossless [`TimedEvent`] this
/// trunk carries verbatim — see
/// [The event log](super#the-event-log-90-khz-absolute-and-the-b1-crux) for
/// why this is *the* published `timed_metadata` type, not a parallel one —
/// plus its current [`EventAnchor`] resolution state.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EventEntry {
    /// The canonical event, carried verbatim.
    pub event: TimedEvent,
    /// This entry's current resolution state.
    pub anchor: EventAnchor,
}

/// The event log: a bounded, append-ordered log of [`EventEntry`] values,
/// plus the two small resolution tables an [`EventAnchor::Segment`]/
/// [`EventAnchor::Utc`] entry resolves against.
///
/// Evict-then-push shape identical to [`ClassLog`]/[`SegmentLog`] —
/// `base`/`published` mean exactly the same thing here as there.
pub(crate) struct EventLog {
    pub(crate) log: BoundedLog<EventEntry>,
    /// Recently-reported segment starts, in the order
    /// [`SegmentWriter::note_segment_start`] received them (playlist order in
    /// practice, since segments are announced in sequence). Bounded by the
    /// **same** `capacity` as `entries` — see [`TrunkConfig::event_capacity`]'s
    /// doc for why this deliberately is not a second, independently-tuned
    /// knob.
    pub(crate) segment_starts: VecDeque<(SegmentSeq, MediaTime)>,
    /// The one wall-clock↔media-clock mapping this trunk's event log
    /// knows, if any. Mirrors [`timed_metadata::Timeline`]'s own
    /// `anchor: Option<TimeAnchor>` field — one mapping per session/trunk,
    /// not one per event.
    pub(crate) time_anchor: Option<TimeAnchor>,
}

impl EventLog {
    pub(crate) fn new(capacity: usize) -> Self {
        EventLog {
            log: BoundedLog::new(capacity),
            segment_starts: VecDeque::with_capacity(capacity),
            time_anchor: None,
        }
    }

    /// Resolve `anchor` against whatever segment starts / time anchor are
    /// already known — **without** fabricating a resolution the log cannot
    /// yet justify. An anchor this call cannot resolve is returned
    /// unchanged: no anchor, no media time, per B1.
    pub(crate) fn try_resolve(&self, anchor: EventAnchor) -> EventAnchor {
        match anchor {
            EventAnchor::Segment {
                segment_number,
                delta,
            } => self
                .segment_starts
                // `.rev()`: a reused `segment_number` can leave more than
                // one entry with the same number; the most recently
                // recorded one is the still-current boundary — see
                // `Trunk::events_in_segment`'s identical `.rev()` note.
                .iter()
                .rev()
                .find(|(n, _)| *n == segment_number)
                .map(|(_, start)| {
                    EventAnchor::Media(MediaTime::from_90khz_ticks(
                        start.ticks_90khz().saturating_add(delta),
                    ))
                })
                .unwrap_or(anchor),
            EventAnchor::Utc { utc_epoch_ms } => self
                .time_anchor
                .as_ref()
                .and_then(|a| epoch_ms_to_media(a, utc_epoch_ms))
                .map(EventAnchor::Media)
                .unwrap_or(anchor),
            EventAnchor::Media(_) => anchor,
        }
    }

    /// Push one event, evicting the oldest if the log is already at
    /// `capacity`. Never rejects, never blocks — exactly [`ClassLog::push`]/
    /// [`SegmentLog::push`]'s contract.
    pub(crate) fn push(&mut self, event: TimedEvent, anchor: EventAnchor) {
        let anchor = self.try_resolve(anchor);
        self.log.push(EventEntry { event, anchor });
    }

    /// Record segment `segment_number`'s start on this trunk's 90 kHz
    /// absolute clock, and resolve, **in place**, every still-pending
    /// [`EventAnchor::Segment`] entry that targets exactly this
    /// `segment_number` — not whichever segment happened to be open when
    /// the event was published (that would resolve to *a* segment, not
    /// *the* segment the `emsg` actually named, which is exactly the bug
    /// this design avoids).
    pub(crate) fn note_segment_start(&mut self, segment_number: SegmentSeq, start: MediaTime) {
        if self.segment_starts.len() == self.log.capacity {
            self.segment_starts.pop_front();
        }
        self.segment_starts.push_back((segment_number, start));
        for entry in &mut self.log.entries {
            if let EventAnchor::Segment {
                segment_number: n,
                delta,
            } = entry.anchor
                && n == segment_number
            {
                entry.anchor = EventAnchor::Media(MediaTime::from_90khz_ticks(
                    start.ticks_90khz().saturating_add(delta),
                ));
            }
        }
    }

    /// Record this trunk's wall-clock↔media-clock mapping, and resolve, in
    /// place, every still-pending [`EventAnchor::Utc`] entry through it.
    /// Before this call, a `Utc`-anchored entry stays a `Utc` entry — see
    /// [The event log](super#the-event-log-90-khz-absolute-and-the-b1-crux).
    pub(crate) fn set_time_anchor(&mut self, anchor: TimeAnchor) {
        self.time_anchor = Some(anchor);
        for entry in &mut self.log.entries {
            if let EventAnchor::Utc { utc_epoch_ms } = entry.anchor {
                // `None` (instant before the timeline origin, or beyond
                // `u64`): stay honestly `Utc`, never a fabricated position.
                if let Some(media) = epoch_ms_to_media(&anchor, utc_epoch_ms) {
                    entry.anchor = EventAnchor::Media(media);
                }
            }
        }
    }
}

/// The inverse of [`TimeAnchor::media_to_epoch_ms`]: the [`MediaTime`]
/// `anchor` implies for a UTC instant (milliseconds since the Unix epoch).
///
/// Plain affine algebra — the mirror image of a function `timed_metadata`
/// already publishes — **not** a reimplementation of
/// [`timed_metadata::Timeline`]'s 33-bit wrap-unroll, a different, modular
/// arithmetic problem this module does not re-solve; see
/// [The event log](super#the-event-log-90-khz-absolute-and-the-b1-crux).
/// Returns `None` — never a clamped, fabricated position — when the instant
/// maps to a negative media time (earlier than the anchor's timeline origin)
/// or beyond `u64`: a stale/replayed or adversarial `splice_schedule` entry
/// must neither crash the writer nor be handed a made-up media time (B1);
/// the caller leaves such an entry [`EventAnchor::Utc`].
pub(crate) fn epoch_ms_to_media(anchor: &TimeAnchor, utc_epoch_ms: i64) -> Option<MediaTime> {
    let delta_ms = i128::from(utc_epoch_ms) - i128::from(anchor.utc_epoch_ms);
    // Floor, the mirror of `media_to_epoch_ms`'s floor: truncating here
    // would map an instant up to 999 us before one the forward direction
    // floors down to it onto the next whole tick.
    let delta_ticks = (delta_ms * i128::from(PTS_HZ)).div_euclid(i128::from(MILLIS_PER_SEC));
    let media = i128::from(anchor.pts_90k) + delta_ticks;
    u64::try_from(media).ok().map(MediaTime::from_90khz_ticks)
}

/// One LL-HLS **partial segment** ("part") of the segment currently being
/// written — RFC 8216bis §4.4.4.9's independently-fetchable CMAF chunk,
/// addressable by `(segment_number, part_index)` the way a client actually
/// asks for one (`_HLS_msn`/`_HLS_part`, or a `part-<seq>.<idx>.m4s` URI). See
/// [The live-part log](super#the-live-part-log-parts-before-their-segment-closes).
///
/// Does **not** reuse `transmux::ll_hls::PartInfo` whole, for the same reason
/// [`SegmentEntry`] does not reuse `transmux::ll_hls::SegmentInfo` whole:
/// `PartInfo::bytes` is `Vec<u8>`, and copying it into a `Bytes` here to get
/// zero-copy fan-out ([Zero-copy fan-out](super#zero-copy-fan-out-honestly))
/// would be exactly one copy per part, on the one path this module exists to
/// keep copy-free; a caller publishing a part therefore builds a
/// `bytes::Bytes` directly (e.g. from the encoder's own output buffer)
/// instead of routing through `Vec<u8>` first.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PartEntry {
    /// The part's encoded bytes: a bare `moof`+`mdat` CMAF fragment (no
    /// `styp`). `Bytes`, not `Vec<u8>` — fan-out to every reader of this
    /// entry is a refcount bump, not a copy; see
    /// [Zero-copy fan-out](super#zero-copy-fan-out-honestly).
    pub bytes: Bytes,
    /// The parent segment's sequence number — matches
    /// [`SegmentEntry::sequence_number`] once that segment closes.
    pub segment_number: SegmentSeq,
    /// 0-based index of this part within its parent segment.
    pub part_index: PartIndex,
    /// This part's duration, wall-clock.
    pub duration: Duration,
    /// `true` when this part's first sample is a sync sample, so it begins
    /// with an independently decodable frame (RFC 8216bis's
    /// `INDEPENDENT=YES`).
    pub independent: bool,
    /// `true` on the first part of a segment that opens a new media timeline:
    /// what [`SegmentEntry::discontinuous`] will say once the segment closes.
    pub discontinuous: bool,
}

impl PartEntry {
    /// Build one part log entry.
    pub fn new(
        bytes: impl Into<Bytes>,
        segment_number: SegmentSeq,
        part_index: PartIndex,
        duration: Duration,
        independent: bool,
    ) -> Self {
        PartEntry {
            bytes: bytes.into(),
            segment_number,
            part_index,
            duration,
            independent,
            discontinuous: false,
        }
    }

    /// Set [`Self::discontinuous`].
    #[must_use]
    pub fn with_discontinuous(mut self, discontinuous: bool) -> Self {
        self.discontinuous = discontinuous;
        self
    }
}

/// The live-part log: a bounded, append-ordered log of [`PartEntry`] values.
///
/// Evict-then-push shape identical to [`ClassLog`]/[`SegmentLog`]/[`EventLog`]
/// — `base`/`published` mean exactly the same thing here as there. Unlike the
/// segment log, publishing a segment ([`SegmentWriter::publish_segment`]) does
/// **not** touch this ring at all — see
/// [The live-part log](super#the-live-part-log-parts-before-their-segment-closes)
/// for why a part's addressability deliberately does not change the instant
/// its parent segment closes.
pub(crate) struct PartLog {
    pub(crate) log: BoundedLog<PartEntry>,
    /// Test-only work counter: ring entries examined by reads.
    #[cfg(test)]
    pub(crate) visits: core::sync::atomic::AtomicUsize,
    /// Index: `segment_number` -> the **absolute** ring positions
    /// (`base`-relative addressing, like a cursor's) of every resident part
    /// carrying that number, in publish order. Lets `part_bytes` /
    /// `parts_in_segment` touch only that segment's own parts instead of
    /// scanning the whole ring under the trunk's mutex on every HTTP request
    /// (issue #1082, r06-O1). Bounded by `capacity` in total: every position
    /// is dropped when its entry is evicted, and an emptied key is removed.
    pub(crate) by_segment: HashMap<SegmentSeq, VecDeque<u64>>,
}

impl PartLog {
    pub(crate) fn new(capacity: usize) -> Self {
        PartLog {
            log: BoundedLog::new(capacity),
            #[cfg(test)]
            visits: core::sync::atomic::AtomicUsize::new(0),
            by_segment: HashMap::new(),
        }
    }

    /// Push one part, evicting the oldest if the log is already at
    /// `capacity`. Never rejects, never blocks — exactly [`ClassLog::push`]/
    /// [`SegmentLog::push`]/[`EventLog::push`]'s contract.
    pub(crate) fn push(&mut self, entry: PartEntry) {
        let published = self.log.published;
        let segment_number = entry.segment_number;
        if let Some(evicted) = self.log.push(entry) {
            // The oldest ring entry is, necessarily, the oldest position in
            // its own segment's list.
            if let Some(positions) = self.by_segment.get_mut(&evicted.segment_number) {
                positions.pop_front();
                if positions.is_empty() {
                    self.by_segment.remove(&evicted.segment_number);
                }
            }
        }
        self.by_segment
            .entry(segment_number)
            .or_default()
            .push_back(published);
    }

    /// The resident entry at absolute position `abs`, if still resident.
    pub(crate) fn at(&self, abs: u64) -> Option<&PartEntry> {
        let idx = usize::try_from(abs.checked_sub(self.log.base)?).ok()?;
        #[cfg(test)]
        self.visits
            .fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        self.log.entries.get(idx)
    }

    /// Every resident part of `segment_number`, publish order.
    pub(crate) fn in_segment(&self, segment_number: SegmentSeq) -> Vec<PartEntry> {
        self.by_segment
            .get(&segment_number)
            .into_iter()
            .flatten()
            .filter_map(|&abs| self.at(abs).cloned())
            .collect()
    }

    /// The lowest segment number above `after` that has a resident part.
    pub(crate) fn first_segment_after(&self, after: Option<SegmentSeq>) -> Option<SegmentSeq> {
        self.by_segment
            .keys()
            .copied()
            .filter(|seq| after.is_none_or(|closed| *seq > closed))
            .min()
    }

    /// The most recently published resident part for the pair.
    pub(crate) fn part_bytes(
        &self,
        segment_number: SegmentSeq,
        part_index: PartIndex,
    ) -> Option<Bytes> {
        self.by_segment
            .get(&segment_number)?
            .iter()
            .rev()
            .filter_map(|&abs| self.at(abs))
            .find(|p| p.part_index == part_index)
            .map(|p| p.bytes.clone())
    }
}

/// `consumed - base` as a ring index: `None` when `consumed` is behind
/// `base` or the offset does not fit `usize` (never a wrapping cast).
pub(crate) fn ring_offset(consumed: u64, base: u64) -> Option<usize> {
    usize::try_from(consumed.checked_sub(base)?).ok()
}

#[cfg(test)]
mod bounded_log_tests {
    use super::*;

    fn part(byte: u8, segment: u32, index: u32) -> PartEntry {
        PartEntry::new(
            Bytes::from(vec![byte; 4]),
            SegmentSeq::new(segment),
            PartIndex::new(index),
            Duration::from_millis(200),
            index == 0,
        )
    }

    #[test]
    fn push_evicts_oldest_and_reports_it() {
        let mut log = BoundedLog::new(2);
        assert_eq!(log.push(10), None);
        assert_eq!(log.push(20), None);
        assert_eq!(log.push(30), Some(10));
        assert_eq!(log.base, 1);
        assert_eq!(log.published, 3);
        assert_eq!(
            log.entries.iter().copied().collect::<Vec<_>>(),
            vec![20, 30]
        );
    }

    #[test]
    fn part_eviction_drops_the_oldest_index_position() {
        let mut log = PartLog::new(2);
        log.push(part(1, 1, 0));
        log.push(part(2, 2, 0));
        log.push(part(3, 1, 1));

        let positions = log.by_segment.get(&SegmentSeq::new(1)).unwrap();
        assert_eq!(positions.iter().copied().collect::<Vec<_>>(), vec![2]);
        assert!(log.at(0).is_none());
        assert_eq!(log.at(1).map(|entry| entry.bytes[0]), Some(2));
        assert_eq!(log.at(2).map(|entry| entry.bytes[0]), Some(3));
    }
}
