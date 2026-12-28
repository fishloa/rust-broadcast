//! [`Trunk`] — the sample ring, [`TrunkWriter`], and [`SampleCursor`] (plan
//! step 3b-i); the segment log, [`SegmentCursor`], and the
//! lossless-by-retention pinning mechanism (plan step 3b-ii); the 90 kHz
//! event log, [`EventCursor`], and [`EventAnchor`] (plan step 3b-iii); the
//! live-part log and the [`Trunk::listen`] reader-wake primitive (plan step
//! 3b-iv), closing the two gaps step 3d found while reading
//! `hls-runtime/src/server/` before writing the egress traits — see
//! [The live-part log](#the-live-part-log-parts-before-their-segment-closes)
//! and
//! [The reader-wake primitive](#the-reader-wake-primitive-listen-not-one-registration-per-remote-peer)
//! below; and now [`SegmentWriter`], splitting the single write handle 3b-i
//! introduced by **ring group** so a segmenter can exist at all — see
//! [One writer per ring group, not one writer per `Trunk`](#one-writer-per-ring-group-not-one-writer-per-trunk)
//! below — per
//! `docs/superpowers/specs/2026-07-26-media-plane-architecture.md` §1.2.
//!
//! This is four bounded rings behind two write handles, split by ring group
//! (see the section linked just above), and the cursors/queries that read
//! them: the sample path, the segment log, the event log, and the live-part
//! log. See
//! [The event log: 90 kHz absolute, and the B1 crux](#the-event-log-90-khz-absolute-and-the-b1-crux)
//! below for why the event log needed a third, genuinely different shape —
//! not just a third copy of `ClassLog`/`SegmentLog` (this module's internal
//! per-class/per-segment logs) — to resolve the architecture audit's
//! blocking finding B1.
//!
//! # One writer per ring group, not one writer per `Trunk`
//!
//! [`Trunk::writer`] used to be the *only* way to publish anything, and its
//! doc said so in terms broader than the actual reason it exists: "a second
//! concurrent writer would silently interleave two unrelated publish
//! sequences into one ring with no way for a reader to tell them apart." That
//! sentence is true, but it over-generalises from "one ring" to "one
//! `Trunk`" — and a real consumer wiring this crate up (a segmenter: it reads
//! samples via a [`SampleCursor`] and, from what it reads, produces segments
//! and parts) hit the gap that over-generalisation opened: with exactly one
//! writer for the entire `Trunk`, whichever component takes it for ingest
//! samples makes it **structurally impossible** for anything else to ever
//! call [`SegmentWriter::publish_segment`] — no segmenter can exist, and a
//! segment log/live-part log that can never be filled is not a real feature,
//! just an unreachable one.
//!
//! **The actual invariant, restated correctly**: *within a given ring, there
//! is exactly one appender* — that is what prevents the interleave the
//! because
//! use an interleave requires two writers racing to append to the *same* ring. It says nothing about a
//! *different* ring. So the write capability is split by **ring group**,
//! each still taken at most once via the same `compare_exchange` pattern
//! [`Trunk::writer`] always used, just with one flag per group instead of
//! one flag for the whole `Trunk`:
//!
//! - [`TrunkWriter`] (via [`Trunk::writer`]) — the **samples + events**
//!   group: [`TrunkWriter::publish`] (the two [`RetentionClass`] sample
//!   rings) and [`TrunkWriter::publish_event`] (the event ring's only
//!   *appending* operation). Held by the ingest driver — the entity that
//!   actually produces both: a demuxed sample, or an inband SCTE-35/`emsg`
//!   event lifted straight off the incoming stream.
//! - [`SegmentWriter`] (via [`Trunk::segment_writer`]) — the
//!   **segments + parts** group: [`SegmentWriter::publish_segment`],
//!   [`SegmentWriter::publish_part`], plus
//!   [`SegmentWriter::note_segment_start`]/[`SegmentWriter::set_time_anchor`].
//!   Held by whoever owns segmentation.
//!
//! The last two methods are grouped here on purpose, not by accident of
//! naming: neither **appends** an entry to the event ring the way
//! [`TrunkWriter::publish_event`] does — both *resolve an already-stored*
//! [`EventAnchor::Segment`]/[`EventAnchor::Utc`] entry **in place** (see
//! [The event log](#the-event-log-90-khz-absolute-and-the-b1-crux) below).
//! Since neither is an append, giving them to [`SegmentWriter`] does not
//! create a second appender for the event ring — [`TrunkWriter::publish_event`]
//! remains the event ring's only one — while `note_segment_start` in
//! particular *has* to live wherever segmentation lives: only the segmenter
//! knows where a segment boundary actually falls (this is the literal B1 fix
//! — "it cannot be finalised until the segmenter owns a boundary"), so it is
//! the one entity that can honestly report `note_segment_start`. Placing
//! `set_time_anchor` alongside it, rather than on [`TrunkWriter`], keeps this
//! crate's set of "resolve a pending anchor" entry points in one place
//! instead of splitting a single conceptual capability (anchor resolution)
//! across two handles for no test or caller that needs it split further; if
//! a future caller's wall-clock mapping genuinely comes from the ingest side
//! instead, adding it to [`TrunkWriter`] alongside `publish_event` is
//! additive, not a breaking re-split of what is here today.
//!
//! **Still exactly one writer per group, enforced the same way**: both
//! [`Trunk::writer`] and [`Trunk::segment_writer`] return `None` while a
//! previously-issued handle is still alive, via their own `AtomicBool`
//! (released when the handle is dropped, so a source reconnect can re-take
//! it) — two concurrent
//! *sample* writers remain exactly as impossible as before this split; what
//! changed is that a *segment* writer and a *sample* writer are no longer
//! forced to be the same handle.
//!
//! **The cross-ring ordering question this split raises, answered rather
//! than left implicit.** A segment is derived from samples the segmenter has
//! already consumed via its own [`SampleCursor`] — causally, those samples
//! exist first. With one shared writer, that causal fact was also a
//! *program-order* fact (one thread called `publish` some number of times,
//! then called `publish_segment`). With the split, ingest and segmentation
//! are ordinarily two different threads — could a consumer ever observe
//! [`SegmentWriter::publish_segment`]'s entry in the segment log *before* the
//! samples that produced it are visible in the sample ring? **No** — and not
//! by luck: every ring here (`timed`, `sparse`, `segments`, `events`,
//! `parts`) still lives inside the *one* `Mutex<TrunkState>` this module has
//! always used (see [the benchmark verdict](#the-benchmark-verdict-this-design-is-built-around)
//! below) — splitting the *write handle* did not split the *lock*. The
//! segmenter can only have samples to build a segment from because its own
//! `SampleCursor::poll` already returned them, which requires those samples
//! to have been committed to `state.timed`/`state.sparse` under an *earlier*
//! acquisition of that same `Mutex`; `SegmentWriter::publish_segment` is then
//! called afterward, in the segmenter's own program order, under a *later*
//! acquisition of the identical `Mutex`. Any third party that subsequently
//! acquires that lock — to poll any ring, from any thread — is guaranteed by
//! the transitivity of the `Mutex`'s release/acquire ordering to observe at
//! least everything the segmenter itself had already observed before it
//! published, samples included. So the specific ordering a consumer must
//! never see reversed (a segment's constituent samples appearing to lag
//! behind the segment itself) cannot happen. What *is* true, and is exactly
//! the existing [`RetentionClass::Timed`]/[`RetentionClass::Sparse`]
//! precedent extended one layer: the *global* order across unrelated
//! ring-group activity is not fixed by any one thread's program order any
//! more — a new, unrelated sample the ingest thread publishes concurrently
//! may land before or after a segment close the segmenter thread publishes,
//! in either order, depending on which wins the lock race. Nothing
//! downstream needs that unrelated cross-ring interleave to be
//! deterministic (see [Two retention classes](#two-retention-classes-and-why-they-are-two-independent-rings)
//! below for why this crate already treats "no global cross-ring order" as
//! an acceptable, load-bearing property, not a defect) — only the *causal*
//! one, which is what the shared `Mutex` structurally guarantees.
//!
//! **Why the one lock is kept (issue #1082, r06-O2), and what was done
//! instead.** Splitting `TrunkState` into a sample-group lock and a
//! segment/part/event-group lock would have to give up exactly the
//! guarantee above (the shared lock *is* the proof that a segment never
//! overtakes its samples; per-group locks would replace it with an argument
//! about the segmenter's program order plus lock-ordering rules for every
//! method that touches both groups — `Trunk::writer`'s handover log spans
//! the two sample classes, and the `StallIngest` `Condvar` is paired with the
//! segment ring and its pins). The contention is now measured:
//! `benches/trunk_contention.rs` (1 publisher, N spinning [`SampleCursor`]s;
//! numbers and the decision rule in `benches/RESULTS.md`) reads publisher cost
//! per `publish` after the `parking_lot` swap of 38 ns at 1 reader, 125 ns at
//! 4, 574 ns at 16 and 2.6 µs at 64 — the O(N)-in-cursor-count rule the
//! spike found, still present. That crossed the pre-registered SPLIT
//! threshold (`t(16) >= 3 x t(1)`), so a sample-lock / segment-event-part-lock
//! split was implemented and measured: publisher cost at 16 readers went from
//! 574 ns to 1104 ns, far short of the pre-registered >= 30 % gain bar, and it
//! was **reverted**. The benchmark's publisher and readers only touch the
//! sample group, so splitting the *other* rings off the lock cannot relieve
//! it. See `benches/RESULTS.md` for both tables and the reasoning.
//! The measurable cost the finding names — the O(capacity) request scans
//! under that lock — was removed instead: `part_bytes`/`parts_in_segment`
//! are served from a per-segment index and touch only that segment's parts.
//! The event queries (`events_between`/`events_in_segment`) remain linear in
//! [`TrunkConfig::event_capacity`] on purpose: an `Event`'s media time is
//! resolved *in place* after publication (`Segment`/`Utc` anchors), so the
//! ring is not sorted by media time and an ordered index would need
//! re-keying on every resolution; the ring holds SCTE-35-rate events (tens),
//! not per-part entries, and the scan filters before cloning.
//!
//! # Why this module needs `std`, unlike its byte-layer siblings
//!
//! [`crate::byte_stage`], [`crate::byte_tap`], and [`crate::byte_merge`] are
//! `no_std` because each is driven synchronously by a single caller — there is
//! no cross-thread sharing to arrange. `Trunk` is different in kind: one
//! writer thread per ring group (ingest for samples/events; a segmenter for
//! segments/parts, once one exists) and an unbounded set of reader threads
//! (egress, analysis, DVR) must observe the *same* ring concurrently. That
//! needs a
//! shared, lockable interior — `std::sync::Arc` plus a `parking_lot::Mutex` here, matching
//! exactly the shape validated by the original trunk benchmark (§3.1 of the spec).
//! Pulling in a `no_std` spinlock crate just to keep this one module
//! `no_std`-capable was considered and rejected: every real `Trunk` consumer
//! (`IngestSession`, `PushEgress`/`SegmentEgress`/`ServedEgress` impls) is
//! already `std`+`tokio` per the architecture, so there is no `no_std` caller
//! this would ever serve. This module is therefore `#[cfg(feature = "std")]`
//! — `media-plane --no-default-features` builds clean without it, exactly
//! like every other `std`-only corner of the workspace.
//!
//! # The benchmark verdict this design is built around
//!
//! the original trunk benchmark (commit `acdbf3d0`) measured the naive
//! one-`Mutex`-guarded-log shape this module implements: **PASS** at the
//! specced scale (200-track MPTS × 6 readers, 999.97/1000 Mbit/s sustained,
//! publish mean 5.6 µs / p99 44.3 µs against a ~111 µs budget), but it
//! **refuted the original O(1)-fan-out premise** — writer cost is **O(N) in
//! cursor count** (956 ns → 9.98 µs from 1 → 16 readers), because writer and
//! readers all contend one shared `Mutex`.
//!
//! **Consequence, stated where it will actually be read:** see
//! [`Trunk::subscribe`]. A cursor is for a distinct *consumer of the stream*
//! — never one per peer of a one-to-many protocol. There is no tee, no
//! broadcast channel, and no per-consumer queue here, and there will not be
//! one added to chase higher fan-out: fan-out *is* `subscribe()`, and a
//! sample's payload is already [`bytes::Bytes`], so handing a clone to a
//! second, third, or sixteenth reader is a refcount bump, not a copy (see
//! [Zero-copy fan-out](#zero-copy-fan-out-honestly) below). If a route needs
//! to serve hundreds or thousands of peers (LL-HLS, WHEP), it takes **one**
//! cursor here and fans out to its peers itself, at the layer that already
//! has to hold per-peer state (congestion window, pacing epoch, SRTP
//! context) anyway.
//!
//! The segment log added in this step is a **sibling ring behind the same
//! one `Mutex`** (the internal `TrunkState`), not a second lock — a
//! [`SegmentCursor`] contends exactly the lock a [`SampleCursor`] does, so
//! the same O(N)-in-cursor-count rule and the same single-digit-reader
//! guidance apply to it verbatim; see [`Trunk::subscribe_segments`] and
//! [`Trunk::pin_segments`].
//!
//! # Two retention classes, and why they are two independent rings
//!
//! [`RetentionClass::Timed`] (regular-cadence media) and
//! [`RetentionClass::Sparse`] (irregular, semantically-critical entries — an
//! SCTE-35 splice cue, a subtitle sample) are **not** stored in one merged,
//! globally-ordered log. An earlier design considered exactly that: one
//! `VecDeque` in strict publish order, with `Sparse` entries migrated to a
//! small overflow buffer instead of being dropped when the main ring evicted
//! them. It was rejected as needless complexity for a property nothing
//! actually needs: nothing downstream reads a `Trunk` expecting a strict
//! chronological interleave of, say, video samples and SCTE-35 sections —
//! consumers correlate by PTS/DTS themselves, and the *real* requirement (see
//! [`RetentionClass::Sparse`]) is only that `Sparse` retention must never be
//! collateral damage from unrelated `Timed` churn. Two independently
//! capacity-bounded rings give that guarantee *by construction* — a flood of
//! video frames cannot evict a still-live splice cue, because there is
//! nowhere for it to reach it — while a single merged ring would have to
//! re-implement the same isolation by hand (the rejected overflow-buffer
//! design above), for no observable benefit. [`SampleCursor::poll`] merges
//! the two rings only at read time, and documents the (best-effort, not
//! globally-ordered) precedence it uses.
//!
//! # Zero-copy fan-out, honestly
//!
//! **This claim was made falsely on this project before**: an earlier
//! zero-copy fan-out claim was proven only by a test that sliced `Bytes`
//! itself, while the crate under test contained zero `.slice()` calls of its
//! own — i.e. the test manufactured the evidence it was supposed to be
//! checking for. So, stated plainly: **the production path in this module
//! achieves zero-copy fan-out, not only the test.** the internal per-class
//! log stores the [`transmux::Sample`] handed to it; [`SampleCursor::poll`] returns it to
//! a reader via [`Clone::clone`] on the whole `Sample`, which clones
//! `Sample.data: Bytes` through `Bytes`'s own `Clone` impl — an `Arc`-style
//! refcount bump, not a byte copy. There is no `.slice()`, no
//! `Bytes::copy_from_slice`, and no re-allocation anywhere on this path. The
//! test in this module (`payload_is_shared_not_copied_across_cursors`)
//! asserts `Bytes::as_ptr()` *identity* across multiple cursors reading the
//! same published entry, precisely so it cannot be satisfied by two payloads
//! that merely have equal contents — and a mutation swapping the `clone()`
//! for a real copy is recorded as run against it (see that test's doc
//! comment).
//!
//! The segment log added in this step makes the **same** claim, honestly, on
//! the **same** terms: [`SegmentEntry::bytes`] is [`bytes::Bytes`],
//! [`SegmentCursor::poll`] hands it back via `Clone` on the whole
//! [`SegmentEntry`] (which clones `Bytes` through `Bytes`'s own `Clone`), and
//! there is no `.slice()`/`copy_from_slice`/re-allocation anywhere on that
//! path either. `segment_bytes_are_shared_not_copied_across_cursors` asserts
//! the same pointer-identity property for segments that
//! `payload_is_shared_not_copied_across_cursors` asserts for samples — this
//! is the **production** path achieving zero-copy fan-out, not a test
//! manufacturing its own evidence.
//!
//! # The DVR contradiction: losslessness from retention, not back-pressure
//!
//! A DVR/archive consumer must not miss a segment — a hole in a recording is
//! a defect, not a degradation, unlike a dropped video frame. But the writer
//! must **never** block, for exactly the reason stated everywhere else in
//! this module: a stalled archive writer must not stall live ingest. Those
//! two requirements contradict each other directly if "losslessness" is
//! implemented the obvious way — by making the writer wait for a slow
//! archive reader.
//!
//! **The resolution: losslessness comes from retention, not from
//! back-pressure.** A [`SegmentCursor`] obtained via [`Trunk::pin_segments`]
//! *pins* every segment it has not yet consumed — the log will not evict a
//! pinned entry as a matter of course, the way it freely evicts for an
//! ordinary [`Trunk::subscribe_segments`] cursor. "Consumed" here means
//! "returned by [`SegmentCursor::poll`]" — the same progress counter that
//! already governs in-order delivery does double duty as the pin floor,
//! rather than adding a second, explicit acknowledge-after-durable-write API
//! call. That two-call shape (poll to receive, then a separate `ack` once
//! the archive write actually lands on disk) was considered — it is the more
//! conservative choice, since a consumer that has polled a segment but not
//! yet finished writing it to disk is not truly safe from loss if the trunk
//! evicts under it — and rejected for *this* step: it doubles the API
//! surface and the bookkeeping (two offsets per pin instead of one) for a
//! distinction (poll's delivery vs. a durable write landing) this step has
//! no test that needs. If a `SegmentEgress` or DVR writer
//! needs the finer-grained split, it is additive — a second, later
//! acknowledgement point on the same pin — not a breaking change to this
//! one.
//!
//! **Pinning is bounded, and by design there is no second capacity knob for
//! it**: a pin is measured against exactly [`TrunkConfig::segment_capacity`],
//! the same bound that governs ordinary eviction for every cursor. There is
//! no independent "how far behind may a pin fall" setting to tune
//! separately and get wrong. When the segment log is at capacity and the
//! next [`SegmentWriter::publish_segment`] would evict an entry some pin has
//! not yet consumed, the bound has been hit, and something genuinely has to
//! give — the caller decided what, in advance, via the [`ArchiveOverrun`]
//! passed to [`Trunk::pin_segments`]:
//!
//! - [`ArchiveOverrun::Gap`] (**the default**) — evict the pinned entry
//!   anyway, and tell that cursor it lost data
//!   ([`SegmentCursorItem::Gap`]). The recording gets a hole; the live
//!   stream and every other cursor are unaffected.
//! - [`ArchiveOverrun::StallIngest`] — apply real back-pressure:
//!   [`SegmentWriter::publish_segment`] blocks until this cursor consumes
//!   enough to release its pin (or is dropped). **The only place in this
//!   entire design where a reader may block the writer** — opt-in,
//!   documented loudly here and on the variant itself, and never the
//!   default.
//! - [`ArchiveOverrun::Terminate`] — drop the cursor's pin outright instead
//!   of gapping the recording or stalling ingest; the cursor is done
//!   ([`SegmentCursorItem::Terminated`]) and the log continues without it.
//!
//! This is a genuine three-way trade between the recording, the live
//! stream, and the archive consumer — **no option is free**, and there is
//! deliberately no fourth "just make it work" variant: any such variant
//! would have to secretly pick one of the three trade-offs above anyway
//! (drop bytes, block the writer, or drop the consumer), just without
//! naming which — which is worse, not better.
//!
//! # The event log: 90 kHz absolute, and the B1 crux
//!
//! `TrunkState` (the shared state behind a `Trunk`) holds the two per-class
//! sample logs, the segment log, and now the event log — a **sibling ring
//! behind the same one `Mutex`**, exactly the pattern the segment log
//! established (`TrunkState::events: EventLog`, `Trunk::subscribe_events`/
//! `events_between`/`events_in_segment` shaped like `Trunk::subscribe`/
//! `Trunk::subscribe_segments`, `TrunkConfig::event_capacity` alongside
//! `timed_capacity`/`sparse_capacity`/`segment_capacity`). Where it is
//! genuinely a new shape, not a third `ClassLog`/`SegmentLog` copy, is
//! its *clock* and its *addressing* — both forced by architecture audit
//! finding B1
//! (`docs/superpowers/specs/2026-07-26-media-plane-architecture.md` §0/§1.2).
//!
//! **What B1 got wrong.** Revision 1 of the spec claimed one time model for
//! everything the plane carries: an absolute `i64` in the *producing
//! track's* timescale. That is false in two ways this project already
//! parses, and both are events, not samples:
//!
//! - `splice_schedule.utc_splice_time` (SCTE-35 §9.7.4) is **GPS-epoch
//!   UTC** — not a media timestamp in any track's timescale at all.
//! - `emsg` version 0's `presentation_time_delta` (ISO/IEC 23009-1
//!   §5.10.3.3) is **segment-relative** — its value only means something
//!   once you know which segment it lands in, and that segment's earliest
//!   presentation time is not knowable until the segmenter has actually cut
//!   the boundary. `timed_metadata::convert::emsg_convert` already encodes
//!   this exact arithmetic (`T = EPT + presentation_time_delta`) for
//!   *converting* one emsg to another; the event log's job is different —
//!   it has to hold the delta *honestly unresolved* for however long the
//!   boundary is unknown, which a stateless conversion function has no
//!   reason to model.
//!
//! Neither of those is expressible as a single struct field without either
//! (a) losing information (which timescale? relative to what?) or (b)
//! **fabricating** a resolution that has not actually happened yet — an
//! event log that stores a plausible-looking media time for a
//! `splice_schedule` cue before any wall-clock↔media-clock mapping exists,
//! or for an `emsg` v0 before its segment's start is known, has invented
//! data. **The failure mode is not a crash: it is an ad break firing at the
//! wrong wall-clock instant**, because a plausible-but-wrong media time is
//! indistinguishable from a correct one until playout.
//!
//! **Why 90 kHz absolute, not per-track timescale.** A single `Media` can
//! carry several tracks at several timescales (48 kHz audio, a 25 fps
//! video track at 90 000, a subtitle track with none at all) — there is no
//! one track whose timescale the *event* log could borrow without an
//! arbitrary, undocumented choice among them. [`EventAnchor::Media`]
//! therefore carries [`timed_metadata::MediaTime`] — 90 kHz ticks,
//! wrap-unrolled, the same clock SCTE-35's own `pts_time` already uses —
//! rather than any one track's clock. This is also why the event log is a
//! genuinely separate ring from the sample rings, not a third
//! [`RetentionClass`]: a [`transmux::Sample`] is timestamped in its
//! *track's* clock (transmux::Sample::timing `.pts`/`.dts`), per §4 of the spec);
//! an event lives on the trunk's own, track-independent clock.
//!
//! **Carries [`timed_metadata::TimedEvent`], not a parallel type.** It is
//! owned, lossless, `#[non_exhaustive]`, and already published (0.4.0, live
//! on crates.io) — [`EventEntry::event`] stores it verbatim rather than
//! re-deriving a second event representation this crate would then have to
//! keep in sync by hand. `isobmff::emsg::EmsgBox<'a>` is *borrowed* and cannot
//! outlive the buffer it was parsed from, so it cannot sit in a `'static`
//! ring; [`timed_metadata::SourcePayload::Emsg`] is already its owned form
//! (scheme/value/verbatim `message_data`), and is what ends up inside the
//! stored `TimedEvent` for an `emsg`-sourced entry.
//!
//! **The B1 crux: [`EventAnchor`] — an unresolved event stays honestly
//! unresolved.** Every entry's addressability is one of three states, and
//! there is deliberately no path from `Segment`/`Utc` to `Media` other than
//! the specific fact each one is waiting for actually arriving:
//!
//! - [`EventAnchor::Media`] — already on the trunk's 90 kHz clock (a
//!   `splice_time` PTS post-wrap-unroll, or an already-absolute `emsg` v1).
//! - [`EventAnchor::Segment`] — an `emsg` v0's `presentation_time_delta`
//!   plus the `segment_number` it is relative to. Stays exactly this
//!   variant — addressable by segment number, **not** by media time —
//!   until [`SegmentWriter::note_segment_start`] reports that segment's
//!   start, at which point this module's internal event log resolves it
//!   **in place**, computed from *that segment's own* reported start —
//!   never "whichever segment happens to be currently open", which would
//!   silently produce *a* segment instead of *the* segment the emsg
//!   actually named.
//! - [`EventAnchor::Utc`] — a GPS/UTC instant (`splice_schedule`) with no
//!   media-timeline position at all. Stays exactly this variant — not
//!   returned by [`Trunk::events_between`] or [`Trunk::events_in_segment`],
//!   because there is no honest media time to filter on — until
//!   [`SegmentWriter::set_time_anchor`] gives the event log a
//!   [`timed_metadata::TimeAnchor`] to translate through. This is the
//!   literal B1 test: an event with only a wall-clock time and no anchor
//!   must never be handed a fabricated media time.
//!
//! `epoch_ms_to_media` (the UTC→media direction) is the mirror image of
//! [`timed_metadata::TimeAnchor::media_to_epoch_ms`] (which only goes the
//! other way) — plain affine algebra, **not** a reimplementation of
//! [`timed_metadata::Timeline`]'s 33-bit wrap-unroll, which this module
//! reuses rather than hand-rolls: every `MediaTime` this ring ever stores
//! either came out of `Timeline::push_scte35` already unrolled, or is
//! computed from one that did (`Segment`/`Utc` resolution only ever adds a
//! non-negative delta or an anchor-relative offset to an already-unrolled
//! value).
//!
//! **Dual addressing: media time *and* segment, both, not either** — because
//! a manifest renderer needs "the events in segment N" while a playback
//! scheduler needs "the events between T1 and T2", and neither is a special
//! case of the other. [`Trunk::events_between`] answers the first
//! (half-open `[from, to)` over every currently-`Media`-resolved entry);
//! [`Trunk::events_in_segment`] answers the second, by consulting
//! `EventLog::segment_starts` — a small boundary table, populated by
//! [`SegmentWriter::note_segment_start`], bounded by the **same**
//! `TrunkConfig::event_capacity` rather than a second, independent knob
//! (exactly [`TrunkConfig::segment_capacity`]'s "no second capacity knob"
//! precedent for pinning). Both queries only ever return `Media`-resolved
//! entries — an entry still `Segment`/`Utc`-anchored is not fabricated a
//! position just to satisfy either query.
//!
//! Both point-in-time queries read the same log a subscribed
//! [`EventCursor`] does (via [`Trunk::subscribe_events`]) — the same
//! single-`Mutex`, single-digit-reader-by-design, in-band-loss-reporting,
//! writer-never-blocks shape [`Trunk::subscribe`]/[`Trunk::subscribe_segments`]
//! already established, reused verbatim rather than reconsidered: an
//! `EventCursor` sees an entry (and a `Lagged` loss report, if it fell
//! behind [`TrunkConfig::event_capacity`]'s eviction) the moment it is
//! published, whether or not it has resolved yet, while the two query
//! methods are a snapshot of what has resolved *so far*.
//!
//! `SegmentEgress` and tiered `Retention` (plan steps 3d/3e — an egress
//! trait that owns one [`SegmentCursor`] and pushes to DVR/MABR/ROUTE/Smooth,
//! and a hot/cold archive store behind it) are **not** built here, and their
//! attachment point is exactly [`Trunk::pin_segments`]: a `SegmentEgress`
//! implementation is the caller this step's [`ArchiveOverrun`] was written
//! for — it takes a pinning cursor with whichever policy its durability
//! contract requires (`StallIngest` for "this archive must never have a
//! hole", `Gap` for "best-effort is fine"), drains [`SegmentCursor::poll`],
//! and writes [`SegmentEntry::bytes`] to its store. Nothing in this step's
//! shape needs to change to make room for that; it is exactly the sample
//! path's `PushEgress`-owns-one-`SampleCursor` story repeated one layer up.
//! (`SegmentEgress`/`Retention` are named here only to document the
//! attachment point per this step's brief — neither type exists in this
//! crate yet.)
//!
//! # The live-part log: parts before their segment closes
//!
//! Step 3d built `ServedEgress`/`EgressResponse::Await` and, per its own
//! brief, read `hls-runtime/src/server/` before finishing to report what
//! did **not** fit. It found the segment log alone cannot serve LL-HLS at
//! all: RFC 8216bis's entire low-latency mechanism is **part-level**
//! availability ("does part 3 of the segment currently being written
//! exist"), and before this step there was nowhere in this `Trunk` to ask
//! that — the segment log holds only *finished* segments. This step adds a
//! fourth ring, the live-part log (`TrunkState::parts: PartLog`), storing
//! [`PartEntry`] exactly the way this module's internal `SegmentLog` stores [`SegmentEntry`] —
//! same evict-then-push shape, same zero-copy-fan-out claim (see
//! [Zero-copy fan-out](self#zero-copy-fan-out-honestly)) — bounded by the
//! new [`TrunkConfig::part_capacity`].
//!
//! **Addressed the way a client actually asks**: not a moving cursor
//! position, but a direct `(segment_number, part_index)` key —
//! [`Trunk::part_bytes`] and [`Trunk::parts_in_segment`], the live-part
//! counterparts of [`Trunk::events_between`]/[`Trunk::events_in_segment`].
//! This is deliberate, not an oversight of "should there also be a
//! `PartCursor`": a `ServedEgress` implementing LL-HLS resolves *random*
//! requests ("is part 3.2 ready") against whatever is currently true, not a
//! sequential stream of every part ever produced — exactly the same
//! resolve-a-request-against-shared-state shape
//! [`crate::egress::ServedEgress::resolve`]'s own module doc already argues
//! for the event log's snapshot queries. No `PartCursor` is added because no
//! test in this step (or in `crate::egress`) needs one; streaming every part
//! as it is produced (a hypothetical future low-latency `PushEgress`) is
//! additive later, not a gap today.
//!
//! **What happens when the parent segment closes — decided, not left
//! implicit**: [`SegmentWriter::publish_segment`] does **not** touch the
//! live-part log at all. A part stays addressable via [`Trunk::part_bytes`]
//! for exactly as long as [`TrunkConfig::part_capacity`]'s ordinary
//! evict-oldest bound has not yet reclaimed it — whether its parent segment
//! is still open or has already closed makes no difference to this ring.
//! Three alternatives were considered and rejected:
//!
//! - *Roll a closed segment's parts into its [`SegmentEntry`]* — rejected:
//!   `SegmentEntry::bytes` is already the whole muxed segment; attaching its
//!   parts too would store the same encoded media twice (once whole, once
//!   split), the opposite of this crate's zero-copy-fan-out discipline, for
//!   a property ([`Trunk::part_bytes`] already answers "is this part ready")
//!   nothing needs.
//! - *Evict a segment's parts the instant it closes* — rejected: this is
//!   the exact bug `hls_runtime::server::MediaStore`'s own `recent_parts`
//!   buffer exists to prevent (documented there as "the segmenter emits a
//!   segment's final part and closes the segment in the same pipeline
//!   step... without this the part is evicted microseconds after it
//!   appears — before the blocked part request can wake"). A `ServedEgress`
//!   built on this `Trunk` needs the same guarantee, and immediate eviction
//!   on close would remove it.
//! - *A second, shorter-lived "recently closed" bound, chained after the
//!   live bound* — this is what `MediaStore` actually does
//!   (`live_parts` + a separately-capped `recent_parts`, doubling worst-case
//!   retention) — rejected here as the "second knob" this file's precedent
//!   argues against: one bound, applied uniformly regardless of open/closed
//!   status, gives the same client-visible guarantee (a just-closed part
//!   stays fetchable) without a second, independently-tunable lifetime that
//!   can disagree with the first.
//!
//! **What a client requesting a just-rolled part receives**: the same
//! answer as the instant before the segment closed — `Some(bytes)` from
//! [`Trunk::part_bytes`] — because closing did not touch this ring. It
//! becomes `None` only once ordinary `part_capacity` eviction reclaims it,
//! at which point this ring cannot distinguish "evicted" from "never
//! existed"; a `ServedEgress` wanting RFC 8216bis's sharper "will never
//! exist, stop waiting" signal for a part of an *already-closed* segment
//! (`hls_runtime::server::MediaStore::resolve_resource`'s
//! `ResourceOutcome::NotFound` case) gets that distinction the same way
//! `MediaStore` itself does: by also consulting [`Trunk::last_closed_segment`]
//! — if the requested part's `segment_number` is at or before that value
//! and [`Trunk::part_bytes`] answers `None`, the part will never arrive; if
//! it is beyond it, the segment (and the part) may still be produced.
//!
//! # The reader-wake primitive: `listen`, not one registration per remote peer
//!
//! The second gap step 3d found, recorded rather than solved: every `Trunk`
//! reader was a synchronous, non-blocking `poll()`, so a `ServedEgress`
//! implementing RFC 8216bis §6.2.5.2 blocking reload had nothing to wait
//! *on* — only a poll-with-backoff loop. [`Trunk::listen`] closes that gap
//! by handing back a [`ProgressListener`] wrapping
//! [`event_listener::EventListener`] — the exact runtime-agnostic primitive
//! `hls_runtime::server::MediaStore::listen` already returns (an already
//! std+`event-listener`-feature dependency of this crate's sibling, and now
//! of this one), not a hand-rolled parallel mechanism, so a caller ports
//! mechanically: `.await` it under any executor, or call
//! [`ProgressListener::wait_deadline`] with no executor at all — precisely
//! `MediaStore::listen`'s own two documented ways to wait.
//!
//! **The writer never blocks on this.** [`SegmentWriter::publish_part`]/
//! [`SegmentWriter::publish_segment`] call `Event::notify(usize::MAX)`, which
//! wakes every currently-registered listener without waiting for any of
//! them to actually resume running — the same non-blocking-producer
//! guarantee this module makes everywhere else
//! ([`TrunkWriter::publish`]'s doc), extended to a wake channel instead of a
//! data ring. A registered [`ProgressListener`] that nobody ever polls or
//! waits on again (a vanished HTTP peer, a wedged executor) costs the
//! writer nothing beyond that one `notify` call's O(waiter-count) fan-out —
//! it never becomes a wait.
//!
//! **Bounded by [`TrunkConfig::waiter_capacity`], independent of the part
//! ring.** [`Trunk::listen`] refuses (`None`) once `waiter_capacity`
//! concurrent [`ProgressListener`]s are outstanding. A registration is a few
//! dozen bytes, so a generous bound is a
//! resource-exhaustion backstop far above any real viewer count, not a
//! viewer limit; one HTTP request per `listen()` call is a supported shape.
//! A caller that nonetheless gets `None` parks on
//! [`Trunk::waiter_slot_freed`] (never a sleep-poll) and treats an expired
//! [`crate::egress::AwaitPolicy`] as "answer unavailable now". Composing
//! with [`crate::egress::AwaitPolicy`]'s deadline is the caller's
//! conversion of `AwaitPolicy::deadline` (a [`stage::Instant`]) to the
//! `std::time::Instant` it already anchors that `stage::Instant` to, passed to
//! [`ProgressListener::wait_deadline`] (or wrapped in the caller's own
//! executor timeout around the `Future` impl).
//!
//! **Sample wake.** A sample/event publish, a track-set change and a writer
//! hand-off notify a separate `data` event (one `notify` per publish,
//! independent of cursor count). [`SampleCursor::next`] registers on it
//! before polling, so an idle consumer parks without taking the trunk lock.

