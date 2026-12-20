# dvb-ci-runtime 0.26.0

_Released 2026-12-20._

A breaking release. `CiSlotMux` now owns the per-selection state a host used to
keep beside it: reference counts, the send-then-mutate ordering of a `ca_pmt`,
quarantine drain, and source lifetime (#5106, #5107, #5108).

## Why

Version 0.25.x left the host to duplicate what the mux already knew. A host
had to count how many binding objects shared one `(source, programme)` key and
decide when the last one left; keep its own quarantine drain counters and call
`release_drained` at the right moment; remember never to mutate selection state
before the `ca_pmt` had actually gone out on a bounded channel that can be full
or closed; and cache the source CAT so an EMM PID survived a service leaving.
The mux's maps and the host's counters could drift apart, and a failed send or
a packet lost after a removal left them disagreeing. That is the bug class this
release removes: the mux is now the single owner of that state, and the host
only reports what the mux cannot observe (a lost packet).

## What changed

- **Reference-counted selections.** A host mints an opaque `HolderId` per
  binding. The first holder of a key gets `AddOutcome::Selected { ca_pmt,
  prepared }`. A later holder of the same key gets `AddOutcome::AlreadyHeld`
  (same PMT, no `ca_pmt`) or `AddOutcome::Updated` (changed PMT, an `update`
  `ca_pmt`). Only the last holder's removal returns `RemoveOutcome::Released`
  and produces the `not_selected`; an earlier one is `RemoveOutcome::StillHeld`.
- **Two-phase select and deselect.** `prepare_add`, `prepare_update`,
  `prepare_remove` and `prepare_reprogram` return the `ca_pmt` plus a
  `PreparedCaPmt` token and mutate nothing. The host sends the `ca_pmt`, then
  calls `commit(token)`. Dropping the token aborts: a send that fails on a
  full or closed channel leaves the mux exactly as it was. A programme-number
  change is one atomic prepared transition (`ChangeOutcome::Reprogrammed`, or
  `OldStaysHeld` when another holder still holds the old key); an abort leaves
  the old selection intact.
- **Quarantine drain tracked by write sequence, inside the mux.** Every
  forwarded packet carries a `PacketSeq`. The host reports only losses
  (`packet_lost`, `packets_lost`); delivery is inferred from read-back, which
  is in write order per slot PID. Every removal path, including a PMT `update`
  and a `set_cat`, stamps a `Watermark`, and the mux releases the quarantine
  itself once that watermark is delivered or lost, or at the caller's
  `QuarantineTimeout`. A loss reported after a removal cannot release that
  removal's quarantine early.
- **Source lifetime and its CAT.** `remove_source` marks a source closing: it
  stops taking writes and CAT answers, the selection stays deselectable, and
  the mux drops the source (CAT, EMM PIDs) when its last selection leaves.
  `force_remove_source` clears a closing source's selections at once, with no
  `ca_pmt`s applied, and returns the `not_selected` bytes for a module pull. A
  source's CAT survives its last service leaving, so the next service regains
  its EMM PIDs without waiting for a CAT version change.
- **Cheap per-source wanted-PID query.** `source_wants(source, pid)` reads a
  lock-free per-source bitmap, kept in step with `required_pids`, so a host can
  filter source packets before `write_packet_into` without copying the set.
- **Documented error classes.** `SlotMuxError` and the module docs say which
  arms are retryable after a PMT/CAT change, which are capacity errors
  (`PidSpaceExhausted`, `ProgramNumberSpaceExhausted`, `SequenceExhausted`),
  which are configuration or caller errors, and which are internal-invariant
  breaks.
- **Review fixes (#5108).** `PreparedCaPmt` is no longer `Clone`, so a dropped
  token cannot be resurrected; `CiSlotMux::new()` and `Default` are gone;
  `SlotPidMap::release_drained` is gone; `packets_lost` validates its range
  before allocating; `force_remove_source` builds every `not_selected`
  `ca_pmt` before mutating anything; the per-slot-PID sequence counter refuses
  further writes with `SequenceExhausted` instead of wrapping.

## Upgrading from 0.25.x

This is a breaking release: existing code will not compile unchanged. In 0.x a
minor bump is the breaking bump, so the dependency moves from `^0.25` to
`^0.26`.

1. **Constructor.** Replace `CiSlotMux::new()` (and `Default`) with
   `CiSlotMux::new_with(QuarantineTimeout::new(duration))`, or
   `QuarantineTimeout::never()` to state explicitly that there is no timeout
   fallback. `SlotMuxIo::new` now takes the `QuarantineTimeout` too.
2. **Add, update, remove.** `CiSlotMux::add_service`, `update_service` and
   `remove_service` are deleted. Mint a `HolderId` per binding (unique while
   held) and use the prepared API:

   ```rust
   let outcome = mux.prepare_add(holder, source, &pmt)?;
   if let AddOutcome::Selected { ca_pmt, prepared } = outcome {
       driver.send_ca_pmt_checked(&ca_pmt)?;
       mux.commit(prepared)?;
   }
   ```

   On `SlotMuxIo` the names `add_service`, `update_service` and
   `remove_service` remain, but each now takes the `HolderId` first and
   returns the token-free `PreparedOutcome`; the send-then-commit is done for
   you.
3. **Delete the host's own drain bookkeeping.** `release_drained` is deleted
   from `CiSlotMux` and from `SlotPidMap`, and there is no drain call to
   replace it. A host that kept per-PID drain counters or timers to decide when
   a released slot PID could be reused must delete them: the mux now tracks
   drain by write sequence in write order, and keeping a second copy beside it
   will disagree with the mux. To keep the timeout fallback, drive the mux's
   clock with `observe_clock(now)` and poll `release_expired(now)` on your
   timer; a host that never polls still releases drained entries on its next
   packet.
4. **Packet writes and losses.** `write_packet_into` now returns
   `Result<Option<PacketSeq>, SlotMuxError>`; `write_packet` returns the slot
   bytes, the `WriteOutcome` and `Option<PacketSeq>`; `write_source_cat`
   returns `(WriteOutcome, Option<PacketSeq>)`. Hold on to the `PacketSeq` of a
   packet you write to the slot and report it with `packet_lost(seq)` (or
   `packets_lost(range)` for a contiguous failed run) when the write is refused
   before it reaches the module. Never report deliveries: the mux infers them
   from `read_back_with`.
5. **New error arms.** `SlotMuxError` gains `NotAClosingSource`,
   `DuplicateHolder`, `BadProgramNumber`, `SameProgramNumber`, `StaleToken`,
   `InvalidCaPmt`, `StrayPacket`, `StrayLoss` and `SequenceExhausted`. The enum
   is `#[non_exhaustive]`; match the arms you handle and keep a wildcard.
6. **`remove_source` and `force_remove_source`.** `remove_source` now marks the
   source closing rather than dropping it at once; the mux drops it when its
   last selection leaves. `force_remove_source` refuses a source that is not
   closing (`NotAClosingSource`) and returns the `not_selected` `ca_pmt`s to
   send for a module pull.

`PreparedCaPmt` is deliberately not `Clone`: a token is consumed by `commit` or
dropped to abort, and there is no second copy to commit after an abort.

## Changes in detail

See the [CHANGELOG](../../dvb-ci-runtime/CHANGELOG.md) for the full list.

---

Published from tag `dvb-ci-runtime-v0.26.0`.
