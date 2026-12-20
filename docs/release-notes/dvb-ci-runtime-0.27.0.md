# dvb-ci-runtime 0.27.0

_Released 2026-12-20._

A correctness release for the CI-slot multiplexer. **Any host on 0.26.0 should
upgrade.** 0.26.0 shipped two bugs that a real host hit within days of porting
(#5110): one could deliver packets of a deselected source under the next owner
of its slot PID; the other silently dropped a PMT update from a host that
normalises its PMT version. The fixes are #5111, #5112 and #5113.

## Why you must upgrade from 0.26.0

**One read-back drained every in-flight packet on the slot PID.** `read_back_with`
marked every sequence a slot PID had issued as delivered on the *first* packet
read back. With several packets of one selection still in the module (a stall,
a burst), one returned packet satisfied the removal's watermark: the quarantine
released, the slot PID went back to the pool, and the still-in-flight packets
of the old owner then read back under the new mapping. Deliveries reached the
wrong service. A quarantine now holds until the old owner's own packets have
all come back or been reported lost, or the timeout retires it.

**An update was applied only when the PMT version changed.** A host that
re-encodes every assembled PMT at `version_number` 0 (a CA_PMT ignores the
version) got `Updated` and a new `ca_pmt`, sent it, and the commit kept the old
record: the module was told about a new ES PID that was never bound into the
slot, and a dropped PID was never released. Change detection now compares the
PMT's content after the module's CAID filter (programme number, PCR PID,
elementary streams and surviving `CA_descriptor`s). Prepare makes that one
comparison and carries it in the token; commit applies it and never compares
again.

## What changed

- **Drain is exact per sequence.** One read-back advances the drain position
  by exactly one write sequence, stepping over counters reported lost. The
  lost counters are disjoint ranges merged in place, not one entry per packet.
- **A timeout records stale credit.** When the timeout releases a slot PID, its
  outstanding packets are counted (`issued - delivered - lost`) as `stale`
  read-back credit: the next read-backs on that slot PID are the old owner's
  late packets and do not advance the new owner's drain. A late loss reported
  after the drain has passed its counter is accepted as a no-op instead of
  leaving the entry waiting for its timeout.
- **Write-only slot PIDs.** The synthesised CAT (`0x0001`) and a source's EMM
  PIDs are never read back (they are the CAM's own input), so a sequence
  stream on them could never drain. They carry **no write sequence** now, and
  their quarantine is **timeout-only by design**: their in-flight packets are
  released on the clock, not by drain.
- **The write sequence counter is 48 bits** (was 32). At 10 Mbit/s the 32-bit
  counter ran out in about a week and left the slot PID permanently unusable;
  the 48-bit space is about 1340 years, and an exhausted stream recovers by
  being released and re-bound anyway.
- **`release_expired` reports what the timeout fallback released.** It returns a
  `QuarantineRelease`: the **loss-reporting gaps** by identity (a tracked slot
  PID whose watermark did not drain, `TimeoutCause::NotDrained`) and the routine
  by-design timeouts counted separately (write-only CAT/EMM PIDs and programme
  numbers), so a host logs a WARN only on a real gap.
- **A CAT for an unselected source is stored, not bound.** `set_cat` on a
  source with no selection keeps the CAT without binding its EMM PIDs until
  the source's first committed selection.
- **A reprogramme onto an already-selected key keeps that key's holders**, and
  the write path no longer sweeps the quarantine per packet (flat in its size).

## Breaking changes

This is a 0.x minor bump, the breaking slot: the dependency moves from `^0.26`
to `^0.27`. Existing code will not compile unchanged.

- **`CiSlotMux::release_expired(now)` returns `QuarantineRelease`** (was
  `usize`) and is `#[must_use]`. Replace `let n = mux.release_expired(now);`
  with the report: `r.drained`, `r.loss_gaps()` (each a `QuarantineTimeoutKey {
  identity: QuarantineKey, cause: TimeoutCause }`), `r.routine_write_only`,
  `r.routine_program`, `r.total()`, `r.any_timed_out()`. The old
  `timed_out` field does not exist. The first poll after upgrading reports
  releases made before any poll.
- **`PacketSeq::counter()` returns `u64`** (was `u32`). The packed layout is now
  slot PID in the top 16 bits and a 48-bit counter in the low bits (was
  `pid << 32 | counter`). Use `seq.slot_pid()` and `seq.counter()` rather than
  raw `from_raw`/`value()` arithmetic; values persisted across versions are not
  compatible.
- **The synthesised CAT and EMM slot PIDs carry no sequence.**
  `write_packet_into` returns `Ok(None)` for them, `write_packet` returns a
  `None` sequence, and `write_source_cat` returns `None`. Drop any loss
  bookkeeping for those writes: `packet_lost` for a CAT or EMM write is now
  `StrayLoss`, and their quarantine is released only by the timeout.
- **`ChangeOutcome` has a new `target: TargetChange` field** on `Reprogrammed`
  and `OldStaysHeld` (`TargetChange::{Added, Updated, Unchanged}`). Add
  `target: _` to existing matches, or match it: `Unchanged` means no `ca_pmt`
  for the target programme number was produced.
- **`SlotMuxError::StrayLoss` is narrower**: a late loss for a counter that was
  already delivered is now `Ok(())`, not `StrayLoss`. `StrayLoss` means a
  sequence never issued or already a pending loss.
- **Behaviour change on timeout**: the stale read-backs of a timed-out owner no
  longer drain the next owner's quarantine. No migration for a correct host,
  but one that relied on the timeout releasing the next owner early will see
  the quarantine hold until its own packet returns or its timeout.

## Upgrading

1. `release_expired`: read the `QuarantineRelease`. Warn on `r.loss_gaps()`
   (it is a `Vec`, `QuarantineRelease::loss_gaps()` iterates it).
2. `PacketSeq::counter()`: change your `u32` bindings to `u64`.
3. CAT and EMM writes: drop the `PacketSeq` handling for those PIDs.
4. `ChangeOutcome` matches: add `target: _` or match `TargetChange`.

## Changes in detail

See the [CHANGELOG](../../dvb-ci-runtime/CHANGELOG.md) for the full list.

---

Published from tag `dvb-ci-runtime-v0.27.0`.