mod logs;
pub(crate) use logs::*;
pub use logs::{ArchiveOverrun, EventAnchor, EventEntry, PartEntry, SegmentEntry};

use broadcast_core::ids::TrackId;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::ids::SegmentSeq;
use broadcast_common::clock33::PTS_HZ;
use broadcast_core::stage;
use broadcast_core::units::MILLIS_PER_SEC;
use broadcast_hls::PartIndex;
use bytes::Bytes;
use event_listener::{Event, EventListener, Listener};
use thiserror::Error;
use timed_metadata::{MediaTime, TimeAnchor, TimedEvent};

use transmux::{Sample, TrackSpec};

/// Which retention discipline a published entry follows once inside the
/// [`Trunk`]'s sample ring.
///
/// Named `RetentionClass`, not `Retention` — the tiered hot/cold archive
/// policy, [`crate::retention::Retention`], owns that name for an unrelated
/// concept. This is the
/// orthogonal, in-ring question of "how eagerly can this entry be evicted",
/// decided per [`TrunkWriter::publish`] call by whoever is feeding the
/// writer — it reflects a *track's* nature (video/audio vs. an SCTE-35
/// section PID), not something intrinsic to a [`transmux::Sample`] itself,
/// so it is not a field the spec's `Sample` type carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RetentionClass {
    /// Regular-cadence media samples (audio, video, ...): count-bounded, and
    /// ordinary eviction is reported to a lagging [`SampleCursor`] as
    /// [`SampleCursorItem::Lagged`] — a consumer that misses a video frame is
    /// gapped, not wrong; it resumes from the next sample.
    Timed,
    /// Irregular, semantically-critical entries — an SCTE-35 splice cue, a
    /// subtitle sample — where losing one leaves a consumer's *derived
    /// state* wrong, not merely gapped: a missed splice cue means splicing
    /// in the wrong place, or not at all.
    ///
    /// # The retention rule
    ///
    /// A `Sparse` entry lives in a ring bounded **independently** of the
    /// `Timed` ring ([`TrunkConfig::sparse_capacity`], separate from
    /// [`TrunkConfig::timed_capacity`]). It is therefore never evicted
    /// "merely because a time window rolled" on the unrelated `Timed`
    /// class: no volume of video/audio publishes can push a still-live
    /// splice cue out of the trunk, because `Timed` publishes never touch
    /// the `Sparse` ring at all. A `Sparse` entry is only evicted once
    /// `Sparse` publish volume *itself* exceeds the `Sparse` ring's own
    /// bound — and when that happens, [`SampleCursor::poll`] reports it as
    /// [`SampleCursorItem::Degraded`], not ordinary `Lagged`: a distinct,
    /// stronger signal, because the consumer's semantic state (e.g. "where
    /// the next ad break splices") is now wrong. A consumer that sees
    /// `Lagged` should simply resume from the next sample; a consumer that
    /// sees `Degraded` should treat its derived state as unsynchronised
    /// until the next authoritative signal (a fresh cue, a manifest
    /// reload) re-establishes it — resuming silently would splice on stale
    /// information.
    Sparse,
}

