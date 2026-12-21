# Changelog

All notable changes to `dvb-ci-runtime` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- **The read-back identity check never reports a conforming module** (#5124).
  Two blocking false positives from the #5123 verification:
  - *A conforming module that restamps a PCR was reported on every PCR-bearing
    packet.* The identity included the whole adaptation field (a PCR is 6 bytes
    there), but ISO/IEC 13818-1 §2.4.3.5 permits a PCR to be rewritten and
    restamping is ordinary CAM behaviour. A conformance pass over §2.4.3.4/
    §2.4.3.5 now keeps only the fields a conforming module must preserve: the
    `continuity_counter`, `payload_unit_start_indicator`, `transport_priority`,
    `adaptation_field_control`, the `PID`, whether the packet carries a
    non-empty adaptation field, and the five adaptation-field signal flags
    (`discontinuity_indicator`, `random_access_indicator`,
    `elementary_stream_priority_indicator`, `splicing_point_flag`,
    `transport_private_data_flag`). The PCR and OPCR, `splice_countdown`, the
    `transport_private_data_*` bytes, the adaptation-field extension, the clock
    flags, the adaptation-field length and the stuffing bytes are dropped: a
    conforming module may alter them. **The residual** is stated in the
    `ReadBack::Identity` docs: a duplicate and a compensating drop more than 16
    packets apart stay invisible when the returned packet matches the write it
    replaces in every kept field (the same counter a multiple of 16 apart, the
    same flags, PID, adaptation-field presence and kept signal flags); a PCR
    restamp no longer differs.
  - *A sequence that aged out of the 16-packet identity window was reported on
    conforming hardware.* When `sequence_packet_count` returned `None` the
    packet count fell back to 1 while `consumed_packets` may have been
    non-zero, so a multi-packet emission read back late was consumed against
    the next sequence and mismatched. An identity no longer known is now
    treated as unknown (delivered, never reported `Identity`), and the count
    of the sequence in progress is remembered across the ring's ageing.
- **Read-back identity is recorded per written packet and widened beyond the
  continuity counter** (#5123). Two defects from the #5122 verification:
  - *A conforming multi-packet CAT emission was a false `ReadBack::Identity`.*
    Only the last 188-byte packet of a multi-packet CAT set was recorded
    against its write sequence, so a conforming module returning the whole
    emission mismatched on the first packet. Every packet of a write sequence
    is now recorded (indexed within the sequence) and matched in order, and a
    multi-packet emission drains one packet per read-back.
  - *The continuity counter alone left a 16-packet wrap hole.* The identity
    now also records `payload_unit_start_indicator`, `transport_priority`,
    `adaptation_field_control`, the `PID` and the adaptation-field bytes (a
    PCR is 42 bits); the payload and `transport_scrambling_control` are not
    compared (descrambling changes them). **The residual:** a duplicate and a
    compensating drop more than 16 packets apart stay invisible only when the
    returned packet matches the write it replaces in every recorded field (the
    same counter a multiple of 16 apart, the same flags, PID and adaptation
    field -- two plain payload-only packets differing only in payload).
- **A substituted read-back is detected by its continuity counter** (#5122).
  The #5117 count clamp bounds a net excess of read-backs only: a module that
  duplicates one packet and drops another returns one read-back per write, so
  counting cannot tell the substitution from a conforming return, and the
  quarantine could release early and let a late packet reach the slot PID's
  next owner. Per slot PID the mux now learns the `continuity_counter`
  (ISO/IEC 13818-1 §2.4.3.3) from what it **wrote** and compares it with each
  read-back: a repeated counter (a duplicate) or a skipped one (a drop) is
  `ReadBack::Identity`, delivered to no service and advancing nothing, so the
  quarantine stays held until its timeout. The returned counter is compared
  with the one *written* for the sequence, so the construction rules hold by
  construction: no-payload packets (`adaptation_field_control` `'10'`) do not
  increment the counter, a writer duplicate with the same counter is legal
  once, the null PID (`0x1FFF`) has no continuity, and a signalled
  `discontinuity_indicator` (or a real capture's unflagged counter jump) is
  written as-is. **The limit:** the counter is 4 bits and wraps every 16
  packets, so the check detects an anomaly within a 16-packet window and not
  a wider one.
- **Added `ReadBack::Identity { slot_pid, expected, got }`** (#5122): the
  read-back verdict for a returned continuity counter that is not the one
  written for the sequence it would deliver, reported by `read_back_into` and
  delivered to no service (`read_back`/`read_back_with` carry on, collecting
  nothing for it). One more variant in the `#[non_exhaustive]` `ReadBack`
  enum.
- **The drain accounting never advances past what a slot PID issued** (#5117).
  The CI specs do not guarantee a one-for-one in-order return of a slot PID's
  packets (base EN 50221 states no packet order; TS 103 205 §5.2 permits a
  watermarking or transcoding CICAM to insert, delete or change TS packets).
  A module returning **more** packets than it was given used to be counted as
  extra deliveries past packets still in flight, releasing a quarantine early
  and re-opening the cross-delivery bug of #5110 and #5115. A read-back the
  slot PID has no write outstanding for is now an anomaly,
  `ReadBack::Overcount { slot_pid }`: it is delivered to no service, advances
  nothing, and never releases a quarantine. A slot PID nothing was ever
  written to still returns `ReadBack::Undelivered`. The safe direction (a
  module returning fewer packets) is unchanged: the quarantine times out with
  `TimeoutCause::NotDrained`. **The limit:** a duplicate that arrives while
  the slot PID still has writes in flight is indistinguishable from the next
  write's delivery (the mux sees only the slot PID header and counts
  read-backs), so a module that duplicates one packet and drops another
  returns one read-back per write and is accepted as a conforming return.
  The clamp only bounds a net excess: a module whose duplicates and drops
  cancel out within one quarantine window is undetectable by counting alone,
  and can release a quarantine early and have a late packet delivered to the
  slot PID's next owner.
- **Added `ReadBack::Overcount { slot_pid }`** (#5117): the read-back verdict
  for a read-back beyond the slot PID's issued position, reported by
  `read_back_into` and delivered to no service (`read_back`/`read_back_with`
  carry on, collecting nothing for it). The `ReadBack` enum is
  `#[non_exhaustive]`, so a host that matches every variant needs a new arm.

### Changed

- **The drain model test no longer inherits the implementation's premises**
  (#5119). Test-quality changes only (no behaviour):
  - `ca_pmt` bytes are now rebuilt by an **independent** `ca_pmt` builder in
    the test (`fuzz/support/slot_mux_script.rs`: `encode_ca_pmt`,
    `project_ca_loop`, `encode_ca_descriptor`) from the model's own latest PMT
    bytes, slot programme number, slot PID map and module CAID record, rather
    than by calling the production `build_ca_pmt`/`rewrite_ca_loop` mapping.
    The `slot_mux::test_reference` seam it used is removed (a hidden
    `test-seams` pub module; its `public_test_seams` allow-list entry dropped).
  - The "adopt a reset stream" escape is gone: the model tracks the release
    direction (`reset_on_release`) and asserts the mux's stream `issued`
    against it (a seeded exhausted stream's release resets it; an unseen reset
    fails).
  - `assert_safety` no longer treats the synthesised CAT slot PID (`0x0001`)
    as bound; it asserts the CAT slot PID is neither bound nor quarantined
    while it carries the CAT stream's in-flight packets. The `read_back_into`
    CAT guard is documented as defence in depth (unreachable via the
    allocator's reserved-PID invariant), not a live check.
  - `Op::Seed` is widened to every state the mux allows: in-flight packets,
    a quarantined slot PID, an already-seeded one, and `issued > drained`.
    The model keeps the stamped quarantine watermark and resets an exhausted
    stream when a release resets it.
  - `Duplicate`'s overcount expectation, `Drop` (now records the dropped
    counter and returns the packet after it, so the mux sees a skipped
    counter), the `Overcount`/`Undelivered` split (derived from the model's
    `issued`, not `reset_on_release`) and `SlotPick::Bound` (from the model's
    `bound_slots`, not `mux.inverse_pid`) are all derived from the model's
    own tracked state.

## [0.28.0] - 2026-12-21

### Breaking

A host already on 0.27.0 must migrate the items below (#5115, #5116, #5118).
The release is correct against EN 50221: the CI TS interface is a loop-through,
so the module returns every packet it is fed (the whole multiplex, §6.2; the
packets it does not descramble unmodified, §5.2), the synthesised CAT
(`0x0001`) and a source's EMM PIDs included.

- **Every slot PID is tracked by write sequence, the synthesised CAT
  (`0x0001`) and a source's EMM PIDs included.** 0.27.0 treated those two as
  write-only (the CAM's own input, "never read back") and released their
  quarantine on the timeout only. That premise is false. A CAT or EMM stream
  is sequenced on write (`write_packet_into` and `write_source_cat` return
  `Ok(Some(seq))` for them, `write_packet` a `Some(seq)`), drains on read-back
  (one sequence per read-back, as an ES stream does) and leaves stale credit
  on a timeout; it is still never *delivered to a service*. **Deleted:**
  `TimeoutCause::WriteOnly` (a CAT or EMM slot PID that times out is now
  `TimeoutCause::NotDrained`, a real loss gap), `QuarantineRelease::routine_write_only`
  (`any_timed_out` and `total` no longer count it), the `Ok(None)` / `None`
  sequence returns for CAT and EMM writes, and `SlotMuxError::StrayLoss` for a
  CAT/EMM loss (an EMM or CAT sequence is a valid loss report). Migration: a
  host that dropped its loss bookkeeping for CAT/EMM writes (0.27.0 told it
  to) should report those losses by the returned `PacketSeq` again; one that
  matched on `TimeoutCause::WriteOnly`, `routine_write_only`, or `None` for a
  CAT/EMM sequence must remove those arms.
- **A read-back is classified, and a stale one is never delivered as the
  current owner's packet** (#5115). A late packet of a timed-out owner of a
  slot PID used to count as stale credit but was still delivered to whoever
  now bound that slot PID (its `ES`). `CiSlotMux::read_back_into(&self,
  packet, |delivery| ...) -> Result<ReadBack, SlotMuxError>` now says what a
  read-back became: `ReadBack::Delivered` (a write of the slot PID's current
  owner, delivered to its services unless the PID is the CAM's own input),
  `ReadBack::Stale { slot_pid, origin }` (a late packet of a timed-out
  previous owner: **delivered to no service**), or `ReadBack::Undelivered`
  (nothing outstanding). `read_back_with` and `read_back(&self, packet)` wrap
  it and drop stale packets. Stale credit is consumed **first** on a slot
  PID (the timed-out owner's packets were written before the next owner's and
  the loop-through returns them in write order) and a stale read-back drains
  nothing. `origin` is the `(source, PID)` the slot PID was bound to when the
  late packet was written, `None` once a different `(source, PID)` binds the
  slot PID. Migration: a host that calls `read_back`/`read_back_with` needs
  no change (stale packets are no longer delivered); a host that does not
  call `SlotMuxIo::feed_packet` and wants to act on a stale packet itself
  should switch to `read_back_into` and match on its `ReadBack`.
- **`SlotMuxError::DataWrite { written, requested, source }`** (#5115): a
  failed write to the CI data device in `SlotMuxIo::feed_packet` is now this
  variant (was `SlotMuxError::Io(e)`), with the bytes the device accepted
  before the failure (`written`) and the bytes the call was offered
  (`requested`), and the packets that did not reach the module reported lost
  by write sequence to the mux (so their quarantine drains on the loss report
  instead of timing out). Migration: match `DataWrite` (or read the progress
  from the `source` error); the `Io` arm no longer sees a data-device write
  error.
- **`CiDataDevice::write` errors carry their progress structurally on every
  error**, not only `PartialWrite` (#5115): a new `WriteProgress { written,
  requested, device, cause }` payload is wrapped in the returned `io::Error`
  (read with the new `write_progress(&io::Error) -> Option<(usize, usize)>`,
  on the crate root with `WriteProgress`); `partial_write_progress` still
  reads a `PartialWrite` and `write_progress` reads it too. The Linux device
  wraps every write error's payload in `WriteProgress`, a torn-packet timeout
  included (`TimedOut` with the whole packets already accepted as `written`).
  Migration: a host implementing `CiDataDevice` must include a `WriteProgress`
  payload on every `write` error (an error without one is read as nothing
  accepted); a host reading a device's write error should use
  `write_progress` instead of parsing the message.

### Fixed

- **A late EMM/CAT read-back no longer drains the next owner of its slot
  PID** (#5115): a write-only slot PID carried no stale credit, so a late EMM
  packet read back after the timeout counted as the next owner's read-back
  and drained its quarantine while its own packet was still in flight. CAT
  and EMM slot PIDs are tracked like ES now (stale credit included), and the
  emitted EMM/CAT packet is no longer handed to the next owner as its ES.
- **A timed-out slot PID's late packet is not delivered to the slot PID's
  next owner** (#5115): `read_back_into` reports it `ReadBack::Stale` and no
  service receives it; this is generic to any timed-out slot PID.
- **`release_expired` reports a timed-out CAT/EMM slot PID as a loss gap**
  (`TimeoutCause::NotDrained`), not a routine timeout: it is a tracked slot
  PID whose watermark did not drain. A read-back with nothing outstanding on
  a quarantined slot PID still releases a drained quarantine
  (`complete_read_back` now tests the watermark after any non-stale
  read-back).
- **The synthesised CAT slot PID (`0x0001`) is never quarantined, and its
  read-back has stated properties** (#5117). Quarantine guards an *ownership
  change* (a slot PID withheld while the old owner's packets drain because it
  may be handed to a different `(source, PID)`); `0x0001` is one synthesised
  stream per slot with a fixed identity the allocator never hands to a source,
  and a source CAT change is a `version_number` bump on the same stream, not a
  release and rebind. A late read-back of the PREVIOUS CAT version is routine
  (the slot CAT is re-synthesised on every cross-source EMM change), and the
  mux holds three properties that make that harmless: (a) a read-back on
  `0x0001` is never delivered to any holder as a service packet; (b) it never
  counts toward another slot PID's drain or stale credit (its sequences are
  its own `0x0001` stream, shared with no other slot PID); (c) `0x0000`,
  `0x0001` and `0x1FFF` are never handed out by the slot PID allocator, and a
  source's own `0x0001` packet is consumed by the source-CAT path and never
  mapped. `read_back_into` now states (a) explicitly rather than relying on
  `0x0001` being absent from the PID map.
- **`write_progress` and `partial_write_progress` now find the payload
  wherever a device wrapped it** (#5118): `LinuxCiDataDevice::write` wraps
  every write error (a torn-packet timeout, an I/O error, a zero write) in a
  `DeviceOpError`, keeping the `WriteProgress` as the wrapper's source, and
  both accessors searched only the top `io::Error::get_ref()` level, so they
  returned `None` for every Linux device error. They now walk the error's
  `source()` chain (descending into any nested `io::Error`), so a host can
  read `(written, requested)` from the error the device returned and report
  its losses exactly (#5115 part (b)).

### Added

- `ReadBack` (`Delivered`, `Stale { slot_pid, origin }`, `Undelivered`),
  with the #204 label treatment (`ReadBack::name()` returning
  `"delivered"` / `"stale"` / `"undelivered"`, `Display` via
  `impl_spec_display!`), `CiSlotMux::read_back_into`, `WriteProgress` and
  `write_progress` (re-exported at the crate root),
  `SlotMuxError::DataWrite`.
- The drain model test (#5115, #5118) now reads back **every** slot PID the
  mux has written to -- the synthesised CAT and EMM slot PIDs included --
  generates late read-backs after a timeout and after a rebind, and asserts
  the `ReadBack` verdict and the delivery of every read-back against its own
  model: a stale read-back reaches no service, an EMM/CAT write carries a
  sequence, and stale credit on an EMM slot PID is consumed like any other.
  The model derives the CAM-input PID set from the CAT the test supplies and
  the mux's slot PID map rather than shared literals, asserts a stale
  read-back leaves the current owner's quarantine untouched, and tracks a
  seeded (exhausted) stream through a rebind. Three corpus entries
  (`regress-5115-*`) seed the fuzz target with the EMM late read-back, the
  CAT read-back and the EMM timeout stale path.
- `dvb-ci-runtime/tests/data_write_progress.rs`: `feed_packet` reports a
  partial write's progress on `DataWrite` and the lost packets' sequences so
  their quarantine drains; tests go through the real `DeviceOpError::wrap`
  error path (a torn-write timeout, an EIO, a `WriteZero` and a wrapped
  `PartialWrite`) and assert `write_progress` returns `written`.
- `dvb-ci-runtime/tests/slot_mux_5110.rs` (#5117): a late read-back of the
  previous CAT version after a content change delivers nothing and leaves
  another slot PID's drain and stale credit unchanged; a CAT read-back never
  consumes another slot PID's stale credit; `0x0000`, `0x0001` and `0x1FFF`
  are never allocated by the slot PID allocator; a source's own `0x0001` is
  consumed by the source-CAT path and never mapped.

## [0.27.0] - 2026-12-20

### Breaking

A host already on 0.26.0 must migrate the items below. #5110.

- **`CiSlotMux::release_expired(now)` returns `QuarantineRelease` instead of `usize`**, and is `#[must_use]` (0.26.0's `let _ = mux.release_expired(now);` now warns under `-D warnings`). The report lists the **loss-reporting gaps by identity** (`loss_gaps: Vec<QuarantineTimeoutKey>`, each `QuarantineTimeoutKey { identity: QuarantineKey, cause: TimeoutCause::NotDrained }`: a tracked slot PID whose watermark did not drain) and **counts the routine by-design timeouts** (`routine_write_only`, `routine_program`: write-only CAT/EMM slot PIDs and programme numbers, `TimeoutCause::{WriteOnly, ProgramNumber}`), with `QuarantineRelease::{drained, loss_gaps: Vec<QuarantineTimeoutKey>, routine_write_only, routine_program, total(), any_timed_out(), loss_gaps()}` and `QuarantineKey::{Pid, Program}`. The pending state between polls is bounded: the gap list is one entry per slot PID (repeats coalesce) and the routine timeouts are counts, so a programme number released every removal no longer grows the pending report (round-2 review F-4). Migration: `let r = mux.release_expired(now);` and read `r.drained` / `r.total()`; warn on `r.loss_gaps()` (now a `Vec`, not an iterator over `timed_out`); `r.timed_out` no longer exists. The first poll after upgrading reports releases made before any poll.
- **`PacketSeq::counter()` returns `u64`** (was `u32`) and `PacketSeq` packs the slot PID in the top 16 bits with a **48-bit** counter in the low bits (was 32-bit, `pid << 32 | counter`, with the middle 16 bits zero). The sequence space is `2^48 - 1` packets per slot PID (~1340 years at 10 Mbit/s), so `SlotMuxError::SequenceExhausted` is effectively unreachable; a host that built or compared raw `PacketSeq` values (`from_raw`, `value()`, `slot_pid()`) must rebuild them from the new accessors. Migration: use `seq.slot_pid()` and `seq.counter()`; `from_raw` still accepts a packed value, but values persisted across versions are not compatible. Recovery from `SequenceExhausted` (release the slot PID and re-bind it: its quarantine release resets the exhausted stream) is documented and tested.
- **The synthesised CAT (`0x0001`) and EMM slot PIDs are write-only and carry no write sequence**: `write_packet_into` returns `Ok(None)` for them (nothing to report lost), `write_packet` returns `WriteOutcome::Written { slot_pid }` with `seq = None`, and `write_source_cat` returns `(WriteOutcome::Written { slot_pid: 0x0001 }, None)`. They are never read back (they are the CAM's own input), so a stream on them could never drain: their quarantine is **timeout-only by design** (`QuarantineEntry::timeout_only`) and released on the `QuarantineTimeout`, never by read-back or loss (`TimeoutCause::WriteOnly`). Migration: a host that reported a loss for a CAT or EMM write now has no sequence to report and should drop that bookkeeping; `packet_lost` for one is `StrayLoss`. EMM in-flight packets are released on the clock, not by drain.
- **`ChangeOutcome` gained an explicit `target: TargetChange` field** on both `Reprogrammed` and `OldStaysHeld` (`TargetChange::{Added, Updated, Unchanged}`): what `prepare_reprogram` does to the new programme number, instead of the caller inferring it from whether a `ca_pmt` is empty. Migration: add `target: _` to existing matches, or match it (`Unchanged` means no `ca_pmt` for the target was produced).
- **`SlotMuxError::StrayLoss` is narrowed**: a loss reported for a sequence this mux issued that was already delivered is accepted as a no-op (`Ok(())`, a reader/writer race), and a loss for a counter that is already a pending loss is still `StrayLoss`; `StrayLoss` now means a sequence never issued or already a pending loss (was: never issued or already lost). A host that relied on the error for a late report no longer gets one. `packets_lost` validates a range against the stored loss runs (O(log runs + overlapped runs), no per-counter loop), so a range of any length, up to the full 48-bit space, returns in bounded time.
- **A quarantine timeout sets `stale` read-back credit on the slot PID** instead of discarding its accounting: the timed-out owner's outstanding packets become `stale` and the next `stale` read-backs on that slot PID consume it without advancing the new owner's drain position. Migration: none for a correct host (the timeout still releases the entry and its slot PID as before); a host that relied on a stale read-back draining the *next* owner's quarantine (which released it early, #5110 finding F1) will now see the quarantine hold until the new owner's own packet returns or its timeout.

### Fixed

- **Read-back drains one sequence at a time** (#5110): `CiSlotMux::read_back_with` advances the slot PID's drain position by exactly one write sequence (stepping over counters already reported lost) instead of marking every issued sequence delivered. One read-back no longer releases a removal's quarantine (and returns the slot PID to the pool) while other packets of that selection are still in flight, which could deliver them to the next owner of the slot PID. The drain position is a per-slot-PID `StreamState`; the lost counters are disjoint `LostRun` ranges merged in place (`SeqStreams` rewrite).
- **A late read-back from a timed-out owner no longer drains the next owner** (#5110 finding F1): the timeout records `stale` = the number of read-backs that may still arrive from the old owner = `issued - delivered - lost_count` (the counters still outstanding; counters reported lost above the drain position are excluded, round-2 review F-1), and each read-back on that slot PID consumes one `stale` unit before advancing `delivered`; the stale packets of the timed-out owner cannot steal drain credit from the new owner. Also a read-back of a slot PID no longer scans the whole quarantine set: `complete_read_back` touches only that slot PID's stream and quarantine entry under one lock.
- **A same-version PMT update is applied** (#5110): `AddOutcome::AlreadyHeld` vs `AddOutcome::Updated` and `commit`'s side effects now use the PMT's content after the module's CAID filter (`PmtContent`: programme number, PCR PID, elementary-stream types/PIDs and the surviving `CA_descriptor`s), not the section header's version tuple. One comparison, `ChangeKind::of`, is made in `prepare_*` and carried in the token; `commit` applies it and never re-compares, so prepare and commit cannot disagree. On `Unchanged` the stored record (`pmt_raw`, `content`) is still refreshed to the latest PMT. A host that re-encodes every assembled PMT at the same version gets its `update` applied on commit: the new ES PIDs are bound and the dropped ones released. The stale `SelectedService::pmt_version` field and `pmt_version()` helper are deleted.
- **A reprogramme onto an already-selected key keeps that key's holders** (#5110): `prepare_reprogram` onto a programme number the same source already has selected no longer overwrites that record and drops its other holders. The new key keeps its record and the moved holder joins it (an `update` `ca_pmt` when the PMT content differs, none when it is the same; a holder already on the new key is `SlotMuxError::DuplicateHolder`); the old key still follows `Reprogrammed`/`OldStaysHeld`. `commit_add` and `commit_reprogram` share one `join_selected`.
- **The lost-sequence set is bounded** (#5110 item 4) as disjoint ranges merged in place (no allocation per loss report), folded into the drain position as it advances: a long stall with a contiguous queue-overflow run costs one `LostRun` however many packets it spans, and no write-only stream is tracked at all.
- **`release_expired` reports timeouts even after the packet and control paths swept them** (#5110 finding F2): every sweep appends releases to a pending report on the shared drain state, and only `release_expired` drains it, so a host that feeds the clock through `observe_clock` still sees the timeout report. The packet path no longer allocates a `Vec` of released keys it discards.
- **`SequenceExhausted` recovery**: an exhausted stream is reset when its slot PID is released from quarantine (`reset_if_exhausted`), on the timeout release as well as the drained one (round-2 review F-3), so release + re-bind recovers the slot PID.
- **An `AlreadyHeld` add keeps the latest PMT bytes** (#5110 round-2 review F-2): the `Unchanged` branch of `prepare_add_to_selected` now hands the incoming `pmt_raw` to `commit`, so `reselect_ca_pmts` and the later `not_selected` carry the latest re-encoded section, not stale bytes.
- **A reprogramme onto an already-selected key binds the PIDs the old key releases** (#5110 round-2 review): when a joining update's PIDs were bound only by the old key (released at commit), they are planned like a new selection, instead of being left unbound after the update. A reclaim of a quarantined slot PID by an update (`join_selected`) also takes the quarantine entry out, as a new selection already did (previously the slot PID was bound and quarantined at once; found by the model test).
- **The write path does not sweep the quarantine** (#5110 round-2 review F-5): `issue_seq` (and the write-only path) no longer walk the quarantine maps per packet; a drained quarantine is released by the read-back path (`complete_read_back`) and timeouts by the caller's `observe_clock` / `release_expired` (or a control call). Write 6-14 ns, flat in the quarantine size (was O(Q): ~6 µs at 4000 quarantined). The read-back path is flat too (~12-28 ns, one lock, two `BTreeMap` lookups, no allocation).
- **Lost runs are a `VecDeque`** (#5110 round-2 review F-6): the head run is dropped with `pop_front` in O(1) instead of a `Vec` memmove; a middle insert is O(runs).

### Changed

- **`set_cat` on a source with no selection stores the CAT without binding its EMM PIDs** (#5110): no slot PID is bound and the synthesised slot CAT carries no entry for that source until its first committed selection (`commit_add` / `commit_reprogram`, via `bind_source_emms_if_pending`) binds them; a binding failure is `SlotMuxError::PidSpaceExhausted` from `commit` and the CAT stays stored and unbound for the next selection change to retry. An unselected tuned source no longer adds its EMM PIDs to the slot. A source that has been selected, or whose CAT is registered while it has a selection, still binds its EMM PIDs at once, and a source's CAT still survives its last service leaving.
- A source CAT packet from an unselected source is `WriteOutcome::Filtered` (nothing to emit yet).
- A same `(source, x)` re-taking its own quarantined slot PID (reclaim) is unchanged; a quarantine entry released by drain does not reset the stream (its counters are all delivered/lost).

### Added

- **The drain model now asserts what the mux emits and the run structure of its losses** (#5110 round 3): three gaps a last round fixed without a regression guard are now covered by the model test alone.
  - *The latest PMT bytes* (F-2): the model holds the raw bytes of the latest PMT the host supplied for each selected key and compares the `ca_pmt` bytes the mux emits -- `reselect_ca_pmts` and the `not_selected` of a last-holder removal -- with a reference `ca_pmt` built from those bytes and the mux's slot PID map, after every step. `CiSlotMux::not_selected_ca_pmt_for(key)` and `CiSlotMux::reselect_ca_pmt_for(key)` expose the bytes without preparing a transition. An `AlreadyHeld` or `Updated` that stored an older PMT fails.
  - *Exhaustion recovery* (F-3): a `Seed` op moves a slot PID's 48-bit counter to its maximum through a hidden `test-seams` seam (`CiSlotMux::seed_stream_counter`, `seed_stream_delivered`, `stream_issued`; a self dev-dependency enables the feature for the test). The next write on the stream is `SequenceExhausted`; the model expects it exactly while the stream is bound at the maximum. A removal quarantines the slot PID, the timeout releases it and the mux resets the stream to a fresh one; the model asserts the mux's issue counter follows (`stream_issued`), and that a timeout release that did not reset the stream fails.
  - *Loss runs*: the model keeps its lost counters as disjoint, non-adjacent runs and folds the head run into its drain position as `settle` does, checking the run boundaries after each read-back and that a repeat loss report of a folded counter is accepted (a stored run is `StrayLoss`, a folded one is a late no-op).
  - The alphabet gained `Op::Seed { src, pid, drained }`, the guided generator drives stream exhaustion and its timeout recovery, and six corpus entries (`regress-5110-{stream-exhaustion-timeout-recovery,seed-drained-release,alreadyheld-latest-pmt-bytes,lost-run-settle,stale-credit-rebind,content-update}`) seed the fuzz target with inputs that reach them.
- `TimeoutCause::{NotDrained, WriteOnly, ProgramNumber}` (with `is_loss_gap()`), `QuarantineTimeoutKey { identity, cause }`, `QuarantineKey::{Pid, Program}` and the `release_expired(now) -> QuarantineRelease` report (#5110 item 6), replacing the earlier `release_expired_report` draft.
- `TargetChange::{Added, Updated, Unchanged}` for `ChangeOutcome` (#5110 item 3).
- `dvb-ci-runtime/tests/slot_mux_5110_model.rs` and `fuzz/support/slot_mux_script.rs` + the `ci_slot_mux` fuzz target: an **exact** reference model of the mux's packet accounting (per slot PID the sets of in-flight, lost, delivered, stale counters and the quarantine deadline) over a biased alphabet (multiple holders per key, PMT variants that change content with and without a version bump, reprogramme onto selected keys, losses at the front / middle / back of the in-flight window, late losses, write-only CAT/EMM writes, timeout and stale read-back sequences), asserting after every step the safety invariant (a slot PID neither bound nor quarantined has no packet in flight) and exact drain accounting (a quarantine drains exactly when its in-flight set empties; timeout releases exactly when the deadline elapses). The test catches, on its own, each planted mutation (`deliver_one -> delivered = issued`, lost-skip removal, `is_drained_to` weakened, stale branch dropped / under- or over-counted / doubled / forgotten, `finish` not clearing `lost`, the loss clamp invariant, `ChangeKind` forced either way, `is_write_only` forced false).

## [0.26.0] - 2026-12-20

### Breaking

`CiSlotMux` now owns the state a host used to duplicate: selection reference counts, the send-then-mutate ordering, quarantine drain and source lifetime (#5106, review fixes #5108). A host upgrading from 0.25.x must migrate: the old `SlotMuxIo`/`CiSlotMux` service entry points, `CiSlotMux::new`, and `release_drained` are gone.

- **The old direct entry points are deleted.** `CiSlotMux::add_service`, `update_service` and `remove_service` no longer exist: use `prepare_add`, `prepare_update`, `prepare_remove` (and `prepare_reprogram` for a programme-number change) with a `HolderId`, send the returned `ca_pmt`, then `commit(token)`. `SlotMuxIo::add_service`, `update_service` and `remove_service` are the same names but now take a `HolderId` first and return the token-free `PreparedOutcome` (`Added`, `AlreadyHeld`, `Updated`, `StillHeld`, `Released`, `OldStaysHeld`, `Reprogrammed`) instead of returning the old outcome with a token.
- **`CiSlotMux::new()` and `Default` are deleted.** `CiSlotMux::new_with(QuarantineTimeout)` is the only constructor and `SlotMuxIo::new` takes the `QuarantineTimeout` too. There is no library-chosen timeout: pass `QuarantineTimeout::new(duration)` or `QuarantineTimeout::never()` to say explicitly there is no timeout fallback.
- **`release_drained` is deleted** from `CiSlotMux` and `SlotPidMap`, and there is no drain call for a host. A host that carried its own drain counters must delete them: the mux tracks drain by write sequence itself.
- **`write_packet_into` returns `Result<Option<PacketSeq>, SlotMuxError>`**, `write_packet` returns `(Vec<u8>, WriteOutcome, Option<PacketSeq>)` and `write_source_cat` returns `(WriteOutcome, Option<PacketSeq>)`. The host reports only losses (`packet_lost(seq)`, `packets_lost(range)`); delivery is inferred from `read_back_with`.
- **`PreparedCaPmt` is no longer `Clone` (nor `Copy`)**: a dropped token cannot be resurrected.
- **`remove_source` marks a source closing** and the mux drops it (and its CAT/EMM PIDs) when its last selection leaves; `force_remove_source` clears a closing source's selections with no `ca_pmt`s applied and returns them for a module pull. A source's CAT survives its last service leaving, and a source CAT packet of a closing source is filtered.
- **New `SlotMuxError` variants**: `NotAClosingSource`, `DuplicateHolder`, `BadProgramNumber`, `SameProgramNumber`, `StaleToken`, `InvalidCaPmt`, `StrayPacket`, `StrayLoss`, `SequenceExhausted`. `SlotMuxError` documents which arms are retryable after a PMT/CAT change and which are capacity or configuration errors.

### Changed

- `CiSlotMux` reference-counts selections by an opaque `HolderId` (#5106): the first holder of a `(source, programme)` key gets `AddOutcome::Selected { ca_pmt, prepared }`, a later holder of the same key `AddOutcome::AlreadyHeld` (same PMT, no `ca_pmt`) or `AddOutcome::Updated` (changed PMT, an `update` `ca_pmt`). Only the last holder's removal returns `RemoveOutcome::Released { ca_pmt, prepared }` and releases the slot PIDs and programme number; an earlier one is `RemoveOutcome::StillHeld`.
- `CiSlotMux` select/deselect is two-phase (#5106): `prepare_add`, `prepare_update`, `prepare_remove` and `prepare_reprogram` return the `ca_pmt` plus a `PreparedCaPmt` token and mutate nothing; `commit(token)` applies after the host has sent; dropping the token aborts (a superseded token's commit is `SlotMuxError::StaleToken`). A programme-number change is one atomic prepared transition (`ChangeOutcome::Reprogrammed` with old `not_selected` + new `add`, or `ChangeOutcome::OldStaysHeld` when the old key is still shared, preparable while shared with no `not_selected`). `SlotMuxIo::{add_service, update_service, remove_service}` run the same sequence over a `Driver`, so a failed send changes nothing.
- Quarantine drain is tracked by write sequence inside the mux (#5106): every removal path (`update_service` and `set_cat` included) stamps a `Watermark`, and quarantine releases once the watermark is delivered or lost, or at the caller's `QuarantineTimeout` (`new_with`, `set_quarantine_timeout`, `quarantine_timeout`, `observe_clock`, `release_expired`). A loss reported after a removal cannot release that removal's quarantine early. `write_packet_into` allocates nothing and still returns the sequence.
- `source_wants(source, pid)` is a cheap per-source wanted-PID query for the packet hot path (kept in step with `required_pids`).
- `force_remove_source` builds every `not_selected` `ca_pmt` before mutating anything; `packets_lost` validates the whole range before allocating for it; a slot PID's 32-bit write-sequence counter refuses further writes with `SlotMuxError::SequenceExhausted` instead of wrapping.

### Added

- New public types `HolderId`, `PacketSeq` (with `slot_pid()`, `counter()`, `from_raw(u64)`), `Watermark` (`EMPTY`, `is_drained()`, `value()`), `QuarantineTimeout` (`new`, `never`, `duration`), `PreparedCaPmt`, `PreparedOutcome`, `AddOutcome`, `RemoveOutcome`, `ChangeOutcome` and `CommitOutcome` (#5106, #5108).
- New queries and controls: `CiSlotMux::{source_wants, pid_watermark, is_program_quarantined, holders, quarantine_timeout, observe_clock, release_expired}` (#5106).

## [0.25.1] - 2026-12-20
### Added

- CI-slot multiplexer (`slot_mux`, #5090): `CiSlotMux::set_module_caids` (and `module_caids`) sets the module's supported `CA_system_id`s, and `Driver::cam_caids()` exposes the CAIDs learned from `ca_info`.
- CI-slot multiplexer (`slot_mux`, #5091): `CiSlotMux::service_for_slot_program(u16) -> Option<ServiceKey>`, the reverse of `slot_program_number`, so a `ca_pmt_reply` (which names only the slot programme number) resolves to its `(source, service)`; `None` for an unallocated or quarantined number.
- CI-slot multiplexer (`slot_mux`, #5091): `CiSlotMux::reselect_ca_pmts` returns the `ca_pmt`s for the current selection after a CA session reopen, the first `only` and the rest `add` (`ok_descrambling`), with every PID, programme-number and quarantine mapping untouched (`update` is invalid on an empty module list, EN 50221 §8.4.3.4); `SlotMuxIo::reselect` applies the driver's `ca_info` CAIDs and sends each through `Driver::send_ca_pmt_checked`.
- CI-slot multiplexer (`slot_mux`, #5091): `SlotMuxIo` sends its `ca_pmt`s through the now-public `Driver::send_ca_pmt_checked`, so a `ca_pmt` the stack refuses surfaces as `CaError::NotSent` from the mux call and the driver keeps surfacing `Notification::Entitlement` / `Notification::Error`; a mux-selected service is not added to the driver's managed service set (the mux owns its selection, the checked send is the shared send path).

### Fixed

- CI-slot multiplexer (`slot_mux`, #5090): every `ca_pmt` the mux builds (selection, update, deselect, reselect) is filtered to the module's supported `CA_system_id`s when they are known, keeping only the programme- and ES-level `CA_descriptor`s of those systems (`dvb_ci::builder::build_ca_pmt_for_caids`). It was built unfiltered, so a host moving from `Driver::add_service` to the mux sent the module a `ca_pmt` naming a `CA_system_id` it may not support, which a CICAM rejects outright -- declining even the streams it could descramble (#1067). An empty set is unfiltered, matching the driver before any `ca_info`; the synthesised slot CAT is never filtered; `SlotMuxIo` applies `Driver::cam_caids()` before each build, so a `ca_info` arriving after a selection is picked up.

### Documentation

- CI-slot multiplexer (`slot_mux`, #5090): `set_module_caids` states what a set naming none of a source's `CA_system_id`s does -- every `CA_descriptor` dropped, so the module is sent a programme with no CA (as `Driver` does under the same filter), with that source's ECM PIDs still in `required_pids` and its EMM PIDs still in the synthesised CAT: wasted slot bandwidth, not an error. It also states that `SlotMuxIo` applies the driver's CAIDs at its next control call and never reselects on its own.
- CI-slot multiplexer (`slot_mux`, #5091): `write_packet_into`, `write_packet` and `write_source_cat` (and the module doc) state that the write path is exactly once per source packet with no deduplication: writing a packet twice forwards it twice, and writing a source CAT packet twice emits the synthesised slot CAT set twice.

## [0.25.0] - 2026-12-19
### Changed

- CI-slot multiplexer (`slot_mux`, #5081): the synthesised slot CAT on PID 0x0001 is now a multi-section table when the union of the sources' `CA_descriptor`s does not fit one section (ISO/IEC 13818-1 §2.4.4.6): whole `CA_descriptor`s are split across sections with consecutive `section_number` up to `last_section_number` and one `version_number` for the set, packetised back to back with the single continuous 0x0001 continuity counter, and emitted as the whole set on each source CAT PUSI packet. `set_cat` fails with `SlotMuxError::CatSerialize` only when the union exceeds 256 sections or a re-encoded `CA_descriptor` exceeds one section. A source with a registered CAT now has its CAT PID in `required_pids` whether or not it also has EMM entries.
- Breaking: `Driver`, `CiStack` and `SlotMuxIo<D, C>` (with `D` and `C` `Send`) are `Send`, so a host can run a slot on a driver thread: `CiStack::register` takes `Box<dyn Resource + Send>`, `Driver::with_clock` takes `impl Fn() -> Instant + Send + 'static`, and the Date-Time clock is `Send + Sync`. A resource or clock closure that is not `Send` no longer compiles: make it `Send` (wrap shared state in `Arc<Mutex<_>>` instead of `Rc<RefCell<_>>`).

### Added

- CI-slot multiplexer (`slot_mux`, #5082): allocation-free hot paths. `CiSlotMux::write_packet_into(&self, source, packet, &mut [u8; 188])` writes one forwarded packet into a caller buffer (identity and PID-rewrite paths, no allocation; a filtered packet leaves the buffer untouched), `CiSlotMux::write_source_cat(&self, source, packet, &mut Vec<u8>)` extends a caller `Vec` with the synthesised CAT set in place of a source CAT packet, and `CiSlotMux::read_back_with(&self, packet, |delivery| ...)` calls back per selected service instead of collecting a services list per packet. `write_packet` and `read_back` remain as the allocating wrappers over these (`SlotMuxIo::feed_packet` uses the new paths). An identity-path write allocates nothing and a shared-PID read-back allocates one `Arc<[u8]>` (no services `Vec`).
- CI-slot multiplexer (`slot_mux`, #5080): `CiSlotMux` and `SlotMuxIo` merge selected services from several input transport streams through one CI slot. Injective `(source, PID) -> slot PID` and `(source, programme number) -> ca_pmt programme number` maps (identity when free, otherwise allocated from the user PID or programme-number range, stable for the life of a selection; released entries are quarantined until `CiSlotMux::release_drained`); each `(source, PID)` packet reaches the slot once with its header PID rewritten; each selected programme gets one `ca_pmt` (through `dvb_ci::builder`) with its programme number, `elementary_PID`s and program/ES `CA_descriptor` `CA_PID`s rewritten (including a dedicated PCR PID); the slot carries one synthesised CAT on 0x0001 (union of the sources' `CA_descriptor`s with slot `CA_PID`s and an incrementing `version_number`), repeated at the sources' own cadence: `write_packet` on a source CAT PID returns the synthesised CAT in place of the source packet with its own continuous `continuity_counter` on 0x0001 across version bumps and sources; `CiSlotMux` is `Send + Sync` (the CAT counter is interior-mutable); the read-back path restores the original PID and delivers each descrambled packet once to every selected service of its source that lists it (one shared `Arc<[u8]>`, and never a CAT or EMM packet); `write_packet`/`read_back` take `&self`, the per-source `required_pids` set is cached across control changes; `SlotMuxIo` writes the synthesised CAT when a source CAT packet is fed and calls `release_drained` once drained.

## [0.24.1] - 2026-12-17
### Changed

- Internal: the driver's tests moved out of `src/driver.rs` into `src/driver/tests/` (hot-plug, re-query and service suites), and the settle and tick paths share one poll pump instead of each carrying a copy. No public API or behaviour changes (#4574).

## [0.24.0] - 2026-12-08
### Changed

- Technically breaking: `DriverBounds`, `CiDataTimings`, `StackBounds`, `TransportBounds` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

### Added

- `TransportBounds`, `StackBounds`, `DriverBounds` and `CiDataTimings` have a `const` `with_*` setter for every field; `en50221_host()` and `linux_dvb_ci()` stay their presets.

## [0.23.1] - 2026-12-05

### Added

- Named device constructors `TransportBounds::en50221_host()`, `StackBounds::en50221_host()`, `DriverBounds::en50221_host()` and `CiDataTimings::linux_dvb_ci()` carry the values already used by `ci-probe` (100 ms poll, 1000 ms reply, 5 setup attempts, 2 MiB reassembly, 64 outbound blocks, 32 sessions, 1024 notifications, 12 s slot grace, 250 ms slot retry, 50 ms write stall, 2 s torn packet). The Linux-only `CXD2099_RESET_SETTLE` names the 3000 ms a CXD2099 bridge needs after `CA_RESET`. The in-crate test values, crate-root example and the three CI examples now call those constructors instead of restating the literals. These are device facts, not `broadcast_core::Profile` presets (#4766, #4560).

### Changed

- Technically breaking: Callers of `dvb_ci::ResourceId` and `dvb_ci::tpdu::SbValue` use `new`/`from_byte` and `get` instead of tuple literals and `.0` (#4800).
- Technically breaking: `Driver::new`, `CiStack::new` and `resource::DateTime::new` take a stateful caller clock (`resource::WallClock = Arc<dyn Fn() -> Option<jiff::Timestamp> + Send + Sync>`). The Date-Time resource no longer reads `SystemTime::now()`; a host supplies its own clock, and `DateTime::default` is deleted. Pre-1970 UTC instants now encode as 16-bit MJD rather than being refused. `DateTime::with_clock` remains for a caller that already has the encoded `UTC_time` (#4801).

### Fixed

- A slot read of "absent" inside the settle window after the driver's own `CA_RESET` is the reset settling, not a removal, until the module first reads present or the window ends: no `HotPlug::CamRemoved`, no re-`Init`, no restart of the settle window, so `Create_T_C` is written only after the window instead of failing with `EINVAL` and forcing a reconnect. An absent read after the window is still a hot-unplug (#4767).

## [0.23.0] - 2026-12-04
### Breaking

- `TS_PACKET_LEN` and the whole-crate `dvb_ci` re-export are deleted: use `mpeg_ts::ts::TS_PACKET_SIZE` and depend on `dvb-ci` directly.
- Every limit and timing is the caller's (audit 25): `Driver::new(device, DriverBounds)`, `CiStack::new(StackBounds)`, `Transport::new(tcid, TransportBounds)`, `SessionLayer::new(max_sessions)` and `CaDescrambler::new(driver, ci, max_stalled_writes)` replace the `Default`s and constants (`MAX_PENDING_NOTIFICATIONS`, `SLOT_READY_GRACE`, `SLOT_RETRY`, `DEFAULT_POLL_INTERVAL`, `DEFAULT_REPLY_TIMEOUT`, `MAX_SETUP_ATTEMPTS`, `MAX_REASSEMBLY_LEN`, `MAX_OUTBOUND_QUEUE`, `MAX_SESSIONS`, `MAX_STALLED_WRITES`); `Transport::with_timing` is gone and `CiStack`/`Transport` no longer implement `Default`. `TransportError::{ReassemblyOverflow, OutboundQueueFull}` carry the cap that was reached. EN 50221 §A.4 fixes none of the values (it says only that the host polls regularly).
- On Linux, `LinuxCaDevice::{open, from_file}` take the post-`CA_RESET` settle and `LinuxCiDataDevice::{open, open_split, from_file, from_split}` take `CiDataTimings` (write-stall and torn-packet waits) instead of the built-in 3 s, 50 ms and 2 s. The `ci-probe` binary holds the numbers it always used.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.

### Changed

- the managed CAS layer reads `CA_PID` through `dvb_si::descriptors::ca::CaDescriptor`; the local mask and offset constants are gone (#4400).

## [0.22.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `dvb-ci` 0.13 -> 0.14, `dvb-si` 15 -> 16, `mpeg-ts` 0.9 -> 0.10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the `CA_PMT`/section types it takes are those versions' types.

### Changed

- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).
- The `linux` feature no longer depends on `libc`: the CA-device ioctls, errno values and `O_NONBLOCK` go through `rustix` (#3972, #4019). No public API change.

### Tests

- `MAX_CA_FRAME` is pinned to 65 541 bytes, so the `Driver` read buffer cannot silently shrink below the largest legal link frame (audit 23 finding 73, #3351).
- `DeviceOpError`'s errno reporting (per-operation `EINVAL`/`ENODEV` classification), device/operation error text and error source are asserted, as are `RecordingCaDevice`'s zero-length read, slot-change logging and poll forwarding and `MockCaDevice`'s poll (audit 23 findings 74 and 75, #3352/#3353).
- `PartialWrite`'s diagnostic names the device and the written/requested byte counts (audit 23 finding 76, #3354).
- `CaDescrambler::set_cat`, `update_service` and `pump` are asserted to reach the driver, so the turnkey wrapper cannot silently no-op a CAT/PMT update or a pump (audit 23 finding 77, #3355).
- A `CA_descriptor`'s `CA_PID` above `0xFF` is decoded with its high byte asserted, so an ECM PID's upper bits cannot be dropped (audit 23 finding 78, #3356).
- Every `HotPlug` variant's `name()` token and its `Display` are asserted, so the #204 label convention is pinned (audit 23 finding 79, #3357).
- A bare 3-byte `apdu_tag` (the shortest legal APDU) is asserted accepted by every resource, each guarded APDU arm is asserted to ignore an unrelated tag, and an interleaved `menu_more`/`list_more` chain is asserted not to leak into the other's body (audit 23 findings 80-82, #3358/#3359/#3360).
- Sending a resource APDU while the transport connection is not `Active` is asserted to surface the "transport connection is not active" error and write nothing, instead of being silently dropped (audit 23 finding 83, #3361).
- Link-trace decoding is pinned tag by tag: every TPDU and SPDU label, the exact minimum SPDU length each session-management label needs (one byte less must fall back without panicking), and the SPDU/poll boundary that keeps an appended status byte out of the SPDU (audit 23 findings 84-86, #3362/#3363/#3364).
- The transport's caps are pinned (`MAX_REASSEMBLY_LEN` 2 097 152, `MAX_SPDU_LEN` 65 534) and their boundaries asserted: an SPDU of exactly `MAX_SPDU_LEN` and a reassembly of exactly `MAX_REASSEMBLY_LEN` are accepted, one byte more is refused (audit 23 findings 87 and 88, #3365/#3366).
- Every `Out.timer` is asserted to be the exact next deadline (reply timeout while a C_TPDU is in flight, remaining poll interval while idling), and a module `T_C_Error` and a status byte for a foreign `t_c_id` are asserted to be reported instead of accepted as our poll's answer (audit 23 findings 89 and 90, #3367/#3368).
- The module-chosen session cap, the OPEN/CLOSE response arms, `create_session`'s SPDU bytes and the empty-body `session_number` edge have tests; likewise `descramble`/`descramble_programs`/`add_program`/`enter_menu`/`mmi_cancel` writing their APDUs, `ca_pids`, `next_timer`, the `send_ca_pmt_checked` overflow arithmetic, the post-reset settle boundaries and `infer_card`'s edges (audit 21 findings 51 and 52, #2946/#2947).

## [0.21.1] - 2026-11-17
### Added
- `MAX_CA_FRAME` is public (re-exported from `device`): the largest legal link-layer frame a `CaDevice` can deliver.
- `Driver::notifications_dropped` reports how many of the oldest buffered notifications the new 1024-entry bound discarded.

### Fixed
- The session layer keeps at most 32 sessions and one per resource: a duplicate `open_session_request` for a resource that already has a session, or a request past the bound, is answered `resource_busy` instead of growing the table (previously up to 65 535 sessions, each duplicating that resource's per-tick work). Each resource handler is ticked once per tick regardless of how many sessions reach it.
- `Driver`'s read buffer is `MAX_CA_FRAME` instead of a 4096-byte buffer, so a legal TPDU larger than ~4094 bytes (a `Tdata_last` block) is no longer consumed by the device and then surfaced as an `InvalidData` read error, losing the frame.
- The MMI `menu`/`list` chain cap (`MAX_MMI_CHAIN_LEN`) now has a test that drives a chain one byte past it and asserts the `LengthTooLarge` error; removing the bound no longer passes the suite.
- The pending notification queue is bounded at 1024 entries (oldest discarded, counted); a host that only calls `pump` against a module sending one notification per malformed frame no longer grows it for the life of the process.

## [0.21.0] - 2026-11-15
### Changed
- BREAKING: `managed::CaError::NotSent` is a struct variant `NotSent { detail: String }` (the stack's diagnostic named, not a bare positional `String`) (#2734).
- BREAKING: `resource::DateTime::with_clock` takes a `fn() -> Option<[u8; UTC_TIME_LEN]>` clock; `None` means an instant the 5-byte `UTC_time` field cannot express (issue #2723).
- BREAKING: `SlotInfo` is now `#[non_exhaustive]`; it is built by the device layer and field-assigned, never by an external struct literal (#2664).
- BREAKING: `CaPmtBuilt` serialization (via `dvb-ci`) is now fallible; call sites handle `Result` (#2659).

### Fixed
- The `date_time` resource no longer truncates the MJD to 16 bits (after 2038-04-22 the date was sent wrapped) and no longer sends 1970-01-01 for a pre-epoch clock: an unrepresentable instant sends no reply and reports the new `Notification::ClockUnrepresentable` (issue #2723).

## [0.20.0] - 2026-11-14
### Changed
- BREAKING (minor, constructor only): `resource::Mmi` now holds chain state, so the unit-struct literal `Mmi` no longer compiles; use `Mmi::default()` (#1931).
- Added `CaError::NotSent` (the enum is `#[non_exhaustive]`).

### Fixed
- `Driver::add_service` and `update_service` no longer report success and record the service when no `ca_pmt` reached the CAM (no open conditional-access session, inactive connection, full outbound queue); they return the new `CaError::NotSent` (#1920).
- The transport re-sends `Create_T_C` after a setup timeout, up to `MAX_SETUP_ATTEMPTS` (5) times, before reporting `TransportError::SetupTimeout` (#1921).
- A reply timeout discards a partial `T_Data_More` chain instead of prepending it to the next message (#1922).
- Closing a session the host never allocated is answered with `SessionStatus::ResourceNonExistent` and no longer reports `SessionClosed` (#1923).
- `Driver::pump` advances the stack timers and the entitlement re-query timer on pumps that read a frame, so a chatty CAM no longer starves them (#1924).
- MMI reassembles a menu or list chained over `menu_more`/`list_more` blocks (EN 50221 §8.3.2) instead of dropping them; the partial chain is capped at `MAX_MMI_CHAIN_LEN` and cleared on reset (#1931).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `dvb-ci` 0.11 -> 0.12, `dvb-si` 13 -> 14, `mpeg-ts` 0.7 -> 0.8.

## [0.19.0] - 2026-11-07
### Changed
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- `TS_PACKET_LEN` is now a re-export of `mpeg_ts::ts::TS_PACKET_SIZE` (same value and type), and the descrambler uses `mpeg_ts::ts::TS_SYNC_BYTE` (c6 C6-07).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `dvb-ci` 0.10 -> 0.11, `dvb-si` 12 -> 13, `mpeg-ts` 0.6 -> 0.7. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.18.2] - 2026-11-01
### Added
- `Driver::update_service` (and the `CaDescrambler` forwarder) re-sends the `ca_pmt` for a programme already in the managed set with `ca_pmt_list_management = update` (EN 50221 §8.4.3.4 Table 25), replacing the stored service record so later `remove_service`/re-query use the new PMT. Returns `CaError::NotManaged { program_number }` for an unknown programme. Re-sending `add` for an existing programme was already equivalent per the spec; this adds the explicit entry point.

## [0.18.1] - 2026-10-17
### Fixed
- `RecordingCaDevice<D>` now forwards `CaDevice::reset_settle()` to the wrapped device. It fell back to the trait default (`Duration::ZERO`), so with a `LinuxCaDevice` inside (CXD2099, `RESET_SETTLE` = 3 s) `Driver::init` wrote the first TPDU straight after `CA_RESET` and every attempt failed with `EINVAL` (reported on 0.18.0; also affected `ci-probe`). An audit of every `CaDevice`/`CiDataDevice` impl in the workspace found no other wrapper dropping a defaulted method; the new `tests/wrapper_forwards_defaults.rs` pins this (a behavioural test plus a lexical guard that fails when a defaulted trait method is added without being forwarded by a wrapper impl). Not exercised on real hardware.

## [0.18.0] - 2026-10-17
### Documentation
- The periodic `ca_pmt` re-query is documented as hardware-verified on an entitled AlphaCrypt One4All V2.5 (CAID 0x0650, CXD2099 `ci0`, 180 s runs, 2026-10-16): `update/query` + `update/ok_descrambling` pairs, `ca_enable = 0x81` replies, no descrambling gap, `feed_ts` max 412 us; it stays opt-in (`REQUERY_DEFAULT` = `Duration::ZERO`). README, `REQUERY_DEFAULT` and `Driver::set_requery_interval` docs no longer say it is unverified or that the module never answers `query`.

### Fixed
- `ManagedCa::required_pids()` now always includes the CAT PID (0x0001). Hardware-evidenced, not mandated by EN 50221: on a Digital Devices CXD2099 with an entitled AlphaCrypt One4All V2.5 (CAID 0x0650), ORF1, 180 s runs, CAT + EMM PID 0x259 descrambled from about 55 s while all seven EMM PIDs without the CAT never did (#1296).
- `ManagedCa::set_cat` no longer collapses several `CA_descriptor`s with the same CA_system_id to one PID (it keyed a map by CAID); every EMM PID of a CAM-advertised CAID is now routed (#1296).
- `CaDescrambler::feed_ts` no longer discards descrambled TS it had already drained when a later write or drain fails (hard error, or the stalled-write give-up). The bytes are retained and returned first by the next `feed_ts`, or recovered with the new `CaDescrambler::take_undelivered()`. Signature unchanged (not breaking).
- Docs: `required_pids` now names the CAT PID; `emm_pids` describes the `(CAID, PID)` entry list instead of a CAID map.
- `LinuxCiDataDevice::write` never leaves a half-written TS packet in the device
  (adversarial review `review/ci-cam-crypto`). The duplex fd is `O_NONBLOCK`, so
  a burst larger than the device buffer used to stop mid-packet with a bare
  `WouldBlock` and no byte count. Writes now go in 21-packet chunks, a short or
  mid-packet write is completed (waiting up to 2 s for room), and a device that
  is full at a packet boundary is waited on with `poll(POLLOUT)` for 50 ms
  before the call returns `WouldBlock` carrying a new `PartialWrite { written,
  requested, device }` (read with `partial_write_progress`), the number of
  whole-packet bytes accepted. `CaDescrambler::feed_ts` resumes after them,
  draining the device between attempts, and gives up only after 20 consecutive
  attempts that moved nothing.
- `LinuxCaDevice::read` returns an `InvalidData` error when a TPDU is larger than
  the caller's buffer instead of copying a truncated one and returning `Ok`
  (`Driver`'s buffer is 4096 bytes; a CAM that negotiates a larger link buffer is
  now reported, not silently corrupted).
- `Driver::pump`: the first write after the post-`CA_RESET` settle (the `Create_T_C`) that fails `EINVAL` is retried every 250 ms for up to 12 s past the settle window instead of aborting the pump. The kernel's `dvb_ca_en50221` answers `EINVAL` to a write until the slot reaches its RUNNING state, and how long a CAM needs after a reset varies: on a DD CXD2099 with an AlphaCrypt, the 4th re-open within ~12 minutes returned `EINVAL` from the first handshake pump (no CA PMT sent; the kernel logged CAM init OK afterwards). A slot that never comes up is still reported once the window ends (#1032).
- A CAM that codes a `length_field` in a long form (`82 00 09`, #337) no longer misframes the link: `SessionLayer::on_spdu` slices the APDU after `SessionNumber::header_len()` (it assumed the 4-byte minimal header, handing the APDU layer two stray session bytes), and `Transport` decodes the `T_SB` status `length_field` and the `C_T_C_Reply` object length instead of assuming `80 02 ..` and a 3-byte object. `trace::decode_frame` labels are diagnostic only and still assume minimal forms.
- Linux backend: the `CA_RESET`/`CA_GET_SLOT_INFO` request numbers are built
  by `rustix::ioctl::opcode` instead of a hand-rolled asm-generic `_IOC`
  encoding. mips/powerpc/sparc use a different layout (3 direction bits, 13
  size bits, `_IOC_NONE = 1`), so the old constants issued the wrong request
  there (r10-W-1, #1092). The ioctls now go through `rustix::ioctl`
  (`NoArg`/`Updater`) rather than `libc::ioctl`. Pinned by compile-time
  asserts, verified with `cargo check --tests` on x86_64, musl and
  powerpc64le; the real ioctl path (ENOTTY fallback) runs in the Linux
  container test run. Not exercised against a real CI adapter.

### Documentation
- README and crate-root docs rewritten to the cluster standard: what it does / does not (no CI Plus, no LSC), standards table, feature table, hardware-verification facts as recorded in this CHANGELOG, stale test-count and roadmap lines removed.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `dvb-ci` 0.9 -> 0.10, `dvb-si` 11 -> 12, `mpeg-ts` 0.5 -> 0.6). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Added
- `CiDataDevice::write` contract: whole packets only, `WouldBlock` + `PartialWrite`
  on backpressure; `dataplane::{PartialWrite, partial_write_progress}` (re-exported).
- `LinuxCiDataDevice::open_split(adapter, ci)` / `LinuxCiDataDevice::from_split(write, read)`: the data plane as two one-direction descriptors (`O_WRONLY` write, `O_RDONLY | O_NONBLOCK` read). The Digital Devices CXD2099 `ci0` (dddvb, Ubuntu 5.15) rejects `O_RDWR` with `EINVAL`, so `LinuxCiDataDevice::open` now tries `O_RDWR` first and falls back to the split open on `EINVAL` and only `EINVAL`. Verified on that hardware with two `from_file`-wrapped fds: 150 s, 111k `feed_ts` calls, max 249 us, 0 errors (#1066).
- `DeviceOpError` (re-exported): every failing Linux device operation (`open`, `read`, `write`, `poll`, `ioctl CA_RESET`, `ioctl CA_GET_SLOT_INFO`) now names the operation, the device path and the errno, e.g. `/dev/dvb/adapter3/ca0: write (17 byte frame: slot 0, connection 1) failed: Invalid argument (os error 22)`. The `io::ErrorKind` is unchanged; the errno is `DeviceOpError::errno_of(&err)` (a wrapped error no longer answers `raw_os_error()` itself) (#1032).

### Changed
- `TransportConnection::init` uses an explicit justified `expect` for the fixed-size `Create_T_C` TPDU.

### Changed (BREAKING)
- **BREAKING (r10-W-4, #1091):** follows `dvb-ci`'s `length_form` fields: the `dvb-ci` objects built or matched in this crate's APIs and tests carry the new field (`Default`/`Minimal` for host-built values).

### Changed (BREAKING)

- **BREAKING (#1159):** `ManagedService::{es_pids,ca_pids,pcr_pid}` and `ManagedCa`/`Driver`/`CaDescrambler` `emm_pids`/`descramble_pids`/`ca_pids`/`required_pids` use `mpeg_ts::pid::Pid` instead of `u16`.

## [0.17.2] - 2026-10-13
### Changed
- `CaDevice::reset` on Linux no longer sleeps the 3 s settle time (audit r10-O-10): a CAM hot-plug edge used to freeze `Driver::pump` and any `CaDescrambler` data plane for 3 s. New defaulted trait method `CaDevice::reset_settle() -> Duration` (default `ZERO`, so existing implementations whose `reset` already blocks keep working); the `Driver` reads it after `Action::Reset`, holds the slot quiet on its injectable clock (no `Create_T_C`, no reads, no timer advance; slot-status sampling continues), then sends the deferred `Create_T_C`. A second reset restarts the deadline. `pump` returns immediately while settling, so callers' loops pace themselves.

## [0.17.1] - 2026-10-11
### Changed
- Linux backend: the two `ioctl` calls (`CA_RESET`, `CA_GET_SLOT_INFO`) are isolated in one private `ioctl` module (the only `unsafe` in the crate) behind safe fns; tests use `rustix` (`mkfifoat`, `poll`) instead of `libc`.

## [0.17.0] - 2026-10-05
### Changed (breaking)
- `resource::Resource::on_open`, `on_apdu` and `tick` now return
  `dvb_ci::Result<ResourceOut>` (were `ResourceOut`), so an APDU that fails to
  serialize or a malformed CAM APDU is an `Err` instead of being dropped; every
  `Resource` implementation must be updated.
- `session::SessionLayer::create_session`, `send_apdu` and `close` now return
  `dvb_ci::Result<Vec<u8>>` (were `Vec<u8>`), and `SessionLayer::on_spdu`
  returns `dvb_ci::Result<SessionOut>` (was `SessionOut`) — a malformed SPDU
  is surfaced rather than dropped silently (#1092).

### Changed
- **`managed::REQUERY_DEFAULT` (the entitlement re-query cadence's default)
  is now `Duration::ZERO` (disabled), was 10s.** The periodic re-query is
  opt-in now: call `Driver::set_requery_interval` explicitly to enable it.
  No CAM this crate has been verified against actually answers the `query`
  half (`stack.rs`'s `descramble` already documents a live AlphaCrypt never
  replying to `query` at all), so it stayed off by default until that is
  confirmed on real hardware (issue #1032).
- (`linux` feature) device readiness polling uses `rustix::event::poll` instead of `libc::poll`; sub-millisecond timeouts are no longer truncated to zero. New dependency `rustix` (feature `linux` only). `libc` stays for the CA ioctls. No public API change.
- Dev: `tests/no_handroll_guard.rs`; Linux tests for the readiness poll (timeout, zero timeout, sub-millisecond timeout, hang-up without data).

### Fixed
- A CAM-originated APDU or SPDU that fails to parse (e.g. a padded `tune`, a
  truncated MMI `enq`, a malformed `open_session_response`) was dropped
  silently by the resource and session layers' `if let Ok(..) = parse(..)`
  guards; it now surfaces as `Notification::Error` (#1092).
- `HostRequest`'s `Debug` redacts the text of `MmiEnquiryAnswer` (what the user
  typed at an enquiry, often a PIN) instead of printing it (audit #1142).
- `Driver::pump` handed each received frame to the stack through a fresh
  `to_vec()`; it now borrows the receive buffer in place (a counting-allocator
  test pins the largest allocation at 416 bytes for a 4096-byte frame, was
  4096) (audit r10-O-11, #1092). `CaDescrambler::feed_ts`'s per-feed PID set
  is left as is: caching it needs invalidation on every `add_service`/
  `set_cat`/re-query, with no measured cost.
- `CiStack` looked up the session for a resource by probing all 65 535
  session numbers; `SessionLayer::session_for` walks only the open sessions
  (audit r10-O-9, #1092).
- The MMI card-keyword heuristic (`HotPlug::CardInserted`/`CardRemoved`) is now
  edge-triggered: a CAM that re-sends the same "insert card" menu no longer
  repeats the notification (audit r10-O-13, #1092).
- The `ser`/`ser_apdu` helper was copied into `resource`, `session` and
  `stack`; they share one (audit r10-O-12, #1092). `trace::decode_frame` now
  names Delete/D_T_C_Reply/Request/New T_C TPDUs (they printed as `T_?`) and
  its docs, and `HotPlug::CamPresent`'s ("and ready"; the driver keys the edge
  off `module_present` alone), match the code (audit r10-W-23, #1092).
  r10-O-10 (`LinuxCaDevice::reset`'s 3 s settle `sleep` in the pump) is not
  changed: making it a sans-IO timer alters the reset-to-Create_T_C timing on
  real hardware, which could not be verified here without a CAM.
- `CaDescrambler::feed_ts` no longer hangs on the real `ciM` data-plane
  device: `LinuxCiDataDevice::open` now opens `O_NONBLOCK`, so the drain loop
  sees `WouldBlock` (mapped to "no more data") instead of blocking forever on
  a second read (issue #1066).
- The periodic entitlement re-query (`Driver::set_requery_interval`) no
  longer sends `list_management = only/first` + `cmd_id = query` on a
  timer — per EN 50221 §8.4.3.4/§8.4.3.5 that replaces the active programme
  list and bars descrambling until an `ok_descrambling` that was never sent,
  silently stopping descrambling ~`interval` after it started. The resend is
  now a `list_management = update` pair: `cmd_id = query` (to still solicit
  a fresh `ca_pmt_reply` from a CAM that answers it) immediately followed,
  unconditionally, by `cmd_id = ok_descrambling` (so descrambling is never
  left barred even when the CAM never answers the query) (issue #1032).
- `Driver::add_service` and the entitlement re-query now CAID-filter the
  `ca_pmt` they send to the CAM's advertised CAIDs (once known), matching the
  filter the raw `descramble` path already applied — previously they sent
  every `CA_descriptor` unfiltered, which a CICAM rejects outright when it
  carries a `CA_system_id` the CAM doesn't support (issue #1067).
- `linux::LinuxCaDevice`'s `CA_RESET`/`CA_GET_SLOT_INFO` ioctls now use
  `libc::Ioctl` (the per-target request type: `c_ulong` on glibc, `c_int` on
  musl/uclibc/Android) instead of a hard-coded `c_ulong`, which failed to
  compile at all on musl (#1092).
- `LinuxCaDevice::slot_info` now falls back to "present + ready" only on
  `EINVAL`/`ENOTTY` (the documented "driver doesn't implement
  `CA_GET_SLOT_INFO`" case); any other ioctl error (`EIO`, `ENODEV`, …) is
  now propagated instead of being masked as a healthy slot (#1092).
- `LinuxCaDevice::read` no longer silently truncates a kernel frame wider
  than its 4096-byte scratch buffer and returns it as if it were the whole
  TPDU; the buffer is now sized to the largest legal TPDU
  (`MAX_CA_FRAME` = 65,539 bytes) and a still-full read is reported as
  `io::ErrorKind::InvalidData` (#1092).
- `Transport`'s `Active`-state poll cadence no longer sends another poll
  (or data block) while a previously-sent C_TPDU is still awaiting its
  reply — EN 50221's link is half-duplex — and that in-flight wait now has
  its own reply timeout (`TransportError::ReplyTimeout`), matching the
  timeout `Creating`'s `Create_T_C` already had (#1092).
- `Transport::send_spdu` now rejects an SPDU longer than `MAX_SPDU_LEN`
  (`TransportError::SpduTooLarge`) instead of queueing it and later
  panicking deep inside `flush`/`tick` when the resulting `CommandTpdu`
  failed to serialize (#1092).
- `Transport::send_spdu`'s outbound queue is now capped
  (`MAX_OUTBOUND_QUEUE`, `TransportError::OutboundQueueFull`) instead of
  growing without limit when the caller enqueues faster than the
  half-duplex link drains; the queue (and any in-flight reassembly) is also
  cleared on a setup timeout / malformed frame / wrong-`t_c_id` frame,
  instead of surviving stale into a later connection or chain (#1092).
- `SessionLayer::alloc` now probes past any `session_nb` still open before
  handing it out (relevant after the 65535-allocation wraparound), and a
  module-chosen `session_nb` (from `open_session_response`/
  `create_session_response`) that collides with an already-open, different
  resource — or is `0`, the reserved value — is now rejected instead of
  silently aliasing/overwriting the existing binding (#1092).
- `CiStack`'s `Init` now clears the session table and cached CAM CAIDs (not
  just the transport connection), and `Shutdown` — previously a complete
  no-op — now resets the device and clears the same stack-level state, so a
  later `Init` starts genuinely clean (#1092). Per-resource internal state
  is now included too: `Resource` gained a `reset()` hook, called on `Init`
  and `Shutdown`, and the stateful resources implemented it
  (`ResourceManager` clears the latched profile/handshake state, `DateTime`
  clears its resend timer), so `CamReady` fires again after a re-`Init`
  (closing the follow-up noted under #1092).
- `Driver::add_service` and the entitlement re-query timer no longer panic
  when the `ca_pmt` projected from a caller's (possibly corrupt or
  CAM-supplied) PMT has no valid wire encoding: `CaError::Serialize` (and
  `CaError::PmtParse` for stored raw PMT bytes that no longer re-parse) is
  returned from the public entry point instead, a rejected PMT is never
  recorded, and a corrupt service's failure is reported on every later pump
  instead of silently swallowing the healthy services' resend.
  `CiStack`'s raw `descramble` path surfaces the same class of failure as
  `Notification::Error` and sends nothing.
- `CaDescrambler::feed_ts` no longer rejects an entire TS batch because one
  packet in it has a bad sync byte (a single bit-error-corrupted packet is
  not evidence the whole batch is misaligned); the bad packet is now
  skipped and counted (`CaDescrambler::bad_sync_packets`) instead (#1092).
- `Driver::pump` now advances the stack's timers (reply timeout, poll
  cadence, entitlement re-query) by the real wall-clock time elapsed since
  the previous call, rather than trusting its `timeout` argument as if it
  were a measurement — `timeout` is only how long that call's `poll` was
  willing to wait, and could diverge from the real elapsed time in either
  direction (`Driver::with_clock` overrides the clock source, e.g. for
  tests) (#1092).
- Fixed stale documentation: `lib.rs`'s roadmap no longer lists the
  `host_control` resource as outstanding (it has been implemented since);
  `stack.rs`'s module doc no longer describes the resource state machines
  as still landing — all six are implemented (#1092).

## [0.16.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Changed (Breaking)
- `DeviceOp` (`device`), `LinkEvent` (`device`), and `TcState` (`transport`)
  now carry `#[non_exhaustive]` (issue #806's non_exhaustive drift-guard
  audit). A downstream `match` on any of these now needs a wildcard arm.

### Added
- `tests/label_coverage.rs` + `tests/non_exhaustive_coverage.rs` drift guards
  (issue #806).

## [0.15.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9** (issue #819). No functional or API change of
  this crate's own.

  Staying on `broadcast-common` 8 was not neutral: this crate's types implement
  `Parse`/`Serialize` from whichever major it links, so a consumer that used it
  alongside a 9-based crate (`transmux` 0.20, `dvb-si` 9, …) got **both majors
  in one graph**, and the trait methods resolved against the wrong one —
  surfacing as `no method named to_bytes found` / `no function named parse
  found` on types that plainly have them, with the compiler pointing at
  `broadcast-common-8.x/src/traits.rs`.

  The 9.0.0 wave originally shipped only the crates needed to publish
  `transmux`/`media-plane`/`multimux`, on the reasoning that everything else
  stayed coherent on its own 8 line. That reasoning was wrong: these crates
  exist to be composed, and the breakage only appears in a consumer that mixes
  them.

## [0.14.1] - 2026-07-25
### Fixed
- Entitlement re-query (#763's `set_requery_interval`) now rebuilds each
  service's `ca_pmt` list-management (`First`/`More`/`Last`/`Only`, EN 50221
  §8.4.3.4 Table 25) against the **current** active set on every tick, instead
  of resending the value frozen at that service's `add_service` time (#765).
  A sole surviving service — after its siblings were `remove_service`'d — now
  correctly re-queries with `Only` rather than a stale `Add`, which a
  strictly-conformant CAM could reject. The internal per-service
  `requery_ca_pmt` byte-copy is removed; re-query is rebuilt from the already-
  stored `pmt_raw` instead.

## [0.14.0] - 2026-07-24
### Added
- **Single-slot managed CAS layer** (#763) — a CA orchestration layer over the
  raw `ca_pmt`/`ca_pmt_reply` surface, fed **parsed `dvb-si` structs** (never
  raw bytes). The raw `send_ca_pmt(&[u8])` + notification surface is unchanged;
  the managed API sits alongside it (opt-in):
  - `Driver::add_service(&PmtSection)` / `remove_service(program_number)` build
    and send the `ca_pmt` via `dvb_ci::builder::build_ca_pmt` (EN 50221
    §8.4.3.4 Table 25) and track the slot's active service set — list-management
    (`Only`/`Add`, `Update`/`NotSelected`) auto-selected from the tracked set.
    `add_service` rejects a PMT with no `CA_descriptor` (`CaError::NoCaDescriptor`).
  - `Driver::set_cat(&CatSection)` — sets the CAT (ISO/IEC 13818-1 §2.4.4.5);
    the EMM-PID feed is the CAT's EMM PIDs ∩ the CAM's advertised `ca_info`
    CAIDs (only what this CAM can use). Not an error before `ca_info` arrives.
  - `Driver::emm_pids()` / `descramble_pids()` / `ca_pids()` / `required_pids()`
    — the PIDs to route into the `ci0` data plane: EMM PIDs, ES PIDs, ECM PIDs,
    and their union (`required_pids` = ES ∪ ECM ∪ EMM).
  - `Driver::set_requery_interval(Duration)` — periodic `ca_pmt` re-query with
    `cmd_id = query` (EN 50221 §8.4.3.5 Table 26 — only `query`/`ok_mmi` solicit
    a `ca_pmt_reply`) so a card entitled *after* the initial `ca_pmt` still
    refreshes; `Duration::ZERO` disables it. Default 10 s (`REQUERY_DEFAULT`).
  - `Notification::Entitlement { program_number, ca_enable, descrambling_ok }`
    — **edge-triggered** per programme, fired only on a status transition
    detected by the re-query. Complements #726 `HotPlug` (coarse module/card
    layer) with the fine-grained per-service layer.
  - `CaDescrambler<D: CaDevice, C: CiDataDevice>` — turnkey wrapper that also
    owns the `ci0` data plane: `feed_ts(scrambled)` filters a TS chunk to
    `required_pids()` and writes only those packets to `ci0`, returning the
    descrambled TS; `add_service`/`set_cat`/`take_notifications`/`required_pids`
    delegate to the wrapped `Driver`. One `CaDescrambler` = one CI slot = one
    TS path (multi-tuner ⇒ one per slot; cross-mux merge is a remux, out of
    scope here).
  - `Notification::CaPmtReply` gains a typed `ca_enable: Option<CaEnable>` field
    (`dvb_ci::objects::ca_pmt_reply::CaEnable`, EN 50221 §8.4.3.5 Table 26) —
    distinguishes not-entitled/technical-failure/purchase-dialogue rather than
    the boolean-only `descrambling_ok` (which stays, now derived from
    `ca_enable`). `None` means the programme `CA_enable_flag` bit was clear (no
    programme-level status given), plumbed straight through from the `dvb_ci`
    `CaPmtReply` object's own `Option<CaEnable>` — never collapsed to a sentinel.
  - New public types: `ManagedCa`, `ManagedService`, `CaError`, `REQUERY_DEFAULT`
    (re-exported at the crate root); `CaDescrambler`. `Notification` is
    `#[non_exhaustive]`, so the new variant + `CaPmtReply` field are additive.

### Fixed
- `required_pids()` (and therefore `CaDescrambler::feed_ts`) now includes each
  active service's PMT `PCR_PID` (ISO/IEC 13818-1 §2.4.4.8) — previously only
  ES ∪ ECM ∪ EMM were routed, so a service carrying its PCR on a **dedicated**
  PID (not equal to any ES/component PID — a legitimate DVB configuration) had
  those packets filtered out of `ci0`'s feed, leaving the descrambled TS with
  no clock reference. `PCR_PID == 0x1FFF` ("no PCR" per ISO/IEC 13818-1) is
  still excluded. `ManagedService` gains a `pcr_pid: u16` field (additive,
  `#[non_exhaustive]`).

## [0.13.0] - 2026-07-21
### Added
- **CAM + card hot-plug `Notification`s** (#726): `Notification::HotPlug(HotPlug)`
  carries the transition — `HotPlug::CamPresent` / `CamRemoved` are real DVB-CA
  slot-status edges (`CA_CI_MODULE_PRESENT`), emitted once per edge; the driver
  re-drives the reset/init handshake on insert and tears down session state on
  removal. `HotPlug::CardInserted` / `CardRemoved` / `CardChanged` are
  best-effort app-layer inference from `ca_info` CAID-set changes,
  `ca_pmt_reply` `descrambling_ok` transitions, and MMI "no card"/entitlement
  keyword text (EN 50221 CI slots have no card-detect line). `HotPlug` gets the
  #204 `name()`/`Display` label pair; `Notification::hotplug()` is a cheap
  `Option<HotPlug>` classifier for poll-mode consumers. `SlotInfo` gained a
  `module_present` field alongside the existing `module_ready`.
- **`Driver::pump_with`/`pump_hotplug`** — closure-callback pump variants
  (this crate is sync/sans-IO, so a per-call closure is the push-style
  alternative to poll-draining `Driver::take_notifications` yourself):
  `pump_with(timeout, |note: &Notification| ...)` invokes `handler` for every
  notification the pump cycle produced; `pump_hotplug(timeout, |hp: HotPlug|
  ...)` filters to just `HotPlug` transitions. Both wrap the existing
  `pump`/`take_notifications` (still public, unchanged) — purely additive.
### Fixed
- `LinuxCaDevice::slot_info` read `CA_CI_MODULE_READY` from the wrong bit
  (`1`, the uapi `CA_CI_MODULE_PRESENT` value) instead of `2` — `module_ready`
  was actually reporting module presence, not readiness.

## [0.12.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.11.0] — 2026-07-02
### Added
- **Host Control resource** (EN 50221 §8.5.1, `HOST_CONTROL` 0x0020_0041): a `Resource`
  impl decoding incoming `tune` / `replace` / `clear_replace` / `ask_release` APDUs and
  surfacing them as `Notification::HostControl(HostControlEvent{…})` for the host to act
  on out-of-band; advertised in the profile reply (#328).
- Driver-level byte-exact gate tests for MMI answering (`menu_answ` / `answ` on the MMI
  session — send path already existed; this pins its wire bytes).

## [0.10.1] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.10.0]

### Added
- **Multi-programme descrambling** (for a capacity manager driving several
  services at once):
  - `Driver::descramble_programs(&[&[u8]])` / `HostRequest::DescramblePrograms`
    — send a CA-PMT list (`list_management` `first`/`more`/`last`, or `only` for
    one), replacing the selected set; each `ca_pmt` is `ok_descrambling`.
  - `Driver::add_program(&[u8])` / `HostRequest::AddProgram` — add one programme
    (`list_management = add`) without re-listing the rest.
  - `Driver::remove_program(&[u8])` / `HostRequest::RemoveProgram` — drop one
    (`list_management = update`, `cmd_id = not_selected`).
  - Per-programme `ca_pmt`s are serialised one-per-module-turn by the transport
    queue. CAID-filtered to the CAM's `ca_info` like single `descramble`.

## [0.9.0]

### Added
- **UI-friendly MMI menu API.** `MmiEvent::Menu`/`List` now carry a typed
  `MmiMenu` { `title`, `subtitle`, `bottom`, `choices` } (the three header lines
  + selectable choices kept separate for direct rendering); `Menu` (selectable)
  and `List` (informational) are distinct variants. Answer via the existing
  `Driver::mmi_menu_answer` / `mmi_enquiry_answer` / `mmi_cancel`.
- **`Driver::enter_menu` / `HostRequest::EnterMenu`** — ask the module to open its
  MMI menu (`enter_menu` on the application_information session).
- Typed **`DisplayReply`** for the high-level MMI `display_control` handshake
  (no hand-rolled magic-byte APDU).

### Changed
- **`descramble` sends `ca_pmt` `cmd_id = ok_descrambling` directly** (no `query`
  first): a real AlphaCrypt/Irdeto module stays silent on a query, stalling the
  prior query→reply→ok flow. The reply still surfaces as
  `Notification::CaPmtReply`. Matches oscam / libdvben50221.

### Fixed (#340 — `ca_info` finally lands on live hardware)
- **app_info / conditional_access / mmi are HOST-provided, not module-provided.**
  Every prior round had the session direction wrong for these resources: the host
  tried to open them itself (0.6.0 `create_session`, then `open_session_request`),
  but a real AlphaCrypt/Irdeto module **rejects `create_session` (status 0xF0)**
  and **ignores a host `open_session_request`** for them. They are host-provided:
  the host advertises all five resources it implements (resource_manager,
  application_information, conditional_access, date_time, mmi) in its RM `profile`
  reply, and the **module** opens a session to each (module → host
  `open_session_request`) — exactly as it already did for resource_manager and
  date_time. The host just accepts; each session's `on_open` drives its enquiry.
  - `CiStack::host_provided` now lists all five.
  - The RM no longer `create_session`s anything after `profile_change`.
  - `SessionLayer::on_spdu` binds a host-opened session on `open_session_response`.
- **`trace::decode_frame`** now annotates session SPDUs with the resource_id
  (+ status/session_nb), so a capture shows *which* resource each open targets.

Verified live: resource_manager → application_information ("AlphaCrypt") →
conditional_access → `ca_info` with 18 CA_system_ids (incl 0x0648/0x0650 ORF).

## [0.7.0]

### Changed
- **`ci-probe` now uses a proper CLI** (the workspace standard — `clap` derive;
  see `docs/CLI-STANDARD.md`). Device addressing is via named flags instead of
  bare positionals, and `--help`/`--version` are auto-generated:
  `ci-probe info --adapter 3 --ca 0`, `ci-probe descramble --adapter 3 --ca 0
  --pmt service.bin`, `--trace` on any subcommand. (`linux` feature now also pulls
  `clap`.)

### Fixed (#340 — fourth live-CAM run)
- **CA session still never opened: the module's `profile` is empty.** A real
  AlphaCrypt returns `profile` with **no** `resource_identifier`s (`9F 80 11 00`),
  so opening only the resources it *enumerates* (0.6.0) opened nothing. The
  Resource Manager now `create_session`s the standard module-provided resources
  (`application_information`, `conditional_access`, `mmi`) **unconditionally**
  after `profile_change`; the module accepts those it provides and refuses the
  rest (ignored). Matches libdvben50221.

## [0.6.0]

### Fixed (#340 — third live-CAM run)
- **CA sessions never opened → no descrambling.** 0.5.0 added the
  `profile_change` gate (correct) but also wrongly stopped the host opening the
  module-provided resource sessions. Hardware confirmed the **direction rule**:
  the *module* opens sessions to *host*-provided resources (`resource_manager`,
  `date_time`); the *host* opens sessions to *module*-provided resources
  (`application_information`, `conditional_access`, `mmi`) with `create_session`.
  The Resource Manager again opens those (alongside `profile_change`), and the
  session layer once more accepts module opens only for host-provided resources.
  The spec mds (`en50221-resources.md`, `en50221-session.md`) are corrected to
  this rule.

## [0.5.0]

### Fixed (#340 — second live-CAM run)
- **Post-`CamReady` stall: the module idled and no CA path opened.** Per
  EN 50221 §8.4.1.1 the module, after sending its `profile` reply, **waits for a
  `profile_change` object** before it may open or accept any session. The host
  never sent one, so the module sat idle. The Resource Manager now sends
  `profile_change` once it has the module's profile — the gate that lets the
  module open its `application_information` / `conditional_access` / `mmi`
  sessions.
- **Module session opens were rejected.** The module opens those sessions itself
  (§7.2.3 — `create_session` is host→module routing for a *second* module only,
  not how a host uses a module's resource). The session layer now accepts an
  `open_session_request` for **any resource the host has a handler for**, not just
  host-provided ones; the host no longer issues `create_session` for them.
- **`LinuxCaDevice` link framing.** The kernel `dvb_ca_en50221` device carries a
  `[slot, connection_id, …]` header on every read/write; the device now adds it on
  write and strips it on read (a raw TPDU write was rejected `EINVAL`). It also
  tolerates `CA_GET_SLOT_INFO` returning `EINVAL` (assume the slot is ready — e.g.
  DD/cxd2099) and settles ~2 s after `CA_RESET` before the handshake.

### Changed
- *(breaking, `linux` feature)* `LinuxCaDevice::from_file` now takes a `slot: u8`.

## [0.4.0]

### Fixed
- **RM handshake stalled one step past the #337 fix on a real CAM.** The stack
  required the module to enquire the host's profile (`host_profiled`) before
  declaring `CamReady`, but a real AlphaCrypt/Irdeto module sends its `profile`
  reply and then idles — it never enquires. `CamReady` now fires on the module's
  profile alone (the host still answers a module `profile_enq` if one arrives).
- **`trace::decode_frame` mis-decoded long-form `length_field`s.** It assumed a
  single length byte, so a `T_Data_Last` with a long-form length (e.g. the
  module's `profile` reply, `A0 82 00 09 …`) read the wrong `t_c_id` and a
  garbled SPDU. It now uses the Table-1 length codec.

### Added
- **`ci-probe` binary** (`linux` feature, Linux-only) — discover and engage an
  installed CAM from the command line: `list` (enumerate `/dev/dvb/adapterN/caM`
  + slot status), `info` (run the handshake, print application-info + CAIDs),
  `descramble <pmt-file>` (query → reply → ok), `mmi` (interactive menus /
  enquiries). `--trace` dumps an annotated link trace on exit.
- **Host MMI answering**: `HostRequest::MmiMenuAnswer(choice_ref)` /
  `MmiEnquiryAnswer(text)` / `MmiCancel`, and the matching
  `Driver::mmi_menu_answer` / `mmi_enquiry_answer` / `mmi_cancel` — send
  `menu_answ` / `answ` back to the module (completes the MMI dialogue, previously
  receive-only).

## [0.3.0]

### Fixed
- **Resource-manager exchange stalled against a real CAM** (#337). The stack
  emitted two `T_Data_Last` blocks back-to-back in one turn (e.g.
  `open_session_response` + `profile_enquiry`), but EN 50221's link is polled
  half-duplex — one data block per module turn. A real module (AlphaCrypt/Irdeto)
  consumed the first and dropped the second, so RM never completed. The transport
  now queues outbound SPDUs and sends one per module `T_SB`.

### Added
- **`RecordingCaDevice<D>`** — a `CaDevice` decorator that captures every frame
  in both directions (+ ioctls) as `LinkEvent`s, for live-CAM diagnostics.
- **`trace::decode_frame` / `trace::decode_log`** — decode raw link frames into
  one-line annotations (TPDU → SPDU → APDU tag names), so a capture reads like a
  bug-report trace without hand-decoding.

## [0.2.0]

### Added
- **`HostRequest::Descramble(pmt_section)`** + **`Driver::descramble(pmt)`** — a
  high-level descramble helper (#334). The stack remembers the CAM's CAIDs from
  `ca_info`, filters the PMT's `CA_descriptor`s to them, sends a `ca_pmt` with
  `cmd_id = query`, and — when the `ca_pmt_reply` reports descrambling is
  possible — automatically sends `cmd_id = ok_descrambling`. The outcome surfaces
  as `Notification::CaPmtReply`.
- **`CiDataDevice`** trait + **`MockCiDataDevice`** + Linux **`LinuxCiDataDevice`**
  (`linux` feature) — the CI **TS data-plane** device (`/dev/dvb/adapterN/ciM`)
  for separate-CI (host-fed) hardware: the host writes scrambled TS and reads the
  descrambled TS back, in whole 188-byte packets (#333). Parallels `CaDevice`
  (the control plane); the mock supports scripted-descramble differential tests.

### Changed
- New dependency on `dvb-si` (to parse a `PmtSection` for `descramble`) and
  `dvb-ci` ≥ 0.5 (the CAID-filtered `ca_pmt` builder).

## [0.1.1]

### Documentation

- Refresh the crate-root and README **status** to reflect the shipped surface
  (transport / session / resources incl. date_time + mmi / Linux device) — the
  0.1.0 text still described it as an incremental foundation.
- Add a crate-level doctest and two runnable examples (`mock_cam_session`,
  `sans_io_core`) showing the `Driver` loop and the pure sans-IO core.

## [0.1.0]

### Added

- New crate: a pure-Rust **EN 50221 DVB Common Interface runtime** over the
  `dvb-ci` no_std codecs — the driver loop the codec crate omits.
- **`CaDevice`** trait (the hardware-abstraction boundary) + an in-memory,
  op-recording **`MockCaDevice`**.
- **Sans-IO core**: `Event` → `Action` + `Notification`; every layer is a pure
  state machine (no device/threads/clock), so all logic — including the EN 50221
  timing (poll cadence, reply timeout) — is deterministic and testable without
  hardware.
- **Transport** (TPDU, §A.4): `Create_T_C` handshake, empty-`T_Data_Last` poll
  cadence, `T_SB` Data-Available → `T_RCV`, `T_Data_More/Last` reassembly, reply
  timeout.
- **Session** (SPDU, §7.2): session table; `open_session_request`/response,
  host-initiated `create_session`, `close_session`; `session_number` + APDU
  routing.
- **Resource layer** (§8): `Resource` trait + registry; **Resource Manager**
  handshake (profile exchange → `CamReady`, then opens the module-provided
  resources); **application_information** (→ `ApplicationInfo`); **conditional
  access** (`ca_info` → `CaInfo`; host `ca_pmt` via `send_ca_pmt`; decodes
  `ca_pmt_reply`); **date_time** (host-provided; answers `date_time_enquiry`,
  resends on the module's requested interval; DVB UTC = MJD + BCD encoding);
  **mmi** (decodes module `Menu`/`Enquiry`/`Close` → `Notification::Mmi`).
- **`Driver<D: CaDevice>`**: pumps the device against the stack
  (`init`/`send_ca_pmt`/`pump`/`take_notifications`).
- **Linux `CaDevice`** (`linux` feature, Linux-only): a `/dev/dvb/adapterN/caM`
  device via `libc` (read/write/poll + `CA_RESET`/`CA_GET_SLOT_INFO` ioctls,
  request numbers computed from the standard `_IOC` encoding). The one place the
  crate uses `unsafe`; the portable core stays unsafe-free.
- Spec mds: `docs/en50221-{transport,session,resources}.md` (clean-room).
- `#![deny(unsafe_code)]` (the Linux device leaf is the sole `#[allow]`);
  27 tests, no hardware required (the Linux device is compile-checked).

### Not yet (roadmap)

- `host_control` resource; MMI answering (`menu_answ`/`answ`).
- A differential test harness against an external C reference.