/// Construction parameters for a [`Trunk`].
///
/// # Why every capacity is a [`NonZeroUsize`], not a validated `usize`
///
/// A zero capacity is not a value this type rejects — it is a value this type
/// **cannot represent**. Every ring in this module evicts its oldest entry
/// when `entries.len() == capacity`, so a zero capacity would evict every
/// entry the instant it was pushed, and a zero waiter cap would make
/// [`Trunk::listen`] incapable of ever registering anybody: not a
/// configuration, a broken one.
///
/// Two weaker designs were considered and rejected:
///
/// - **Panicking on zero in [`Trunk::new`]** (what this type did before):
///   internally consistent, but a library that panics on a value which
///   arrives *from a file* is a real operational hazard, not a style
///   question — `multimux` takes its routes from a JSON config, so once
///   these capacities become operator-configurable a stray `0` would take
///   down the server process instead of producing a config error. It also
///   contradicted `transmux::Mp4Demux::new`'s deliberate
///   panic-to-fallible change, which is exactly the kind of
///   two-crates-apart inconsistency that makes an API feel arbitrary.
/// - **A fallible `TrunkConfig` constructor returning `Result<Self, _>`** (the
///   `Mp4Demux` shape): correct, but strictly worse *here*.
///   `Mp4Demux` already returns `Result` as part of its `Stage`
///   contract and already has an `Error` type; `TrunkConfig` has neither, so
///   this would mean inventing a construction error type and threading
///   `?`/`unwrap` through every construction site to encode one bit of
///   information the type system can carry for free. `NonZeroUsize` puts
///   the invariant *in the signature*, where a reader learns it without
///   reading this doc — and, for the JSON-config hazard specifically, a
///   `serde` deserialize of `0` into a `NonZeroUsize` field already fails as
///   an ordinary deserialization error at the config boundary, with no
///   hand-written check and no panic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrunkConfig {
    /// Bound, in entry count, on the [`RetentionClass::Timed`] ring.
    pub timed_capacity: NonZeroUsize,
    /// Bound, in entry count, on the [`RetentionClass::Sparse`] ring —
    /// independent of `timed_capacity`; see [`RetentionClass::Sparse`] for
    /// why that independence is the entire point of the retention rule.
    pub sparse_capacity: NonZeroUsize,
    /// Bound, in entry count, on the segment log. **Also** the bound a
    /// pinning [`SegmentCursor`]'s retention is measured against — see
    /// [The DVR contradiction](self#the-dvr-contradiction-losslessness-from-retention-not-back-pressure)
    /// for why there is deliberately no second, independent "pin depth"
    /// knob.
    pub segment_capacity: NonZeroUsize,
    /// Bound, in entry count, on the event log — **and** on its segment
    /// boundary table (`EventLog::segment_starts`). See
    /// [The event log](self#the-event-log-90-khz-absolute-and-the-b1-crux)
    /// for why a segment-relative event's target boundary shares this one
    /// knob rather than getting a second, independently-tuned one —
    /// exactly [`TrunkConfig::segment_capacity`]'s "no second capacity
    /// knob" precedent for pinning.
    pub event_capacity: NonZeroUsize,
    /// Bound, in entry count, on the live-part log (step 3b-iv). See
    /// [The live-part log](self#the-live-part-log-parts-before-their-segment-closes).
    pub part_capacity: NonZeroUsize,
    /// How many concurrent [`Trunk::listen`] registrations this trunk honors
    /// at once. Independent of `part_capacity`: a registration is a few dozen
    /// bytes, so the bound is a resource-exhaustion backstop, not a viewer
    /// limit. Replace it with [`TrunkConfig::with_waiter_capacity`].
    pub waiter_capacity: NonZeroUsize,
    /// Bound, in entry count, on the writer hand-off log: how many source
    /// reconnects a cursor may fall behind before it reports the lost
    /// discontinuity as ordinary `Lagged`.
    pub handover_log_capacity: NonZeroUsize,
    /// Bound, in entry count, on the track-change log: markers are normally
    /// evicted by the `Timed` ring, so this only bites on pathological
    /// flapping, where a cursor that needed an evicted marker is handed
    /// [`SampleCursorItem::TracksLagged`].
    pub track_change_log_capacity: NonZeroUsize,
    /// How long a [`SegmentWriter::publish_segment`] parked on
    /// [`ArchiveOverrun::StallIngest`] waits for the pin it is blocked on
    /// before it gives up and evicts anyway.
    pub stall_ingest_max_wait: Duration,
}

/// Every ring bound of a [`TrunkConfig`], named so none can be transposed.
/// The library supplies no value for any field:
///
/// ```compile_fail
/// let _ = media_plane::trunk::TrunkLimits::default();
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrunkLimits {
    /// See [`TrunkConfig::timed_capacity`].
    pub timed_capacity: NonZeroUsize,
    /// See [`TrunkConfig::sparse_capacity`].
    pub sparse_capacity: NonZeroUsize,
    /// See [`TrunkConfig::segment_capacity`].
    pub segment_capacity: NonZeroUsize,
    /// See [`TrunkConfig::event_capacity`].
    pub event_capacity: NonZeroUsize,
    /// See [`TrunkConfig::part_capacity`].
    pub part_capacity: NonZeroUsize,
    /// See [`TrunkConfig::waiter_capacity`].
    pub waiter_capacity: NonZeroUsize,
    /// See [`TrunkConfig::handover_log_capacity`].
    pub handover_log_capacity: NonZeroUsize,
    /// See [`TrunkConfig::track_change_log_capacity`].
    pub track_change_log_capacity: NonZeroUsize,
    /// See [`TrunkConfig::stall_ingest_max_wait`].
    pub stall_ingest_max_wait: Duration,
}

impl TrunkConfig {
    /// A configuration with every bound the caller's. Nothing is validated
    /// and nothing needs to be: [`NonZeroUsize`] makes the only invalid value
    /// unrepresentable — see
    /// [this type's own docs](TrunkConfig#why-every-capacity-is-a-nonzerousize-not-a-validated-usize).
    #[must_use]
    pub const fn new(limits: TrunkLimits) -> Self {
        TrunkConfig {
            timed_capacity: limits.timed_capacity,
            sparse_capacity: limits.sparse_capacity,
            segment_capacity: limits.segment_capacity,
            event_capacity: limits.event_capacity,
            part_capacity: limits.part_capacity,
            waiter_capacity: limits.waiter_capacity,
            handover_log_capacity: limits.handover_log_capacity,
            track_change_log_capacity: limits.track_change_log_capacity,
            stall_ingest_max_wait: limits.stall_ingest_max_wait,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test_limits() -> TrunkLimits {
        let n = |n: usize| NonZeroUsize::new(n).unwrap_or(NonZeroUsize::MIN);
        TrunkLimits {
            timed_capacity: n(64),
            sparse_capacity: n(16),
            segment_capacity: n(8),
            event_capacity: n(64),
            part_capacity: n(64),
            waiter_capacity: n(65_536),
            handover_log_capacity: n(WRITER_HANDOVER_LOG_CAPACITY),
            track_change_log_capacity: n(TRACK_CHANGE_LOG_CAPACITY),
            stall_ingest_max_wait: STALL_INGEST_MAX_WAIT,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        TrunkConfig::new(Self::for_test_limits())
    }

    /// Replace [`TrunkConfig::timed_capacity`].
    #[must_use]
    pub fn with_timed_capacity(mut self, capacity: NonZeroUsize) -> Self {
        self.timed_capacity = capacity;
        self
    }

    /// Replace [`TrunkConfig::sparse_capacity`].
    #[must_use]
    pub fn with_sparse_capacity(mut self, capacity: NonZeroUsize) -> Self {
        self.sparse_capacity = capacity;
        self
    }

    /// Replace [`TrunkConfig::segment_capacity`].
    #[must_use]
    pub fn with_segment_capacity(mut self, capacity: NonZeroUsize) -> Self {
        self.segment_capacity = capacity;
        self
    }

    /// Replace [`TrunkConfig::event_capacity`].
    #[must_use]
    pub fn with_event_capacity(mut self, capacity: NonZeroUsize) -> Self {
        self.event_capacity = capacity;
        self
    }

    /// Replace [`TrunkConfig::part_capacity`].
    #[must_use]
    pub fn with_part_capacity(mut self, capacity: NonZeroUsize) -> Self {
        self.part_capacity = capacity;
        self
    }

    /// Replace [`TrunkConfig::waiter_capacity`].
    #[must_use]
    pub fn with_waiter_capacity(mut self, waiter_capacity: NonZeroUsize) -> Self {
        self.waiter_capacity = waiter_capacity;
        self
    }
}

/// The shared state behind one [`Trunk`]: the two sample [`ClassLog`]s, the
/// [`SegmentLog`], the [`EventLog`], and the [`PartLog`]. See
/// [The event log](self#the-event-log-90-khz-absolute-and-the-b1-crux) for
/// why the event log needed its own shape rather than being a third copy of
/// the other two, and
/// [The live-part log](self#the-live-part-log-parts-before-their-segment-closes)
/// for the fourth.
struct TrunkState {
    timed: ClassLog,
    sparse: ClassLog,
    segments: SegmentLog,
    events: EventLog,
    parts: PartLog,
    /// Positions at which a [`TrunkWriter`] was re-issued after a previous
    /// one was dropped — see [`Trunk::writer`] and `WriterHandover`.
    handovers: WriterHandoverLog,
    track_changes: TrackChangeLog,
    /// The program's current complete track set — see
    /// [`TrunkWriter::set_tracks`] for why this is always a full replacement
    /// snapshot, never a delta. `Arc<[TrackSpec]>` rather than a bare `Vec`
    /// so [`Trunk::tracks`] hands back a clone of the *reference*, not the
    /// whole set, to every caller — cheap even for a many-track program.
    tracks: Arc<[TrackSpec]>,
    /// Bumped by exactly one on every [`TrunkWriter::set_tracks`] call — see
    /// [`Trunk::track_generation`] for why a consumer compares this instead
    /// of the track [`Vec`] itself.
    track_generation: u64,
}

/// The sample ring: bounded, dual-retention-class, single-writer,
/// multi-cursor. See the [module docs](self) for the design this
/// implements and the benchmark that shaped it.
///
/// Always held as `Arc<Trunk>` — [`Trunk::writer`] and [`Trunk::subscribe`]
/// take `self: &Arc<Self>` because a [`TrunkWriter`]/[`SampleCursor`] each
/// need to keep the shared state alive independently of the `Trunk` handle
/// that created them, exactly as the original trunk benchmark's validated shape
/// does.
pub struct Trunk {
    state: Mutex<TrunkState>,
    /// Wakes a [`SegmentWriter::publish_segment`] parked on
    /// [`ArchiveOverrun::StallIngest`] once a pin it is waiting on advances
    /// (a [`SegmentCursor::poll`] consuming further) or is released (its
    /// cursor dropped). Paired with `state` in the usual `Condvar` idiom:
    /// `wait` atomically releases the `Mutex` while parked, so a stalled
    /// segment publish does not hold the lock other `Trunk` operations
    /// (sample publish, any cursor's `poll`) need — see
    /// [The DVR contradiction](self#the-dvr-contradiction-losslessness-from-retention-not-back-pressure).
    segment_pin_released: Condvar,
    /// Guards [`Trunk::writer`]'s single-take — the **samples + events** ring
    /// group. See [One writer per ring group](self#one-writer-per-ring-group-not-one-writer-per-trunk).
    writer_taken: AtomicBool,
    /// Guards [`Trunk::segment_writer`]'s single-take — the
    /// **segments + parts** ring group, taken independently of
    /// `writer_taken` so a segmenter and the ingest driver can each hold
    /// their own write handle at once. See
    /// [One writer per ring group](self#one-writer-per-ring-group-not-one-writer-per-trunk).
    segment_writer_taken: AtomicBool,
    /// `true` once [`Trunk::writer`] has succeeded at least once — lets
    /// `writer` distinguish "the first take" (nothing to report; no reader
    /// could possibly be missing anything yet) from "a re-issue after a
    /// previous `TrunkWriter` was dropped" (record a `WriterHandover` so
    /// an already-subscribed [`SampleCursor`] can report the discontinuity —
    /// see [`Trunk::writer`]).
    writer_issued_once: AtomicBool,
    /// Broad "a part or a segment close was just published, go re-check
    /// your condition" notification — see
    /// [The reader-wake primitive](self#the-reader-wake-primitive-listen-not-one-registration-per-remote-peer).
    /// Bumped by exactly [`SegmentWriter::publish_part`]/
    /// [`SegmentWriter::publish_segment`] and, since the ingress track-set
    /// plumbing (issue #781), [`TrunkWriter::set_tracks`] — never by a
    /// sample/event publish (nothing today waits on those through this
    /// channel). Track-set changes are rare compared to samples/parts, so
    /// folding them into this same broad wake is additive scope, not a new
    /// channel to reason about.
    progress: Event,
    /// Dedicated wake for a freed [`Trunk::listen`] waiter slot — the event a
    /// caller parked on [`Trunk::waiter_slot_freed`] waits on. Kept SEPARATE
    /// from `progress` on purpose: `progress` is the broad part/segment-close
    /// wake every `listen()` waiter (blocking reload, push loop, egress) is
    /// registered on, so reusing it here would let one waiter's *slot release*
    /// wake every other waiter — and each of those, dropping its own
    /// `ProgressListener` to re-listen, would release another slot and wake the
    /// rest again: a ping-pong wake-storm with no media progress at all (100%
    /// CPU for as long as >=2 callers keep re-listening). See `WaiterSlot`'s
    /// `Drop`.
    slot_freed: Event,
    /// Count of currently-registered, not-yet-dropped [`ProgressListener`]s —
    /// what bounds [`Trunk::listen`] against `waiter_cap`. A plain
    /// `AtomicUsize`, not part of `state`'s `Mutex`, so registering/releasing
    /// a listener never contends the same lock `publish`/`poll` do.
    waiter_count: AtomicUsize,
    /// Test-only probe: the number of publishers currently parked in
    /// [`ArchiveOverrun::StallIngest`]'s wait. Lets a test observe "blocked"
    /// directly instead of waiting a fixed time and inferring it.
    #[cfg(test)]
    stalled_publishers: AtomicUsize,
    /// Test-only probe: how many times `state` has been locked.
    #[cfg(test)]
    lock_takes: AtomicUsize,
    /// Copy of [`TrunkConfig::waiter_capacity`], read without locking `state` —
    /// the cap [`Trunk::listen`] enforces against `waiter_count`.
    waiter_cap: usize,
    /// The configuration this trunk was built from (issue #2554): capacities
    /// are readable via [`Self::config`].
    config: TrunkConfig,
    /// Wake for new sample-ring-group data: bumped by every
    /// [`TrunkWriter::publish`]/[`TrunkWriter::publish_event`]/
    /// [`TrunkWriter::set_tracks`] and by a [`TrunkWriter`] drop (a writer
    /// hand-off a cursor reports). What [`SampleCursor::next`] and
    /// [`Trunk::data_listener`] await. Separate from `progress` so the
    /// per-sample notify never wakes a part/segment waiter.
    data: Event,
    /// Registered, not-yet-dropped [`DataWake`]s. A publisher reads it
    /// while still holding `state`, so the mutex alone orders it against a
    /// waiter's register-then-poll and a publish with no waiter skips the
    /// `notify` (whose fence would otherwise cost every publish).
    data_waiters: AtomicUsize,
    /// Bumped, after the mutation and while `state` is still held, by every
    /// publish that can change a rendered playlist or manifest: a part, a
    /// segment, an event, a track-set change, a segment start or a time
    /// anchor. Never by a sample publish. See [`Trunk::generation`].
    generation: AtomicU64,
}

impl Trunk {
    /// Construct a fresh, empty `Trunk`.
    ///
    /// Cannot fail and cannot panic on its configuration: every
    /// [`TrunkConfig`] capacity is a [`NonZeroUsize`], so the one invalid
    /// value (zero — a ring that evicts every entry the instant it is
    /// pushed) is unrepresentable rather than merely rejected. See
    /// [`TrunkConfig`]'s own docs for why that replaced this method's
    /// former five `assert!`s.
    pub fn new(config: TrunkConfig) -> Arc<Trunk> {
        Arc::new(Trunk {
            state: Mutex::new(TrunkState {
                timed: ClassLog::new(config.timed_capacity.get()),
                sparse: ClassLog::new(config.sparse_capacity.get()),
                segments: SegmentLog::new(config.segment_capacity.get()),
                events: EventLog::new(config.event_capacity.get()),
                parts: PartLog::new(config.part_capacity.get()),
                handovers: WriterHandoverLog::new(config.handover_log_capacity.get()),
                track_changes: TrackChangeLog::new(config.track_change_log_capacity.get()),
                tracks: Arc::from(Vec::new()),
                track_generation: 0,
            }),
            segment_pin_released: Condvar::new(),
            writer_taken: AtomicBool::new(false),
            segment_writer_taken: AtomicBool::new(false),
            writer_issued_once: AtomicBool::new(false),
            progress: Event::new(),
            slot_freed: Event::new(),
            waiter_count: AtomicUsize::new(0),
            #[cfg(test)]
            stalled_publishers: AtomicUsize::new(0),
            #[cfg(test)]
            lock_takes: AtomicUsize::new(0),
            waiter_cap: config.waiter_capacity.get(),
            config,
            data: Event::new(),
            data_waiters: AtomicUsize::new(0),
            generation: AtomicU64::new(0),
        })
    }

    /// The [`TrunkConfig`] this trunk was built from, so callers (and tests)
    /// can read back the capacities it carries (issue #2554).
    pub fn config(&self) -> &TrunkConfig {
        &self.config
    }
    /// other thread while it held this lock cannot turn every later writer or
    /// reader into a panic, so no recovery wrapper is needed. (Every critical
    /// section here is a bounded push/pop or counter update with no foreign
    /// code inside — see [`crate::retention`] for why the sink hand-off stays
    /// outside any lock this type takes.)
    fn lock_state(&self) -> MutexGuard<'_, TrunkState> {
        #[cfg(test)]
        self.lock_takes.fetch_add(1, Ordering::Relaxed);
        self.state.lock()
    }

    /// Take the one [`TrunkWriter`] for this `Trunk` — the write handle for
    /// the **samples + events** ring group ([`TrunkWriter::publish`]/
    /// [`TrunkWriter::publish_event`]). See
    /// [One writer per ring group](self#one-writer-per-ring-group-not-one-writer-per-trunk)
    /// for the invariant this enforces (and why it does not also cover
    /// [`Trunk::segment_writer`]'s group).
    ///
    /// Returns `None` while a [`TrunkWriter`] is currently checked out — at
    /// most one holder at a time, enforced here rather than left as a
    /// documented-only convention, because a second concurrent sample/event
    /// writer would silently interleave two unrelated publish sequences into
    /// the same ring with no way for a reader to tell them apart.
    ///
    /// **Re-issuable**: once a previously-issued `TrunkWriter` is dropped
    /// (its `Drop` releases the slot — see that impl), this succeeds again,
    /// which is exactly what a source reconnect needs: the replacement
    /// writer keeps publishing into the *same* rings the original writer's
    /// cursors are already reading, rather than orphaning every subscriber
    /// on a stream that no longer receives writes. A re-issue past the
    /// first is recorded as a `WriterHandover` at the rings' current
    /// publish position, so an already-subscribed [`SampleCursor`] reports
    /// the hand-off in-band ([`SampleCursorItem::Discontinuity`]) at exactly
    /// the point the new writer's first sample follows the old writer's
    /// last, without needing to resubscribe.
    pub fn writer(self: &Arc<Self>) -> Option<TrunkWriter> {
        self.writer_taken
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        if self.writer_issued_once.swap(true, Ordering::AcqRel) {
            // Not the first take: a previous `TrunkWriter` was dropped and
            // this is its replacement. Record where in each ring the
            // hand-off happened so existing cursors can report it.
            self.note_break();
        }
        Some(TrunkWriter {
            trunk: Arc::clone(self),
        })
    }

    fn note_break(&self) {
        let mut state = self.lock_state();
        let handover = WriterHandover {
            timed_at: state.timed.published,
            sparse_at: state.sparse.published,
        };
        state.handovers.push(handover);
    }

    /// Take the one [`SegmentWriter`] for this `Trunk` — the write handle for
    /// the **segments + parts** ring group ([`SegmentWriter::publish_segment`]/
    /// [`SegmentWriter::publish_part`]/[`SegmentWriter::note_segment_start`]/
    /// [`SegmentWriter::set_time_anchor`]), independent of [`Trunk::writer`]'s
    /// group so a segmenter can hold this while the ingest driver
    /// simultaneously holds a [`TrunkWriter`] — see
    /// [One writer per ring group](self#one-writer-per-ring-group-not-one-writer-per-trunk)
    /// for why the split is safe and what it does and does not guarantee
    /// across rings.
    ///
    /// Returns `None` while a previously-issued [`SegmentWriter`] is still
    /// alive — this ring group has exactly one live writer too, guarded by
    /// its own `AtomicBool` rather than [`Trunk::writer`]'s, for exactly the
    /// same reason: a second concurrent segment/part writer would silently
    /// interleave two unrelated publish sequences into the segment or part
    /// ring. Like [`Trunk::writer`] it is **re-issuable**: dropping the
    /// handle releases the slot, so a later call succeeds again (resume
    /// numbering from [`SegmentWriter::next_sequence_number`]).
    pub fn segment_writer(self: &Arc<Self>) -> Option<SegmentWriter> {
        self.segment_writer_taken
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| SegmentWriter {
                trunk: Arc::clone(self),
            })
    }

    /// Subscribe a new [`SampleCursor`], starting from *now* — the next
    /// entry [`TrunkWriter::publish`] produces after this call, not any
    /// backlog already in either ring. See [`Trunk::subscribe_from_backlog`]
    /// for the seek-to-past variant this method's own docs used to
    /// anticipate (a consumer built *after* samples it needs already landed
    /// in the ring — e.g. a segmenter reacting to the same batch that
    /// announced its program — wants that one instead).
    ///
    /// # This call *is* fan-out — read this before calling it per connection
    ///
    /// the original trunk benchmark measured writer cost as **O(N) in cursor
    /// count** (956 ns → 9.98 µs from 1 → 16 readers; spec §3.1) — every
    /// cursor contends the same shared lock every publish. **A cursor is
    /// for a distinct consumer of the stream** (a segmenter, a DVR writer,
    /// an analysis tap, one push relay) — **never** one per peer of a
    /// one-to-many protocol. Supported reader count is **single-digit by
    /// design**: LL-HLS serving a thousand viewers takes **one** cursor
    /// here and fans out to its viewers itself, at the layer that already
    /// holds per-viewer state anyway. Do not call this once per connection;
    /// there is no tee, broadcast channel, or per-consumer queue to reach
    /// for instead — a sample's payload is already [`bytes::Bytes`], so
    /// fan-out beyond this one cursor is a refcount bump the relay performs
    /// itself, not something this type needs to do for you.
    ///
    /// # A cursor created in the gap between a writer drop and its re-issue
    /// never sees a spurious `Discontinuity`
    ///
    /// [`SampleCursorItem::Discontinuity`] reports a writer hand-off
    /// **relative to what this specific cursor could have observed
    /// continuity across**, not merely "any hand-off recorded after this
    /// call": one recorded at or before this cursor's own starting position
    /// on both classes (nothing was published on either ring between this
    /// `subscribe` call and the hand-off) is consumed silently — reporting
    /// it would mean a cursor's *very first* `poll` ever is a spurious
    /// "discontinuity" from data it never had any continuity with in the
    /// first place.
    pub fn subscribe(self: &Arc<Self>) -> SampleCursor {
        let state = self.lock_state();
        SampleCursor {
            trunk: Arc::clone(self),
            timed_consumed: state.timed.published,
            sparse_consumed: state.sparse.published,
            handovers_consumed: state.handovers.published,
            track_changes_consumed: state.track_changes.published,
            subscribe_timed_at: state.timed.published,
            subscribe_sparse_at: state.sparse.published,
            last_timed: None,
            damage: Vec::new(),
        }
    }

    /// Subscribe a new [`SampleCursor`], starting from the **oldest entry
    /// each ring currently retains** instead of [`Trunk::subscribe`]'s
    /// "now" — i.e. this cursor's first `poll` replays whatever backlog is
    /// still resident in the `Timed` ring and the `Sparse` ring, each
    /// independently, before catching up to the live tail.
    ///
    /// This is the "seek-to-past variant" [`Trunk::subscribe`]'s own docs
    /// anticipated ("a later step may add a seek-to-past variant... this
    /// step does not need one") — the step turned out to be issue #808's
    /// segment-bridge fix: a [`TrunkWriter::publish`] batch that lands
    /// *before* a consumer subscribes (e.g. the very same `feed` call that
    /// both announces a program and publishes its first samples) is
    /// otherwise invisible to a [`Trunk::subscribe`] cursor forever, even
    /// though the samples are sitting right there in the ring.
    ///
    /// # Replay is bounded by ring capacity, not "everything ever published"
    ///
    /// This does **not** reach further back than what each ring still
    /// holds: an entry already evicted by [`TrunkConfig::timed_capacity`]/
    /// [`TrunkConfig::sparse_capacity`] before this call is gone, exactly as
    /// it would be for any other cursor — there is no unbounded replay log
    /// behind this method, only the same fixed-size rings every other
    /// cursor reads. Concretely: this cursor starts at each ring's current
    /// `base` (the oldest index still resident), not index 0, so its first
    /// `poll` never reports a spurious `Lagged`/`Degraded` for data that was
    /// evicted *before* this call — from this cursor's point of view,
    /// "backlog" means "what the ring can show me right now", not "what was
    /// ever published". Both retention classes replay this way,
    /// independently: a `Timed` backlog and a `Sparse` backlog are each
    /// bounded by their own ring's own capacity.
    ///
    /// [`SampleCursorItem::Lagged`]/[`SampleCursorItem::Degraded`] still
    /// fire exactly as they do for a [`Trunk::subscribe`] cursor for any
    /// loss that happens **after** this call — falling behind the live tail
    /// once subscribed is reported in-band the same way for both kinds of
    /// cursor; only the starting position differs.
    ///
    /// # This call *is* fan-out — read this before calling it per connection
    ///
    /// Exactly [`Trunk::subscribe`]'s own fan-out warning, verbatim: writer
    /// cost is **O(N) in cursor count** (the original trunk benchmark measured 956 ns
    /// → 9.98 µs from 1 → 16 readers; spec §3.1) — every cursor contends the
    /// same shared lock every publish. **A cursor is for a distinct
    /// consumer of the stream**, **never** one per peer of a one-to-many
    /// protocol. Supported reader count is **single-digit by design**; do
    /// not call this once per connection.
    pub fn subscribe_from_backlog(self: &Arc<Self>) -> SampleCursor {
        self.subscribe_from_backlog_with_tracks().0
    }

    /// [`Trunk::subscribe_from_backlog`] plus the [`Trunk::track_generation`]
    /// and [`Trunk::tracks`] current at the instant the cursor was created,
    /// all read under one lock acquisition. A `set_tracks` can therefore never
    /// fall between the cursor's position and the returned generation: every
    /// [`SampleCursorItem::TracksChanged`] the cursor will report has a
    /// generation at or below the returned one only if it was already
    /// resident at subscribe time, and every later one is strictly above it.
    pub fn subscribe_from_backlog_with_tracks(
        self: &Arc<Self>,
    ) -> (SampleCursor, u64, Arc<[TrackSpec]>) {
        let state = self.lock_state();
        let cursor = SampleCursor {
            trunk: Arc::clone(self),
            timed_consumed: state.timed.base,
            sparse_consumed: state.sparse.base,
            handovers_consumed: state.handovers.base,
            track_changes_consumed: if state
                .track_changes
                .entries
                .front()
                .is_some_and(|first| first.timed_at > state.timed.base)
            {
                0
            } else {
                state.track_changes.base
            },
            subscribe_timed_at: state.timed.base,
            subscribe_sparse_at: state.sparse.base,
            last_timed: None,
            damage: Vec::new(),
        };
        (cursor, state.track_generation, Arc::clone(&state.tracks))
    }

    /// Diagnostic: entries currently resident in the `Timed` ring. Never
    /// exceeds [`TrunkConfig::timed_capacity`].
    pub fn timed_len(&self) -> usize {
        self.lock_state().timed.entries.len()
    }

    /// Diagnostic: entries currently resident in the `Sparse` ring. Never
    /// exceeds [`TrunkConfig::sparse_capacity`].
    #[cfg(test)]
    pub(crate) fn sparse_len(&self) -> usize {
        self.lock_state().sparse.entries.len()
    }

    /// Subscribe a new **non-pinning** [`SegmentCursor`], starting from
    /// *now* — the same "next entry only, no backlog" rule as
    /// [`Trunk::subscribe`], and the same single-digit-reader,
    /// one-cursor-per-distinct-consumer guidance from that method's docs
    /// applies here verbatim (this cursor contends exactly the lock
    /// `subscribe`'s cursors do).
    ///
    /// This cursor is **not** protected by [`ArchiveOverrun`]: if it falls
    /// behind the segment log's ordinary [`TrunkConfig::segment_capacity`]
    /// eviction, it simply sees [`SegmentCursorItem::Lagged`], exactly like
    /// an ordinary [`RetentionClass::Timed`] sample reader. Use this for a
    /// consumer that tolerates ordinary loss (LL-HLS window rendering,
    /// catch-up within the live window) — use [`Trunk::pin_segments`]
    /// instead for a consumer that must not miss a segment (DVR/archive).
    pub fn subscribe_segments(self: &Arc<Self>) -> SegmentCursor {
        let state = self.lock_state();
        SegmentCursor {
            trunk: Arc::clone(self),
            consumed: state.segments.log.published,
            pin_id: None,
            done: false,
        }
    }

    /// Subscribe a new **pinning** [`SegmentCursor`] for a DVR/archive
    /// consumer that must not miss a segment — see
    /// [The DVR contradiction](self#the-dvr-contradiction-losslessness-from-retention-not-back-pressure)
    /// for the full design story this method is the entry point for.
    ///
    /// `on_overrun` is this cursor's chosen [`ArchiveOverrun`] for the one
    /// moment its guarantee runs out: the segment log at
    /// [`TrunkConfig::segment_capacity`], about to evict an entry this
    /// cursor has not yet consumed. There is no default parameter here on
    /// purpose — pinning is an explicit request for a stronger guarantee
    /// than [`Trunk::subscribe_segments`] gives, so the trade made when that
    /// guarantee cannot be kept is an explicit choice too, not a silent
    /// fallback.
    ///
    /// Also starts from *now*, and also single-digit-by-design — the same
    /// fan-out rule as [`Trunk::subscribe`] and [`Trunk::subscribe_segments`]
    /// applies; a pinning cursor is exactly as expensive per publish as any
    /// other.
    pub fn pin_segments(self: &Arc<Self>, on_overrun: ArchiveOverrun) -> SegmentCursor {
        let mut state = self.lock_state();
        let pin_id = state.segments.next_pin_id;
        state.segments.next_pin_id += 1;
        let consumed = state.segments.log.published;
        state.segments.pins.insert(
            pin_id,
            PinState {
                consumed,
                policy: on_overrun,
                terminated: false,
            },
        );
        SegmentCursor {
            trunk: Arc::clone(self),
            consumed: 0,
            pin_id: Some(pin_id),
            done: false,
        }
    }

    /// Diagnostic: entries currently resident in the segment log. Never
    /// exceeds [`TrunkConfig::segment_capacity`] — true even with an
    /// un-acking pinning cursor attached, which is exactly the property
    /// [The DVR contradiction](self#the-dvr-contradiction-losslessness-from-retention-not-back-pressure)'s
    /// "pinning is bounded" claim means.
    pub fn segment_len(&self) -> usize {
        self.lock_state().segments.log.entries.len()
    }

    /// Subscribe a new [`EventCursor`] over the event log, starting from
    /// *now* — the same "next entry only, no backlog" rule as
    /// [`Trunk::subscribe`]/[`Trunk::subscribe_segments`], and the same
    /// single-digit-reader, one-cursor-per-distinct-consumer guidance
    /// applies here verbatim (this cursor contends exactly the lock every
    /// other cursor does).
    ///
    /// A streaming consumer — e.g. a playback scheduler that wants every
    /// event as it resolves — wants this. A point-in-time query — "what has
    /// resolved for segment N" (a manifest renderer), or "what resolved
    /// between T1 and T2" (that same scheduler, replaying its window) —
    /// wants [`Trunk::events_in_segment`]/[`Trunk::events_between`] instead;
    /// both read the same log, just as a snapshot rather than a moving
    /// position. See
    /// [The event log](self#the-event-log-90-khz-absolute-and-the-b1-crux).
    pub fn subscribe_events(self: &Arc<Self>) -> EventCursor {
        let state = self.lock_state();
        EventCursor {
            trunk: Arc::clone(self),
            consumed: state.events.log.published,
        }
    }

    /// Every currently-**resolved** ([`EventAnchor::Media`]) event whose
    /// media time falls in the half-open range `[from, to)` — start
    /// inclusive, end exclusive. An entry still `Segment`/`Utc`-anchored
    /// never appears here: it has no honest media time yet, and
    /// fabricating one to satisfy this query would be exactly B1 — see
    /// [The event log](self#the-event-log-90-khz-absolute-and-the-b1-crux).
    pub fn events_between(&self, from: MediaTime, to: MediaTime) -> Vec<EventEntry> {
        let state = self.lock_state();
        state
            .events
            .log
            .entries
            .iter()
            .filter(|e| matches!(e.anchor, EventAnchor::Media(t) if t.ticks_90khz() >= from.ticks_90khz() && t.ticks_90khz() < to.ticks_90khz()))
            .cloned()
            .collect()
    }

    /// The wall-clock anchor this trunk's event log has been given, if any.
    ///
    /// Returns `None` until [`SegmentWriter::set_time_anchor`] has been
    /// called — exactly the same `None` that makes
    /// [`EventAnchor::Utc`]-anchored entries stay unresolved.
    pub fn time_anchor(&self) -> Option<TimeAnchor> {
        let state = self.lock_state();
        state.events.time_anchor
    }

    /// The reported start time of segment `seq` on this trunk's 90 kHz
    /// source clock (the same domain as [`TimeAnchor::pts_90k`]), if
    /// [`SegmentWriter::note_segment_start`] has reported one and it has
    /// not been evicted from the bounded `segment_starts` table. Returns
    /// `None` when the segment was never reported or has rolled off the
    /// front of the bounded table.
    pub fn segment_start_time(&self, seq: SegmentSeq) -> Option<MediaTime> {
        let state = self.lock_state();
        let log = &state.events;
        log.segment_starts
            .iter()
            .rev()
            .find(|(n, _)| *n == seq)
            .map(|(_, start)| *start)
    }

    /// Closed segment `seq` as it is in the bounded segment log — its bytes
    /// and its [`SegmentEntry::timeline_position`] — or `None` once it has
    /// rolled off the front of that log. A reused sequence number answers
    /// with the most recently published entry.
    pub fn segment(&self, seq: SegmentSeq) -> Option<SegmentEntry> {
        let state = self.lock_state();
        state
            .segments
            .log
            .entries
            .iter()
            .rev()
            .find(|e| e.sequence_number == seq)
            .cloned()
    }

    /// Every currently-resolved event whose media time falls within segment
    /// `segment_number`'s span: `[start_N, start_{N+1})` once
    /// [`SegmentWriter::note_segment_start`] has reported the *next*
    /// segment's start too, else `[start_N, ∞)` (the segment is still open
    /// — nothing yet says where it ends). Returns nothing for a
    /// `segment_number` this trunk has never reported a start for: there is
    /// no span to contain anything, and an unresolved
    /// [`EventAnchor::Segment`] entry targeting it is not returned either,
    /// for the same B1 reason [`Trunk::events_between`] documents.
    pub fn events_in_segment(&self, segment_number: SegmentSeq) -> Vec<EventEntry> {
        let state = self.lock_state();
        let log = &state.events;
        // `rposition`: a reused `segment_number` (wraparound, or a
        // restarted segmenter) can leave more than one entry in
        // `segment_starts` with the same number — the most recently
        // recorded one is the boundary that is actually still current; a
        // plain front-to-back search would resolve to whichever one
        // happened to be pushed first, silently returning a stale boundary
        // once the number repeats.
        let Some(chosen_idx) = log
            .segment_starts
            .iter()
            .rposition(|(n, _)| *n == segment_number)
        else {
            return Vec::new();
        };
        let Some(&(_, start)) = log.segment_starts.get(chosen_idx) else {
            return Vec::new();
        };
        // The end boundary is the first start recorded AFTER the CHOSEN
        // occurrence above — positionally, not by looking up
        // `segment_number + 1`. `segment_starts` is append-ordered
        // (chronological), so the very next entry is always this
        // occurrence's true close, regardless of what number it carries;
        // looking it up by number instead can find a stale, chronologically
        // EARLIER entry once numbers repeat (e.g. segment 2's start from a
        // previous round, before segment 1 was reused) and invert the
        // range into one nothing can ever fall inside.
        let end = log
            .segment_starts
            .get(chosen_idx + 1)
            .map(|&(_, s)| s.ticks_90khz());
        log.log
            .entries
            .iter()
            .filter(|e| match e.anchor {
                EventAnchor::Media(t) => {
                    t.ticks_90khz() >= start.ticks_90khz()
                        && end.map(|e2| t.ticks_90khz() < e2).unwrap_or(true)
                }
                _ => false,
            })
            .cloned()
            .collect()
    }

    /// Diagnostic: entries currently resident in the event log. Never
    /// exceeds [`TrunkConfig::event_capacity`].
    #[cfg(test)]
    pub(crate) fn event_len(&self) -> usize {
        self.lock_state().events.log.entries.len()
    }

    /// A live part's bytes by `(segment_number, part_index)` — the direct,
    /// `&self`-shaped query a [`ServedEgress`](crate::egress::ServedEgress)
    /// implementation needs to answer "does this part exist right now",
    /// exactly the shape [`Trunk::events_between`]/[`Trunk::events_in_segment`]
    /// already give the event log rather than forcing a caller to drain a
    /// cursor into a self-maintained cache. See
    /// [The live-part log](self#the-live-part-log-parts-before-their-segment-closes)
    /// for why a part answers `Some` here for as long as it has not been
    /// evicted by [`TrunkConfig::part_capacity`]'s ordinary bound —
    /// including after its parent segment has closed.
    pub fn part_bytes(&self, segment_number: SegmentSeq, part_index: PartIndex) -> Option<Bytes> {
        // The most recently published entry for the pair wins: a
        // `SegmentWriter` re-issue can reuse a `segment_number` (see
        // `NonMonotonicSequenceNumber`), so the newest is the current one.
        // Indexed by segment: touches only that segment's own parts.
        self.lock_state()
            .parts
            .part_bytes(segment_number, part_index)
    }

    /// Every currently-resident part of segment `segment_number`, in publish
    /// order — the part-log counterpart of [`Trunk::events_in_segment`],
    /// letting a caller derive "how many parts does the open segment have so
    /// far" (RFC 8216bis's `_HLS_part` blocking-reload condition) without a
    /// cursor.
    ///
    /// Every resident part carrying `segment_number` is returned, in publish
    /// order, regardless of what else shares the ring (served from a
    /// per-segment index, so only this segment's own parts are touched).
    ///
    /// This is deliberately **not** a from-the-back run isolation that stops
    /// at the first non-matching entry: the ring does not hold a segment's
    /// parts as one contiguous tail run. A live producer
    /// (`multimux::source::segment::ProgramSegmenter`) can publish part
    /// `(N+1, 0)` while segment `N` is still open, and a run isolation would
    /// then report *zero* parts for `N`, dropping its `#EXT-X-PART` tags from
    /// a served LL-HLS playlist.
    ///
    /// Trade-off: after a `SegmentWriter` re-issue reuses a `segment_number`
    /// (see [`SegmentWriter::next_sequence_number`]), a stale older run under
    /// the same number, if still resident, is returned alongside the current
    /// one. That needs a real number reuse (`publish_segment` otherwise
    /// rejects a non-monotonic `sequence_number`) and the stale run to have
    /// survived in the ring.
    pub fn parts_in_segment(&self, segment_number: SegmentSeq) -> Vec<PartEntry> {
        self.lock_state().parts.in_segment(segment_number)
    }

    /// The segment that is still open: the lowest segment number above
    /// [`Trunk::last_closed_segment`] (any, when none has closed) that has a
    /// resident part, or `None` when no part is waiting on its segment to
    /// close. Unlike probing `last_closed_segment() + 1`, this holds for a
    /// segmenter whose first segment is not numbered `1`.
    pub fn open_segment(&self) -> Option<SegmentSeq> {
        let state = self.lock_state();
        let closed = state.segments.log.entries.back().map(|e| e.sequence_number);
        state.parts.first_segment_after(closed)
    }

    /// Diagnostic: entries currently resident in the live-part log. Never
    /// exceeds [`TrunkConfig::part_capacity`].
    pub fn part_len(&self) -> usize {
        self.lock_state().parts.log.entries.len()
    }

    /// Diagnostic: currently-outstanding [`ProgressListener`] registrations
    /// (from [`Trunk::listen`], not yet dropped). Never exceeds
    /// [`TrunkConfig::waiter_capacity`] — see
    /// [The reader-wake primitive](self#the-reader-wake-primitive-listen-not-one-registration-per-remote-peer).
    pub fn waiter_count(&self) -> usize {
        self.waiter_count.load(Ordering::Acquire)
    }

    /// The sequence number of the most-recently-**closed** segment (the
    /// newest [`SegmentWriter::publish_segment`] call), or `None` if no
    /// segment has closed yet. Distinguishes "closed" (a whole, fetchable
    /// [`SegmentEntry`]) from merely "has live parts" — RFC 8216bis
    /// §6.2.5.2's bare-`_HLS_msn` blocking-reload condition needs exactly
    /// this distinction (mirrors
    /// `hls_runtime::server::MediaStore::last_closed_segment_seq`, which
    /// this method lets a `ServedEgress` stop duplicating).
    pub fn last_closed_segment(&self) -> Option<SegmentSeq> {
        self.lock_state()
            .segments
            .log
            .entries
            .back()
            .map(|e| e.sequence_number)
    }

    /// Where the newest closed segment ends on the trunk's timeline (its
    /// [`SegmentEntry::timeline_position`] plus its duration), or `None` if
    /// no segment has closed yet.
    pub fn last_closed_segment_end(&self) -> Option<stage::Instant> {
        self.lock_state()
            .segments
            .log
            .entries
            .back()
            .map(|e| e.timeline_position.saturating_add(e.duration))
    }

    /// This program's current complete track set — see
    /// [`TrunkWriter::set_tracks`] for how it is set/replaced. Empty until
    /// the first `set_tracks` call (a freshly-minted `Trunk` announces no
    /// tracks yet). Stored as `Arc<[TrackSpec]>`, so this is a cheap `Arc`
    /// clone (a refcount bump), never a `Vec` copy, however many tracks the
    /// program carries.
    pub fn tracks(&self) -> Arc<[TrackSpec]> {
        Arc::clone(&self.lock_state().tracks)
    }

    /// [`Trunk::track_generation`] and [`Trunk::tracks`] read under one lock
    /// acquisition, so the pair is always one `set_tracks` call's result.
    pub fn tracks_with_generation(&self) -> (u64, Arc<[TrackSpec]>) {
        let state = self.lock_state();
        (state.track_generation, Arc::clone(&state.tracks))
    }

    /// Bumped by exactly one on every [`TrunkWriter::set_tracks`] call
    /// (including one that happens to set an identical set to what was
    /// already there — this counts *calls*, not distinct sets). Lets a
    /// consumer detect "the track set may have changed" by comparing two
    /// `u64`s rather than diffing two `Vec<TrackSpec>`s — cheap regardless
    /// of how many tracks a program carries. `0` until the first
    /// `set_tracks` call.
    pub fn track_generation(&self) -> u64 {
        self.lock_state().track_generation
    }

    /// Register for the next part/segment-close notification — see
    /// [The reader-wake primitive](self#the-reader-wake-primitive-listen-not-one-registration-per-remote-peer).
    ///
    /// Returns `None` once [`TrunkConfig::waiter_capacity`] concurrent
    /// registrations are already outstanding — the caller must not busy-poll
    /// in that case; it parks on [`Trunk::waiter_slot_freed`] until a slot
    /// frees, or answers its request as unavailable now once
    /// [`crate::egress::AwaitPolicy`] itself has expired. **Register before re-checking the condition you are waiting
    /// on** — `event_listener`'s standard idiom, and the same ordering
    /// `hls_runtime::server::MediaStore::listen`'s own docs require —
    /// otherwise a `notify` racing your check can be missed.
    pub fn listen(self: &Arc<Self>) -> Option<ProgressListener> {
        loop {
            let current = self.waiter_count.load(Ordering::Acquire);
            if current >= self.waiter_cap {
                return None;
            }
            if self
                .waiter_count
                .compare_exchange(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
        Some(ProgressListener {
            _slot: WaiterSlot(Arc::clone(self)),
            listener: self.progress.listen(),
        })
    }

    /// A future that resolves once a [`Trunk::listen`] waiter slot is freed
    /// (some [`ProgressListener`] dropped), or `None` when a slot is free
    /// right now. A caller that got `None` from [`listen`](Self::listen) parks
    /// on this (raced against its own cancellation) instead of sleep-polling
    /// for a slot to free (W2b-1 SP1.4/B10b).
    ///
    /// Register-before-recheck, matching [`listen`](Self::listen)'s own
    /// ordering contract: the listener is registered on the dedicated
    /// `slot_freed` event FIRST, then the count is re-checked, so a slot freed
    /// between the two cannot be missed (a check-then-listen would leave the
    /// caller parked with no timeout until some unrelated part/segment wakes
    /// the shared `progress` event, or forever on an idle source).
    pub fn waiter_slot_freed(self: &Arc<Self>) -> Option<SlotFreedFuture> {
        let listener = self.slot_freed.listen();
        if self.waiter_count.load(Ordering::Acquire) < self.waiter_cap {
            return None;
        }
        Some(SlotFreedFuture {
            trunk: Arc::clone(self),
            listener: Some(listener),
            woken: false,
        })
    }

    /// A counter that changes whenever a part, segment, event, track set,
    /// segment start or time anchor is published (never for a sample). A
    /// renderer reads it **before** reading the state it renders and caches
    /// the output under the value it read: a publish that lands afterwards
    /// bumps it, so the stale entry is never served for the new state.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// A listener woken by the next sample, event, track-set change or
    /// writer hand-off published on this trunk. Not counted against
    /// [`TrunkConfig::waiter_capacity`]. **Register before re-checking the
    /// condition you wait on**, as with [`Trunk::listen`]; a consumer of a
    /// [`SampleCursor`] should prefer [`SampleCursor::next`].
    pub fn data_listener(self: &Arc<Self>) -> DataWake {
        self.data_waiters.fetch_add(1, Ordering::Relaxed);
        DataWake {
            trunk: Arc::clone(self),
            listener: self.data.listen(),
        }
    }
}

/// The wake-up [`Trunk::data_listener`] returns: resolves after the next
/// sample, event, track-set change or writer hand-off published on the trunk.
pub struct DataWake {
    trunk: Arc<Trunk>,
    listener: EventListener,
}

impl Future for DataWake {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        Pin::new(&mut self.get_mut().listener).poll(cx)
    }
}

impl Drop for DataWake {
    fn drop(&mut self) {
        self.trunk.data_waiters.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The wake-up [`Trunk::waiter_slot_freed`] returns: resolves once a
/// [`Trunk::listen`] slot frees.
///
/// A freed slot wakes exactly one parked caller. A caller woken here that then
/// answers without taking the slot would leave it free with the rest still
/// parked, so dropping a woken future while a slot is free wakes the next
/// parked caller: the hand-off continues until the slot is taken or nobody is
/// parked.
pub struct SlotFreedFuture {
    trunk: Arc<Trunk>,
    listener: Option<EventListener>,
    woken: bool,
}

impl SlotFreedFuture {
    /// Block the calling thread until a slot frees or `deadline` passes.
    ///
    /// # Blocking
    ///
    /// Parks the thread: never call it on an async worker. Await this future
    /// instead (it implements `Future`), or run this on a blocking thread.
    pub fn wait_deadline(mut self, deadline: Instant) -> Option<()> {
        let listener = self.listener.take()?;
        let woken = listener.wait_deadline(deadline);
        self.woken = woken.is_some();
        woken
    }
}

impl Future for SlotFreedFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let Some(listener) = this.listener.as_mut() else {
            return Poll::Ready(());
        };
        let polled = Pin::new(listener).poll(cx);
        if polled.is_ready() {
            this.woken = true;
        }
        polled
    }
}

impl Drop for SlotFreedFuture {
    fn drop(&mut self) {
        if self.woken && self.trunk.waiter_count.load(Ordering::Acquire) < self.trunk.waiter_cap {
            self.trunk.slot_freed.notify(1);
        }
    }
}

/// RAII release of one [`Trunk`] waiter slot — split out from
/// [`ProgressListener`] itself (rather than a `Drop` impl directly on
/// `ProgressListener`) specifically so [`ProgressListener::wait_deadline`]
/// can destructure `self` and move its `listener` field into
/// [`event_listener::Listener::wait_deadline`] by value: Rust forbids moving
/// a field out of a type that implements `Drop` itself, but does not forbid
/// it for a type that merely *contains* a field whose type implements
/// `Drop` — each field is then dropped independently, in this case when the
/// destructured local bindings go out of scope at the end of that method.
struct WaiterSlot(Arc<Trunk>);

impl Drop for WaiterSlot {
    /// Release this `Trunk`'s bounded waiter slot — see
    /// [The reader-wake primitive](self#the-reader-wake-primitive-listen-not-one-registration-per-remote-peer)
    /// for why this cap exists at all (an unbounded waiter set is a remote
    /// resource-exhaustion vector). Fires whether the owning
    /// [`ProgressListener`] was ever polled/waited on, woken, or simply
    /// dropped un-awaited — a caller that gives up on its own request must
    /// not leak a slot.
    fn drop(&mut self) {
        self.0.waiter_count.fetch_sub(1, Ordering::AcqRel);
        // Wake one caller parked on `Trunk::waiter_slot_freed` (a would-be
        // egress that got `None` from `listen`) that a slot is now free. Wakes
        // the DEDICATED `slot_freed` event, never the shared `progress` event
        // (which every `listen()` waiter is registered on — waking it here
        // would be a wake-storm, see the `slot_freed` field doc), and exactly
        // ONE waiter: this drop freed exactly one slot.
        self.0.slot_freed.notify(1);
    }
}

/// A registered wake-up from [`Trunk::listen`] — the
/// [`event_listener::EventListener`] a [`ServedEgress`](crate::egress::ServedEgress)
/// adapter waits on, so a blocked request need not busy-poll. See
/// [The reader-wake primitive](self#the-reader-wake-primitive-listen-not-one-registration-per-remote-peer).
///
/// Releases this `Trunk`'s bounded waiter slot when dropped (via the
/// `_slot` field's own `Drop`, see this module's internal `WaiterSlot`) — whether this listener
/// was woken, timed out, or is simply discarded — so a caller that gives up
/// does not leak a slot forever.
pub struct ProgressListener {
    _slot: WaiterSlot,
    listener: EventListener,
}

impl ProgressListener {
    /// Block the calling thread until woken or `deadline` passes, whichever
    /// comes first — `true` if woken, `false` on timeout. Composes with
    /// [`crate::egress::AwaitPolicy`]'s deadline: convert
    /// `AwaitPolicy::deadline` (a [`stage::Instant`]) to the `std::time::Instant`
    /// your caller already anchors its `stage::Instant`s to (see
    /// [`stage::Instant::from_instant`]'s inverse — the caller holds the base
    /// `Instant` it built its `stage::Instant`s from) and pass that here, so this
    /// call can never park past the caller's own bound.
    ///
    /// # Blocking
    ///
    /// Parks the thread: never call it on an async worker. Await this
    /// listener instead (it implements `Future`), or run this on a blocking
    /// thread.
    ///
    /// Deliberately no unbounded `wait()` is exposed here — only this
    /// deadline-bound form and the `Future` impl below (whose bound is
    /// whatever timeout the caller's own executor wraps it in, exactly the
    /// `hls_runtime::server` "caller-driven wait loop" shape) — matching
    /// this crate's [`crate::egress::AwaitPolicy`] philosophy that a wait on
    /// remote-triggerable input must never be able to park forever.
    pub fn wait_deadline(self, deadline: std::time::Instant) -> bool {
        // Destructuring here (not a method call on `self.listener` while
        // `self` stays intact) is exactly what requires `ProgressListener`
        // itself to carry no `Drop` impl — see `WaiterSlot`'s own doc.
        let ProgressListener { _slot, listener } = self;
        listener.wait_deadline(deadline).is_some()
    }
}

impl Future for ProgressListener {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // `EventListener` is `Unpin` (event_listener's own guarantee), and so
        // is `WaiterSlot` (an `Arc` newtype), so `ProgressListener` as a
        // whole is `Unpin` too — safe to reach the inner listener through a
        // plain `&mut` and poll it directly.
        let this = self.get_mut();
        Pin::new(&mut this.listener).poll(cx)
    }
}

/// The write handle for a [`Trunk`]'s **samples + events** ring group.
/// Obtained via [`Trunk::writer`]. See
/// [One writer per ring group](self#one-writer-per-ring-group-not-one-writer-per-trunk)
/// for why this group is exactly these two rings, and
/// [`SegmentWriter`] for the sibling handle covering segments + parts.
///
/// `publish` never blocks and never rejects: a full class ring evicts its
/// oldest entry (see the internal per-class log's push logic) rather than waiting for a reader or
/// erroring, so ingest never stalls because some [`SampleCursor`] is slow —
/// the same non-blocking-producer principle as [`crate::byte_tap::ByteTap::record`],
/// for the same reason (a broadcast head-end does not pause live ingest for
/// a lagging analysis tap or a stalled egress peer).
///
/// "Never blocks" describes the absence of any wait-for-a-reader code path,
/// not a claim that the underlying `Mutex` critical section is instant —
/// `publish` briefly contends the same lock [`SampleCursor::poll`] does, a
/// bounded amount of work independent of how far behind any reader is (this
/// is exactly what the original trunk benchmark measured as the O(N)-in-cursor-count
/// cost, not an unbounded wait).
pub struct TrunkWriter {
    trunk: Arc<Trunk>,
}

impl TrunkWriter {
    /// Publish one sample for `track_id` under `retention`.
    pub fn publish(&self, track_id: TrackId, retention: RetentionClass, sample: Sample) {
        let mut state = self.trunk.lock_state();
        match retention {
            RetentionClass::Timed => {
                state.timed.push((track_id, sample));
                let timed_base = state.timed.base;
                state.track_changes.prune(timed_base);
            }
            RetentionClass::Sparse => {
                state.sparse.push((track_id, sample));
            }
        }
        let waited = self.trunk.data_waiters.load(Ordering::Relaxed) > 0;
        drop(state);
        if waited {
            self.trunk.data.notify(usize::MAX);
        }
    }

    /// State that the source's timeline breaks here: what is published next
    /// does not go on from what was published last. Every cursor reports it as
    /// [`SampleCursorItem::Discontinuity`] between the two samples, exactly as
    /// it reports a writer hand-off; two breaks with nothing published between
    /// them are one.
    pub fn mark_discontinuity(&self) {
        self.trunk.note_break();
    }

    /// Publish one event. Never blocks and never rejects — a full event log
    /// evicts its oldest entry exactly like the sample/segment logs.
    /// `anchor` is resolved immediately against whatever segment starts /
    /// time anchor this trunk already knows; if it cannot be resolved yet,
    /// the entry is stored exactly as given, and resolves later, in place,
    /// once [`SegmentWriter::note_segment_start`]/[`SegmentWriter::set_time_anchor`]
    /// supplies what was missing. See
    /// [The event log](self#the-event-log-90-khz-absolute-and-the-b1-crux).
    pub fn publish_event(&self, event: TimedEvent, anchor: EventAnchor) {
        let mut state = self.trunk.lock_state();
        state.events.push(event, anchor);
        self.trunk.bump_generation();
        let waited = self.trunk.data_waiters.load(Ordering::Relaxed) > 0;
        drop(state);
        if waited {
            self.trunk.data.notify(usize::MAX);
        }
    }

    /// Replace this program's track set wholesale — the write side of
    /// [`Trunk::tracks`]/[`Trunk::track_generation`], and the method
    /// [`crate::ingress::IngestDriver`] calls to seed a freshly-minted
    /// `Trunk` from `SessionEvent::NewProgram`'s `tracks` and to apply a
    /// later `SessionEvent::TracksChanged`.
    ///
    /// `tracks` is taken as the **complete replacement set**, matching
    /// `SessionEvent::TracksChanged`'s own doc: a PMT (or any container's
    /// track-declaration mechanism) carries the whole elementary-stream
    /// list, so this call is idempotent (calling it twice with the same set
    /// leaves the trunk's tracks unchanged in content, only `track_generation`
    /// advances) and immune to delta-ordering bugs — there is no "add
    /// track"/"remove track" pair to apply out of order. A caller that wants
    /// to know *which* track changed diffs the previous [`Trunk::tracks`]
    /// snapshot against this one itself.
    ///
    /// Bumps [`Trunk::track_generation`] by exactly one and wakes any
    /// [`Trunk::listen`] registration, the same
    /// [`event_listener::Event::notify`] fan-out
    /// [`SegmentWriter::publish_segment`]/[`SegmentWriter::publish_part`]
    /// already use — see [`Trunk`]'s `progress` field doc for why a
    /// track-set change is folded into that same broad wake rather than a
    /// new channel.
    pub fn set_tracks(&self, tracks: Vec<TrackSpec>) {
        let mut state = self.trunk.lock_state();
        state.tracks = Arc::from(tracks);
        state.track_generation += 1;
        let change = TrackChange {
            timed_at: state.timed.published,
            generation: state.track_generation,
            tracks: Arc::clone(&state.tracks),
        };
        state.track_changes.push(change);
        let timed_base = state.timed.base;
        state.track_changes.prune(timed_base);
        self.trunk.bump_generation();
        drop(state);
        self.trunk.progress.notify(usize::MAX);
        self.trunk.data.notify(usize::MAX);
    }
}

impl Drop for TrunkWriter {
    /// Release this `TrunkWriter`'s slot so [`Trunk::writer`] can issue a
    /// replacement — see that method's doc for why a source reconnect needs
    /// exactly this (a dropped-and-never-reissued writer would otherwise
    /// orphan every already-subscribed [`SampleCursor`] permanently: nothing
    /// would ever publish into their rings again).
    fn drop(&mut self) {
        self.trunk.writer_taken.store(false, Ordering::Release);
        self.trunk.data.notify(usize::MAX);
    }
}

/// Hard upper bound on how long [`SegmentWriter::publish_segment`] blocks
/// for an [`ArchiveOverrun::StallIngest`] pin before giving up and evicting
/// anyway — falling back to exactly the loss [`ArchiveOverrun::Gap`] always
/// produces (the still-unconsumed pin's cursor reports it as `Gap` the next
/// time it is polled). Without this bound, a caller whose own thread is
/// also responsible for driving the very [`crate::retention::RetentionDriver`]
/// that would release this pin deadlocks itself: nothing else can ever run
/// `drive` to consume the pin, because this call never gives control back to
/// do so. A generous, rare-in-practice wall-clock bound turns that into a
/// bounded delay instead of a permanent hang. See
/// [`SegmentWriter::try_publish_segment`] for the non-blocking alternative
/// that avoids the wait (and this fallback) altogether.
///
/// Much smaller under `#[cfg(test)]`: a test that exercises this bound
/// (rather than the pin advancing first, which every other test does)
/// needs to actually reach it, and this crate's tests must stay fast — the
/// bound's existence is what is under test, not its production-sized value.
/// Comfortably larger than the 200ms "still blocked" confirmation window
/// `archive_overrun_stall_ingest_blocks_writer_until_driver_advances` (in
/// `retention.rs`) uses, so that test's writer unblocks via the pin
/// actually advancing (`RetentionDriver::drive`), not via this bound
/// expiring underneath it.
#[cfg(test)]
const STALL_INGEST_MAX_WAIT: Duration = Duration::from_secs(2);

/// [`SegmentWriter::publish_segment`]/[`SegmentWriter::try_publish_segment`]
/// reject a `sequence_number` that is not strictly greater than the last one
/// this `Trunk` accepted — segment numbers are monotonic across every
/// `SegmentWriter` a `Trunk` ever issues, including after a re-issue
/// following a drop (see [`Trunk::segment_writer`]): an HLS media sequence
/// number must never go backwards, and every query keyed on `sequence_number`
/// alone ([`Trunk::part_bytes`]/[`Trunk::parts_in_segment`]/
/// [`Trunk::events_in_segment`]/[`crate::retention::RetentionDriver::locate`])
/// would otherwise resolve ambiguously (or, before those were hardened with
/// `.rev()`/positional lookups, silently stale) the instant a restarted
/// segmenter numbered from `1` again. See [`SegmentWriter::next_sequence_number`]
/// for the number a re-issued writer must resume from instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
#[error(
    "segment sequence_number {attempted} is not greater than the last \
     published one ({last_published:?}) — sequence numbers are monotonic \
     across writer re-issues; see SegmentWriter::next_sequence_number"
)]
pub struct NonMonotonicSequenceNumber {
    /// The rejected `sequence_number`.
    pub attempted: SegmentSeq,
    /// The last `sequence_number` this `Trunk` accepted, if any.
    pub last_published: Option<SegmentSeq>,
}

/// The failure half of [`SegmentWriter::try_publish_segment`].
#[derive(Debug, Clone, Error)]
#[non_exhaustive]
pub enum TryPublishSegmentError {
    /// Publishing right now would need to block (an
    /// [`ArchiveOverrun::StallIngest`] pin has not caught up) — hands the
    /// entry straight back rather than blocking or losing it.
    #[error("would need to block for an ArchiveOverrun::StallIngest pin to catch up")]
    WouldStall(SegmentEntry),
    /// `sequence_number` was not monotonic — see
    /// [`NonMonotonicSequenceNumber`].
    #[error(transparent)]
    NonMonotonic(#[from] NonMonotonicSequenceNumber),
}

/// The single handle that publishes finished segments into a [`Trunk`]'s
/// segment log, obtained from [`Trunk::segment_writer`]. Only one writer is
/// granted at a time; handover happens on writer drop.
pub struct SegmentWriter {
    trunk: Arc<Trunk>,
}

impl SegmentWriter {
    /// Publish one finished segment, in playlist order.
    ///
    /// # Blocking
    ///
    /// With an [`ArchiveOverrun::StallIngest`] pin this call parks the thread
    /// (up to `STALL_INGEST_MAX_WAIT`), so never call it on an async worker:
    /// use [`Self::try_publish_segment`], which never blocks.
    ///
    /// Never blocks and never rejects for **every non-pinning**
    /// [`SegmentCursor`] and for every pinning cursor using
    /// [`ArchiveOverrun::Gap`] (the default) or [`ArchiveOverrun::Terminate`]
    /// — a full segment log evicts its oldest entry exactly like
    /// [`TrunkWriter::publish`]'s sample rings. The **one** exception, by
    /// design, is a pinning cursor using [`ArchiveOverrun::StallIngest`]
    /// that has not yet consumed the entry about to be evicted: this call
    /// blocks until that cursor consumes further, is dropped, or
    /// `STALL_INGEST_MAX_WAIT` elapses — see
    /// [The DVR contradiction](self#the-dvr-contradiction-losslessness-from-retention-not-back-pressure)
    /// and `STALL_INGEST_MAX_WAIT`'s own doc for why the bound exists. If
    /// the bound elapses with the pin still not caught up, this pin is
    /// **terminated** — exactly [`ArchiveOverrun::Terminate`]'s own
    /// signal ([`SegmentCursorItem::Terminated`] on its cursor's next
    /// `poll`), reused rather than reinvented, because silently falling
    /// back to [`ArchiveOverrun::Gap`] would hide that a pinned (DVR)
    /// consumer's *stronger* guarantee was just broken behind the same
    /// "ordinary, expected" loss report an unpinned cursor gets by design.
    /// The block is a [`parking_lot::Condvar::wait_until`], which releases
    /// the shared `Mutex` while parked, so [`TrunkWriter::publish`] and
    /// every cursor's `poll` on *other* data remain free to proceed even
    /// while this call is stalled. [`Self::try_publish_segment`] is the
    /// non-blocking alternative for a caller that cannot afford to wait at
    /// all.
    ///
    /// An [`ArchiveOverrun::Terminate`] pin is terminated only once the
    /// eviction is committed: while a `StallIngest` pin holds the call parked
    /// it can still read the entry.
    ///
    /// Does **not** touch the live-part log — see
    /// [The live-part log](self#the-live-part-log-parts-before-their-segment-closes)
    /// for why a segment closing deliberately leaves that segment's parts
    /// exactly as addressable as they were the instant before. Wakes any
    /// [`Trunk::listen`] registration once this call is about to return
    /// (bare-`_HLS_msn` blocking-reload's condition), even on the
    /// `StallIngest` path — a waiter is woken only after the entry has
    /// actually landed, never merely because a pin released.
    ///
    /// This is the crate's one deliberately blocking publish API: it reads the
    /// host clock for its bounded `StallIngest` wait because it has no caller
    /// clock argument (the non-blocking path is
    /// [`SegmentWriter::try_publish_segment`]; its caller supplies the clock).
    ///
    /// # Errors
    ///
    /// Rejects (before touching anything else) a `sequence_number` that is
    /// not strictly greater than the last one accepted — see
    /// [`NonMonotonicSequenceNumber`] and [`Self::next_sequence_number`].
    pub fn publish_segment(&self, entry: SegmentEntry) -> Result<(), NonMonotonicSequenceNumber> {
        let mut state = self.trunk.lock_state();
        if let Some(last) = state.segments.log.entries.back().map(|e| e.sequence_number)
            && entry.sequence_number <= last
        {
            return Err(NonMonotonicSequenceNumber {
                attempted: entry.sequence_number,
                last_published: Some(last),
            });
        }
        let deadline = Instant::now() + self.trunk.config.stall_ingest_max_wait;
        loop {
            if state.segments.log.entries.len() < state.segments.log.capacity {
                // Room to push without evicting anything: no pin can be at
                // risk this round.
                break;
            }
            let oldest = state.segments.log.base;
            // Dry run: would eviction be blocked? No pin is mutated yet, so a
            // `Terminate` pin is not terminated for an eviction that a
            // `StallIngest` pin is still holding off.
            let must_wait = state.segments.pins.values().any(|pin| {
                !pin.terminated
                    && pin.consumed <= oldest
                    && pin.policy == ArchiveOverrun::StallIngest
            });
            if !must_wait {
                // Eviction proceeds: `Terminate`'s side effect is applied for
                // real (`Gap` needs no action: the owning cursor's own `poll`
                // reports the loss after the fact, as it does for a
                // non-pinning cursor's ordinary `Lagged`).
                for pin in state.segments.pins.values_mut() {
                    if !pin.terminated
                        && pin.consumed <= oldest
                        && pin.policy == ArchiveOverrun::Terminate
                    {
                        pin.terminated = true;
                    }
                }
                break;
            }
            if Instant::now() >= deadline {
                // The bound elapsed: this `StallIngest` pin's guarantee
                // cannot be honoured any further. Terminate it — the exact
                // same signal `ArchiveOverrun::Terminate` already emits —
                // rather than silently falling through to an ordinary
                // eviction, which would report this as unremarkable `Gap`
                // loss and hide that a pinned consumer's stronger guarantee
                // was just broken. The eviction now proceeds, so the
                // `Terminate` pins at risk end with it. See
                // `STALL_INGEST_MAX_WAIT`'s doc.
                for pin in state.segments.pins.values_mut() {
                    if !pin.terminated
                        && pin.consumed <= oldest
                        && matches!(
                            pin.policy,
                            ArchiveOverrun::StallIngest | ArchiveOverrun::Terminate
                        )
                    {
                        pin.terminated = true;
                    }
                }
                break;
            }
            #[cfg(test)]
            self.trunk.stalled_publishers.fetch_add(1, Ordering::AcqRel);
            self.trunk
                .segment_pin_released
                .wait_until(&mut state, deadline);
            #[cfg(test)]
            self.trunk.stalled_publishers.fetch_sub(1, Ordering::AcqRel);
            // Loop back around: re-check capacity/oldest/pins after waking —
            // the pin that was blocking may have advanced, been dropped, or
            // (if a *different* pin also needed this entry) still be
            // pending.
        }
        state.segments.log.push(entry);
        self.trunk.bump_generation();
        drop(state);
        self.trunk.progress.notify(usize::MAX);
        Ok(())
    }

    /// The `sequence_number` a fresh or re-issued [`SegmentWriter`] must
    /// resume numbering from: the last one this `Trunk` accepted, plus one
    /// — or `1` (the first number, matching [`transmux::Segmenter`]'s own
    /// 1-based numbering) if this `Trunk` has never accepted a segment at
    /// all. A restarted segmenter that numbers from `1` again instead of
    /// calling this is exactly what [`NonMonotonicSequenceNumber`] exists to
    /// reject.
    pub fn next_sequence_number(&self) -> SegmentSeq {
        self.trunk
            .lock_state()
            .segments
            .log
            .entries
            .back()
            .map(|e| e.sequence_number.saturating_next())
            .unwrap_or(SegmentSeq::new(1))
    }

    /// Force every [`ArchiveOverrun::StallIngest`] pin currently blocking
    /// eviction of the oldest resident segment to give up — terminated
    /// exactly as [`Self::publish_segment`]'s own bounded wait would once
    /// `STALL_INGEST_MAX_WAIT` elapses (see that constant's doc: the same
    /// [`ArchiveOverrun::Terminate`] signal, reused, not a silent `Gap`
    /// downgrade), but callable proactively and **never blocks**.
    ///
    /// This is for a caller tracking its *own* elapsed wait on a queued
    /// backlog rather than a single blocking call — e.g. a non-blocking
    /// retry loop built on [`Self::try_publish_segment`] that has been
    /// retrying the same entry for its own bounded duration and wants to
    /// force the same give-up decision [`Self::publish_segment`] would have
    /// made by now, before retrying once more. A no-op (returns `0`) if
    /// nothing is currently blocking. Returns the number of pins
    /// terminated.
    pub fn expire_stalled_pins(&self) -> usize {
        let mut state = self.trunk.lock_state();
        if state.segments.log.entries.len() < state.segments.log.capacity {
            return 0;
        }
        let oldest = state.segments.log.base;
        let mut count = 0;
        for pin in state.segments.pins.values_mut() {
            if !pin.terminated
                && pin.consumed <= oldest
                && pin.policy == ArchiveOverrun::StallIngest
            {
                pin.terminated = true;
                count += 1;
            }
        }
        count
    }

    /// Non-blocking alternative to [`Self::publish_segment`] for the one
    /// case that call can stall on: an [`ArchiveOverrun::StallIngest`] pin
    /// that has not yet consumed the entry that would need evicting.
    /// Returns `Err`, handing `entry` straight back rather than blocking or
    /// losing it, if publishing right now would need to wait.
    ///
    /// This is the shape a caller whose own thread also drives the very
    /// [`crate::retention::RetentionDriver`] reading that pin needs: that
    /// caller *is* what would release the pin, so
    /// [`Self::publish_segment`]'s block cannot be serviced by anyone —
    /// see `STALL_INGEST_MAX_WAIT`'s doc. The expected caller shape is a
    /// retry loop that also drives the reader in between attempts:
    ///
    /// ```ignore
    /// let mut pending = Some(entry);
    /// while let Some(entry) = pending.take() {
    ///     match writer.try_publish_segment(entry) {
    ///         Ok(()) => break,
    ///         Err(entry) => {
    ///             retention_driver.drive(now);
    ///             pending = Some(entry);
    ///         }
    ///     }
    /// }
    /// ```
    ///
    /// Never blocks. Every other policy/path behaves identically to
    /// [`Self::publish_segment`] (including the [`ArchiveOverrun::Gap`]/
    /// [`ArchiveOverrun::Terminate`] handling and the wake on success), and
    /// an `Ok(())` result is indistinguishable from what
    /// [`Self::publish_segment`] would have done. Also rejects a
    /// non-monotonic `sequence_number` — see [`NonMonotonicSequenceNumber`].
    ///
    /// A [`ArchiveOverrun::Terminate`] pin is marked terminated only when an
    /// eviction actually happens: this call decides in two passes — first
    /// whether eviction can proceed at all (any [`ArchiveOverrun::StallIngest`]
    /// pin still blocking it), and only once that dry run says yes does it
    /// apply `Terminate`'s side effect and evict. A single-pass version that
    /// mutated `Terminate` pins while *also* discovering a blocking
    /// `StallIngest` pin would mark a pin terminated for an eviction that,
    /// because of that other pin, never actually happened this call.
    pub fn try_publish_segment(&self, entry: SegmentEntry) -> Result<(), TryPublishSegmentError> {
        let mut state = self.trunk.lock_state();
        if let Some(last) = state.segments.log.entries.back().map(|e| e.sequence_number)
            && entry.sequence_number <= last
        {
            return Err(TryPublishSegmentError::NonMonotonic(
                NonMonotonicSequenceNumber {
                    attempted: entry.sequence_number,
                    last_published: Some(last),
                },
            ));
        }
        if state.segments.log.entries.len() >= state.segments.log.capacity {
            let oldest = state.segments.log.base;
            // Dry run: would eviction be blocked? No pin is mutated yet.
            let must_wait = state.segments.pins.values().any(|pin| {
                !pin.terminated
                    && pin.consumed <= oldest
                    && pin.policy == ArchiveOverrun::StallIngest
            });
            if must_wait {
                return Err(TryPublishSegmentError::WouldStall(entry));
            }
            // Committed to evicting: now apply `Terminate`'s side effect for
            // real (`Gap` needs no action either way — see
            // `Self::publish_segment`'s identical comment).
            for pin in state.segments.pins.values_mut() {
                if !pin.terminated
                    && pin.consumed <= oldest
                    && pin.policy == ArchiveOverrun::Terminate
                {
                    pin.terminated = true;
                }
            }
        }
        state.segments.log.push(entry);
        self.trunk.bump_generation();
        drop(state);
        self.trunk.progress.notify(usize::MAX);
        Ok(())
    }

    /// Publish one live part of the segment currently being written — see
    /// [The live-part log](self#the-live-part-log-parts-before-their-segment-closes).
    ///
    /// Never blocks and never rejects: a full part log evicts its oldest
    /// entry exactly like every other ring in this module — the same
    /// non-blocking-producer principle as [`TrunkWriter::publish`]/
    /// [`SegmentWriter::publish_segment`]'s ordinary (non-`StallIngest`) path.
    /// Wakes any [`Trunk::listen`] registration once this part has actually
    /// landed (RFC 8216bis blocking-reload's part-availability condition).
    pub fn publish_part(&self, entry: PartEntry) {
        let mut state = self.trunk.lock_state();
        state.parts.push(entry);
        self.trunk.bump_generation();
        drop(state);
        self.trunk.progress.notify(usize::MAX);
    }

    /// Report that segment `segment_number` starts at `start` on this
    /// trunk's 90 kHz absolute clock — the boundary an
    /// [`EventAnchor::Segment`] (an `emsg` v0's `presentation_time_delta`)
    /// needs before it can resolve. Called by whoever owns segmentation —
    /// the entity the spec's B1 fix names explicitly: "it cannot be
    /// finalised until the segmenter owns a boundary." Lives here, not on
    /// [`TrunkWriter`], for exactly that reason: only the segmenter can
    /// honestly report it. This does **not** append to the event ring — it
    /// resolves an already-published [`EventAnchor::Segment`] entry in
    /// place, so grouping it with [`SegmentWriter::publish_segment`] does not
    /// create a second appender for [`TrunkWriter::publish_event`]'s ring;
    /// see [One writer per ring group](self#one-writer-per-ring-group-not-one-writer-per-trunk).
    pub fn note_segment_start(&self, segment_number: SegmentSeq, start: MediaTime) {
        let mut state = self.trunk.lock_state();
        state.events.note_segment_start(segment_number, start);
        self.trunk.bump_generation();
    }

    /// Give the event log a wall-clock↔media-clock mapping. Resolves every
    /// currently-pending [`EventAnchor::Utc`] entry immediately, and every
    /// future one at publish time, until a later call replaces it. Grouped
    /// with [`SegmentWriter::note_segment_start`] rather than split onto
    /// [`TrunkWriter`] — see
    /// [One writer per ring group](self#one-writer-per-ring-group-not-one-writer-per-trunk)
    /// for why, and the same in-place-resolution reasoning: this is not an
    /// append to the event ring either.
    pub fn set_time_anchor(&self, anchor: TimeAnchor) {
        let mut state = self.trunk.lock_state();
        state.events.set_time_anchor(anchor);
        self.trunk.bump_generation();
    }
}

impl Drop for SegmentWriter {
    /// Release this `SegmentWriter`'s slot so [`Trunk::segment_writer`] can
    /// issue a replacement — the segments+parts ring group's counterpart to
    /// `TrunkWriter`'s own `Drop`.
    fn drop(&mut self) {
        self.trunk
            .segment_writer_taken
            .store(false, Ordering::Release);
    }
}

/// One item [`SampleCursor::poll`] can hand back: data from either retention
/// class, or a loss report.
///
/// `#[non_exhaustive]`: this is the growth point for anything a cursor might
/// need to surface beyond "sample" or "loss" later, without a breaking
/// change to every match arm in the workspace.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum SampleCursorItem {
    /// A [`RetentionClass::Timed`] sample for `track_id`.
    Timed {
        /// The publishing track.
        track_id: TrackId,
        /// The sample itself. Cloned from the ring's stored copy —
        /// `Sample.data: Bytes` is shared, not copied; see
        /// [Zero-copy fan-out](self#zero-copy-fan-out-honestly).
        sample: Sample,
    },
    /// A [`RetentionClass::Sparse`] sample for `track_id`.
    Sparse {
        /// The publishing track.
        track_id: TrackId,
        /// The sample itself; see the `Timed` variant's doc for the
        /// zero-copy note.
        sample: Sample,
    },
    /// This cursor fell behind the `Timed` ring: `skipped` entries were
    /// evicted before it read them. Ordinary loss — resume from the next
    /// sample; see [`RetentionClass::Timed`].
    Lagged {
        /// Exact count of `Timed` entries evicted since this cursor's last
        /// successful read of that class.
        skipped: u64,
    },
    /// This cursor fell behind the `Sparse` ring: `skipped` entries were
    /// evicted before it read them. **Not** ordinary loss — the consumer's
    /// derived state (e.g. splice-point tracking) is now wrong, not merely
    /// gapped; see [`RetentionClass::Sparse`] for what a consumer is
    /// expected to do about it.
    Degraded {
        /// Exact count of `Sparse` entries evicted since this cursor's last
        /// successful read of that class.
        skipped: u64,
    },
    /// A [`TrunkWriter`] was dropped and a replacement issued (a source
    /// reconnect) — see [`Trunk::writer`] — or the writer said that the
    /// source's timeline breaks ([`TrunkWriter::mark_discontinuity`]).
    /// Reported exactly once, positioned between the last sample published
    /// before it and the first published after: a consumer should treat whatever continuity it was
    /// deriving across this point (timestamp cadence, expected sequencing)
    /// as reset, the same "resynchronise before trusting derived state"
    /// contract [`SampleCursorItem::Degraded`] documents, but without any
    /// data having been lost — nothing was evicted, the writer itself was
    /// simply replaced. Never reported for a handover this cursor could not
    /// have observed any continuity across in the first place — see
    /// [`Trunk::subscribe`]'s own doc on that.
    Discontinuity,
    /// This cursor fell more than `WRITER_HANDOVER_LOG_CAPACITY` writer
    /// hand-offs behind: the specific `WriterHandover` marker(s) this
    /// cursor missed are gone (that backlog is bounded, unlike the
    /// `Timed`/`Sparse` rings themselves), so the exact position(s) a
    /// [`SampleCursorItem::Discontinuity`] would have been reported at are
    /// no longer known. **Not** the same signal as `Discontinuity` — this
    /// is a *loss* report (deliberately distinct from `Lagged`/`Degraded`
    /// too, which are about the `Timed`/`Sparse` rings specifically, not
    /// this bookkeeping): `skipped` writer hand-offs happened and cannot be
    /// individually reported, but no actual sample data was lost because of
    /// it.
    HandoversLagged {
        /// Exact count of `WriterHandover` markers evicted since this
        /// cursor's last successful check of that log.
        skipped: u64,
    },
    /// [`TrunkWriter::set_tracks`] ran at this point in the `Timed` stream:
    /// every `Timed` sample returned before this item was published under
    /// the previous track set, every one after it under `tracks`. A consumer
    /// that muxes samples must switch configuration here, never on observing
    /// [`Trunk::track_generation`] advance (which is unordered against the
    /// ring). A [`Trunk::subscribe`] cursor sees only changes made after it
    /// subscribed; a [`Trunk::subscribe_from_backlog`] cursor also replays
    /// the changes still resident, so compare `generation` with the one it
    /// already holds and ignore a stale one. Markers are retained for as long
    /// as any retained sample they govern, so a cursor anywhere in the
    /// retained window receives, before its first sample, the marker
    /// governing it.
    TracksChanged {
        /// [`Trunk::track_generation`] as of this change.
        generation: u64,
        /// The complete replacement track set.
        tracks: Arc<[TrackSpec]>,
    },
    /// The marker log's hard cap evicted a [`SampleCursorItem::TracksChanged`]
    /// that still governed samples this cursor had not read. Those `skipped`
    /// samples (published before the oldest retained marker) are dropped
    /// rather than risk muxing them under the wrong track set; `tracks` is
    /// the track set current now, and the cursor then continues with the
    /// retained markers in order. A consumer treats this as a
    /// `TracksChanged` to `generation`/`tracks` plus a `Lagged { skipped }`.
    TracksLagged {
        /// Exact count of `Timed` samples dropped without a governing marker.
        skipped: u64,
        /// [`Trunk::track_generation`] now.
        generation: u64,
        /// The current complete track set.
        tracks: Arc<[TrackSpec]>,
    },
}

impl SampleCursorItem {
    /// The one damage report this item announces, when it announces a loss a
    /// consumer suffered: `None` for data and markers, `Some` for every lag
    /// variant.
    ///
    /// The item keeps its exact count (`skipped`); the report is the same loss
    /// in the workspace's one vocabulary, so a host that counts losses needs
    /// only one channel. Location carries the sample count as the ordinal of
    /// the first lost unit when the ring position is known.
    #[must_use]
    pub fn damage(&self) -> Option<broadcast_core::damage::Damage> {
        use broadcast_core::damage::{Damage, DamageKind, Severity};
        let (what, skipped) = match self {
            Self::Lagged { skipped } => ("trunk timed ring", *skipped),
            Self::Degraded { skipped } => ("trunk sparse ring", *skipped),
            Self::HandoversLagged { skipped } => ("trunk writer handovers", *skipped),
            Self::TracksLagged { skipped, .. } => ("trunk track markers", *skipped),
            Self::Timed { .. }
            | Self::Sparse { .. }
            | Self::Discontinuity
            | Self::TracksChanged { .. } => {
                return None;
            }
        };
        // The variants announce a loss of `skipped` units; the count is what
        // the ordinal records, since the report has no separate count field.
        Some(
            Damage::new(DamageKind::MediaUnitDropped, Severity::Degraded, what)
                .with_ordinal(skipped),
        )
    }
}

/// A subscribed reader of a [`Trunk`]'s sample ring. Obtained via
/// [`Trunk::subscribe`] — **read that method's docs before creating more
/// than a handful of these.**
pub struct SampleCursor {
    trunk: Arc<Trunk>,
    /// How many `Timed` entries this cursor has consumed (returned via
    /// `poll`, or accounted for via a reported `Lagged`) since it
    /// subscribed. Compared against the shared `ClassLog::base` to detect
    /// loss — the same technique as the original trunk benchmark's `Cursor::read_seq`
    /// vs. `TrunkInner::base_seq`.
    timed_consumed: u64,
    /// The `Sparse`-class equivalent of `timed_consumed`.
    sparse_consumed: u64,
    /// How many `WriterHandover` markers this cursor has already reported
    /// (via [`SampleCursorItem::Discontinuity`]) or otherwise accounted for.
    /// Same `base`/`published`-comparison technique as `timed_consumed`/
    /// `sparse_consumed`, against [`WriterHandoverLog`] instead of a
    /// `ClassLog`.
    handovers_consumed: u64,
    /// How many [`TrackChange`] markers this cursor has reported or skipped.
    track_changes_consumed: u64,
    /// This cursor's own `timed_consumed`/`sparse_consumed` at the moment it
    /// subscribed — fixed for the cursor's whole lifetime. A
    /// `WriterHandover` recorded at or before this position represents a
    /// writer replacement this cursor could not have observed any
    /// continuity across (it never read anything from before that point),
    /// so it is consumed silently rather than reported as
    /// [`SampleCursorItem::Discontinuity`] — see [`Trunk::subscribe`]'s doc.
    subscribe_timed_at: u64,
    /// The `Sparse`-class equivalent of `subscribe_timed_at`.
    subscribe_sparse_at: u64,
    /// The presentation time and timescale of the last `Timed`/`Sparse` sample
    /// this cursor handed out, so a loss it announces can name the span of
    /// media that never reached the consumer.
    last_timed: Option<(TrackId, i64, broadcast_core::timescale::Timescale)>,
    /// One report per loss announced since the last [`Self::take_damage`].
    damage: Vec<broadcast_core::damage::Damage>,
}

impl SampleCursor {
    /// Await the next item: registers for the trunk's data wake, polls, and
    /// parks until a publish if nothing is ready. An idle cursor takes no
    /// trunk lock while parked. Cancel-safe: dropping the future loses
    /// nothing, the next call polls the same position.
    /// Reports for the losses this cursor announced since the last call, each
    /// with the media-time span the loss covers when both ends are known
    /// (from the last sample handed out to the oldest one still resident, on
    /// the same track and timescale).
    ///
    /// The in-band item keeps its exact count; this is the same loss in the
    /// workspace's one report vocabulary, so a host that counts what its
    /// viewers missed reads one channel.
    pub fn take_damage(&mut self) -> Vec<broadcast_core::damage::Damage> {
        core::mem::take(&mut self.damage)
    }

    /// Remember the presentation time of the sample just handed out, so the
    /// next loss can name the span it opens.
    fn note_delivered(&mut self, track_id: TrackId, sample: &Sample, state: &TrunkState) {
        let Some(pts) = sample.timing.and_then(|timing| timing.pts()) else {
            return;
        };
        let Some(spec) = state.tracks.iter().find(|spec| spec.track_id == track_id) else {
            return;
        };
        let end = match sample.timing.and_then(|timing| timing.duration()) {
            Some(duration) => pts.saturating_add(i64::from(duration)),
            None => pts,
        };
        self.last_timed = Some((track_id, end, spec.timescale));
    }

    /// Queue the report for a loss item, with the span when the ring can name
    /// both ends.
    fn note_loss(&mut self, item: &SampleCursorItem, state: &TrunkState) {
        let Some(mut damage) = item.damage() else {
            return;
        };
        if let (Some((track, end, scale)), Some((next_track, next_sample))) =
            (self.last_timed, state.timed.entries.front())
            && *next_track == track
            && let Some(start) = next_sample.timing.and_then(|timing| timing.pts())
        {
            damage = damage.with_media_time(broadcast_core::damage::MediaTimeRange::new(
                scale,
                end,
                start.max(end),
            ));
        }
        self.damage.push(damage);
    }

    /// Awaits the next cursor item, waking when the trunk's data listener is
    /// notified. Returns in-band loss items as well as samples.
    pub async fn next(&mut self) -> SampleCursorItem {
        loop {
            let listener = self.trunk.data_listener();
            if let Some(item) = self.poll() {
                return item;
            }
            listener.await;
        }
    }

    /// Pull the next item, if any is ready.
    ///
    /// Loss is always reported before further data, in the same
    /// `Option<SampleCursorItem>` as real samples — following
    /// [`crate::byte_tap::TapItem`]'s precedent: a consumer cannot poll past
    /// a `Lagged`/`Degraded` report to reach the data that follows a gap,
    /// because there is no side channel it could forget to check instead.
    ///
    /// # Merge order across the two retention classes
    ///
    /// A pending `Timed` lag report is checked first, then a pending
    /// `Sparse` lag report, then a pending writer hand-off, then a ready
    /// `Sparse` sample, then a ready `Timed` sample. This gives **no
    /// cross-class chronological interleave guarantee** (see the
    /// [module docs](self) for why that is not something anything
    /// downstream needs) — only that, within each class, entries are
    /// returned in the exact order [`TrunkWriter::publish`] produced them,
    /// with no duplication and no unreported loss.
    ///
    /// # Neither class ever delivers the new writer's data ahead of the
    /// other's still-pending `Discontinuity`
    ///
    /// A pending `WriterHandover` gates **both** classes independently on
    /// its own per-class position: once this cursor's progress on a class
    /// reaches that handover's recorded position for it, that class's data
    /// from the *new* writer is held back — not served — until the
    /// `Discontinuity` itself can fire (i.e. until the *other* class has
    /// also caught up). Without this, a writer replacement that published
    /// only to one class (e.g. a `Sparse` cue with no new `Timed` sample
    /// yet) could let that class's new-writer item overtake the old
    /// writer's still-undelivered `Timed` backlog and the `Discontinuity`
    /// itself, handing a consumer post-handover data before it had even
    /// been told the handover happened.
    pub fn poll(&mut self) -> Option<SampleCursorItem> {
        // Owned handle so the guard does not borrow `self`: a loss report is
        // queued on `self` while the state is read.
        let trunk = Arc::clone(&self.trunk);
        let state = trunk.lock_state();

        if self.timed_consumed < state.timed.base {
            let skipped = state.timed.base - self.timed_consumed;
            self.timed_consumed = state.timed.base;
            let item = SampleCursorItem::Lagged { skipped };
            self.note_loss(&item, &state);
            return Some(item);
        }
        if self.sparse_consumed < state.sparse.base {
            let skipped = state.sparse.base - self.sparse_consumed;
            self.sparse_consumed = state.sparse.base;
            let item = SampleCursorItem::Degraded { skipped };
            self.note_loss(&item, &state);
            return Some(item);
        }
        if self.handovers_consumed < state.handovers.base {
            // Fell behind the (small, fixed) handover backlog itself: the
            // specific `WriterHandover` marker(s) are gone, so this cursor
            // can no longer report the discontinuity at its exact position
            // — but it must not silently catch up and say nothing, which
            // would hide a real writer hand-off as if it never happened.
            // Its own distinct loss variant, not `Lagged`/`Degraded` (those
            // are about the `Timed`/`Sparse` rings) — see
            // `WRITER_HANDOVER_LOG_CAPACITY`'s doc.
            let skipped = state.handovers.base - self.handovers_consumed;
            self.handovers_consumed = state.handovers.base;
            let item = SampleCursorItem::HandoversLagged { skipped };
            self.note_loss(&item, &state);
            return Some(item);
        }

        // The oldest still-unreported handover, if any — used both to
        // decide whether it can fire yet (below) and, further down, to
        // gate new-writer data on EITHER class from overtaking it (see
        // this method's own doc).
        let mut pending_handover = if self.handovers_consumed < state.handovers.published {
            let idx =
                ring_offset(self.handovers_consumed, state.handovers.base).unwrap_or(usize::MAX);
            state.handovers.entries.get(idx).copied()
        } else {
            None
        };
        // Hand-offs with no data between them coalesce into one marker; one at
        // or before this cursor's subscribe point is suppressed (see
        // `Trunk::subscribe`'s doc).
        let mut reported = false;
        while let Some(handover) = pending_handover {
            if !(self.timed_consumed >= handover.timed_at
                && self.sparse_consumed >= handover.sparse_at)
            {
                break;
            }
            self.handovers_consumed += 1;
            if handover.timed_at > self.subscribe_timed_at
                || handover.sparse_at > self.subscribe_sparse_at
            {
                reported = true;
            }
            pending_handover = if self.handovers_consumed < state.handovers.published {
                let idx = ring_offset(self.handovers_consumed, state.handovers.base)
                    .unwrap_or(usize::MAX);
                state.handovers.entries.get(idx).copied()
            } else {
                None
            };
        }
        if reported {
            return Some(SampleCursorItem::Discontinuity);
        }

        let timed_blocked = pending_handover.is_some_and(|h| self.timed_consumed >= h.timed_at);

        if !timed_blocked
            && self.track_changes_consumed < state.track_changes.base
            && let Some(first) = state.track_changes.entries.front()
        {
            self.track_changes_consumed = state.track_changes.base;
            if self.timed_consumed < first.timed_at {
                let skipped = first.timed_at.min(state.timed.published) - self.timed_consumed;
                self.timed_consumed += skipped;
                let item = SampleCursorItem::TracksLagged {
                    skipped,
                    generation: state.track_generation,
                    tracks: Arc::clone(&state.tracks),
                };
                self.note_loss(&item, &state);
                return Some(item);
            }
        }
        if !timed_blocked
            && let Some(idx) = ring_offset(self.track_changes_consumed, state.track_changes.base)
            && let Some(change) = state.track_changes.entries.get(idx)
            && change.timed_at <= self.timed_consumed
        {
            self.track_changes_consumed += 1;
            return Some(SampleCursorItem::TracksChanged {
                generation: change.generation,
                tracks: Arc::clone(&change.tracks),
            });
        }

        let sparse_blocked = pending_handover.is_some_and(|h| self.sparse_consumed >= h.sparse_at);
        if !sparse_blocked {
            let sparse_idx =
                ring_offset(self.sparse_consumed, state.sparse.base).unwrap_or(usize::MAX);
            if let Some((track_id, sample)) = state.sparse.entries.get(sparse_idx) {
                self.sparse_consumed += 1;
                self.note_delivered(*track_id, sample, &state);
                return Some(SampleCursorItem::Sparse {
                    track_id: *track_id,
                    sample: sample.clone(),
                });
            }
        }

        if !timed_blocked {
            let timed_idx =
                ring_offset(self.timed_consumed, state.timed.base).unwrap_or(usize::MAX);
            if let Some((track_id, sample)) = state.timed.entries.get(timed_idx) {
                self.timed_consumed += 1;
                self.note_delivered(*track_id, sample, &state);
                return Some(SampleCursorItem::Timed {
                    track_id: *track_id,
                    sample: sample.clone(),
                });
            }
        }

        None
    }
}

/// One item [`SegmentCursor::poll`] can hand back: a finished segment, or a
/// loss report.
///
/// `#[non_exhaustive]`: this is the growth point for anything a segment
/// cursor might need to surface beyond "segment" or "loss" later, without a
/// breaking change to every match arm in the workspace.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum SegmentCursorItem {
    /// One finished segment, in playlist order.
    Segment(SegmentEntry),
    /// A **non-pinning** cursor (from [`Trunk::subscribe_segments`]) fell
    /// behind the segment log's ordinary [`TrunkConfig::segment_capacity`]
    /// eviction: `skipped` segments were evicted before it read them.
    /// Ordinary loss, exactly [`SampleCursorItem::Lagged`]'s contract —
    /// resume from the next segment.
    Lagged {
        /// Exact count of segments evicted since this cursor's last
        /// successful read.
        skipped: u64,
    },
    /// A **pinning** cursor's (from [`Trunk::pin_segments`])
    /// [`ArchiveOverrun::Gap`] policy fired: the log evicted `skipped`
    /// segments this cursor had not yet consumed rather than let its pin
    /// grow retention without bound. Unlike `Lagged`, this is the defect a
    /// DVR consumer must record as a hole in the archive — see
    /// [The DVR contradiction](self#the-dvr-contradiction-losslessness-from-retention-not-back-pressure).
    Gap {
        /// Exact count of segments evicted out from under this cursor's
        /// pin.
        skipped: u64,
    },
    /// This **pinning** cursor's [`ArchiveOverrun::Terminate`] policy fired:
    /// the log dropped its pin instead of gapping the recording or
    /// stalling ingest. This is the last item this cursor will ever yield —
    /// every `poll` after this one returns `None`.
    Terminated,
}

impl SegmentCursorItem {
    /// The one damage report this item announces, when it announces one.
    /// `Segment` and `Terminated` are not losses of the data itself — a
    /// terminated pin is policy, and the host is told in-band — so they
    /// return `None`.
    #[must_use]
    pub fn damage(&self) -> Option<broadcast_core::damage::Damage> {
        use broadcast_core::damage::{Damage, DamageKind, Severity};
        let (kind, what, skipped) = match self {
            Self::Lagged { skipped } => {
                (DamageKind::MediaUnitDropped, "trunk segment log", *skipped)
            }
            Self::Gap { skipped } => (DamageKind::MediaUnitDropped, "trunk archive pin", *skipped),
            Self::Segment(_) | Self::Terminated => return None,
        };
        Some(Damage::new(kind, Severity::Degraded, what).with_ordinal(skipped))
    }
}

/// A subscribed reader of a [`Trunk`]'s segment log. Obtained via
/// [`Trunk::subscribe_segments`] (ordinary, lossy-on-overflow) or
/// [`Trunk::pin_segments`] (pinning, [`ArchiveOverrun`]-governed) — **read
/// those methods' docs, and [The DVR contradiction](self#the-dvr-contradiction-losslessness-from-retention-not-back-pressure),
/// before creating more than a handful of these.**
pub struct SegmentCursor {
    trunk: Arc<Trunk>,
    /// Read progress for a **non-pinning** cursor (`pin_id.is_none()`) —
    /// exactly [`SampleCursor`]'s local `*_consumed` fields. Unused (and left
    /// at `0`) for a pinning cursor, whose progress instead lives in the
    /// shared `PinState::consumed` the writer must be able to see; see
    /// [`SegmentLog`].
    consumed: u64,
    /// `Some(id)` for a pinning cursor — the key into
    /// `TrunkState::segments.pins` this cursor's progress and policy are
    /// recorded under. `None` for an ordinary [`Trunk::subscribe_segments`]
    /// cursor.
    pin_id: Option<u64>,
    /// Set once this cursor has reported [`SegmentCursorItem::Terminated`] —
    /// every `poll` after that returns `None` rather than re-reporting it or
    /// resuming as if nothing happened.
    done: bool,
}

impl SegmentCursor {
    /// Pull the next item, if any is ready.
    ///
    /// Loss is always reported before further data, in the same
    /// `Option<SegmentCursorItem>` as real segments — the same
    /// cannot-be-skipped-past precedent as [`SampleCursor::poll`]/
    /// [`crate::byte_tap::TapItem`].
    pub fn poll(&mut self) -> Option<SegmentCursorItem> {
        if self.done {
            return None;
        }

        let Some(pin_id) = self.pin_id else {
            // Non-pinning: local `consumed`, exactly `SampleCursor::poll`'s
            // shape, against the one segment log instead of two class rings.
            let state = self.trunk.lock_state();
            if self.consumed < state.segments.log.base {
                let skipped = state.segments.log.base - self.consumed;
                self.consumed = state.segments.log.base;
                return Some(SegmentCursorItem::Lagged { skipped });
            }
            let idx = ring_offset(self.consumed, state.segments.log.base).unwrap_or(usize::MAX);
            return if let Some(entry) = state.segments.log.entries.get(idx) {
                self.consumed += 1;
                Some(SegmentCursorItem::Segment(entry.clone()))
            } else {
                None
            };
        };

        // Pinning: progress lives in the shared `PinState`, because
        // `SegmentWriter::publish_segment` has to consult it before evicting,
        // not merely react to it afterward.
        let mut state = self.trunk.lock_state();
        let Some(pin) = state.segments.pins.get(&pin_id) else {
            // Already removed (defensive: `Drop`/prior `Terminated` report
            // should make this unreachable in practice) — treat as done.
            self.done = true;
            return None;
        };
        if pin.terminated {
            state.segments.pins.remove(&pin_id);
            self.pin_id = None;
            self.done = true;
            return Some(SegmentCursorItem::Terminated);
        }
        let consumed = pin.consumed;
        if consumed < state.segments.log.base {
            let skipped = state.segments.log.base - consumed;
            let base = state.segments.log.base;
            let Some(pin) = state.segments.pins.get_mut(&pin_id) else {
                debug_assert!(false, "pin_id was resolved from this same locked state");
                return None;
            };
            pin.consumed = base;
            drop(state);
            // A pin advancing can free a `StallIngest` writer waiting on
            // exactly this pin.
            self.trunk.segment_pin_released.notify_all();
            return Some(SegmentCursorItem::Gap { skipped });
        }
        let idx = ring_offset(consumed, state.segments.log.base).unwrap_or(usize::MAX);
        if let Some(entry) = state.segments.log.entries.get(idx) {
            let item = entry.clone();
            let Some(pin) = state.segments.pins.get_mut(&pin_id) else {
                debug_assert!(false, "pin_id was resolved from this same locked state");
                return None;
            };
            pin.consumed = pin.consumed.saturating_add(1);
            drop(state);
            self.trunk.segment_pin_released.notify_all();
            return Some(SegmentCursorItem::Segment(item));
        }
        None
    }
}

impl Drop for SegmentCursor {
    /// Release this cursor's pin, if it has one, so a dropped/abandoned
    /// pinning cursor cannot hold retention open (or a `StallIngest` writer
    /// blocked) forever — the same "a dead consumer must not grow memory
    /// without limit" guarantee as an actively-`Gap`-ping cursor, for the
    /// case where the consumer disappeared instead of choosing a policy.
    fn drop(&mut self) {
        if let Some(pin_id) = self.pin_id.take() {
            let mut state = self.trunk.lock_state();
            state.segments.pins.remove(&pin_id);
            drop(state);
            self.trunk.segment_pin_released.notify_all();
        }
    }
}

/// One item [`EventCursor::poll`] can hand back: one event-log entry (which
/// may itself still be `Segment`/`Utc`-anchored — a cursor sees an entry
/// the instant it is published, not only once it resolves; see
/// [`EventEntry::anchor`]), or a loss report.
///
/// `#[non_exhaustive]`: the growth point for anything a cursor might need
/// to surface beyond "entry" or "loss" later, without a breaking change to
/// every match arm in the workspace.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum EventCursorItem {
    /// One event-log entry, in publish order.
    Event(EventEntry),
    /// This cursor fell behind the event log's ordinary
    /// [`TrunkConfig::event_capacity`] eviction: `skipped` entries were
    /// evicted before it read them. Exactly [`SampleCursorItem::Lagged`]'s
    /// contract.
    Lagged {
        /// Exact count of entries evicted since this cursor's last
        /// successful read.
        skipped: u64,
    },
}

/// A subscribed reader of a [`Trunk`]'s event log. Obtained via
/// [`Trunk::subscribe_events`] — read that method's docs, and
/// [`Trunk::subscribe`]'s fan-out guidance, before creating more than a
/// handful of these.
pub struct EventCursor {
    trunk: Arc<Trunk>,
    consumed: u64,
}

impl EventCursor {
    /// Pull the next item, if any is ready. Loss is always reported before
    /// further data — the same cannot-be-skipped-past precedent as
    /// [`SampleCursor::poll`]/[`SegmentCursor::poll`].
    pub fn poll(&mut self) -> Option<EventCursorItem> {
        let state = self.trunk.lock_state();
        let log = &state.events;
        if self.consumed < log.log.base {
            let skipped = log.log.base - self.consumed;
            self.consumed = log.log.base;
            return Some(EventCursorItem::Lagged { skipped });
        }
        let idx = ring_offset(self.consumed, log.log.base).unwrap_or(usize::MAX);
        if let Some(entry) = log.log.entries.get(idx) {
            self.consumed += 1;
            return Some(EventCursorItem::Event(entry.clone()));
        }
        None
    }
}

/// Test helper (also used by `retention`'s tests): spin, yielding and never
/// sleeping, until `n` publishers are parked in `StallIngest`'s wait. Bounded
/// so a publisher that never parks fails the test instead of hanging it.
#[cfg(test)]
pub(crate) fn wait_until_stalled(trunk: &Trunk, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while trunk.stalled_publishers.load(Ordering::Acquire) < n {
        assert!(
            Instant::now() < deadline,
            "publisher never parked in StallIngest"
        );
        std::thread::yield_now();
    }
}

#[cfg(test)]
mod presets;
mod presets_impl;
#[cfg(test)]
mod tests;
