# dvb-ci-runtime 0.28.0

_Released 2026-12-21._

A breaking release for the CI-slot multiplexer. **Any host on 0.27.0 should
upgrade.** 0.27.0 stopped tracking the synthesised CAT and EMM slot PIDs on the
premise that the module never reads them back. It does: the CI TS interface is
a loop-through. On modern hardware a late EMM or CAT packet could drain another
selection's quarantine early and be handed to that selection as its
elementary stream. Fixed in #5116 and #5118.

## Why you must upgrade from 0.27.0

**The synthesised CAT and EMM slot PIDs were treated as write-only.** 0.27.0
gave them no write sequence and released their quarantine only on the timeout,
because they were "the CAM's own input, never read back". They come back.
EN 50221 §6.2 sends the whole MPEG-2 multiplex over the TS interface and
receives it back fully or partly descrambled, and §5.2 leaves the packets the
module does not descramble unmodified. Every packet a host feeds the module,
EMM and CAT included, is returned.

On 0.27.0 that late EMM/CAT packet was not recognised as one: it came back
after the quarantine timeout, was counted against the slot PID's current owner,
and if the slot PID had been handed on, it could drain the next owner's
quarantine early while that owner's own packet was still in the module. The
late packet could then be delivered as the next owner's ES, or the reduced
quarantine could put a new selection on the slot PID ahead of packets still in
flight.

This is grounded in the standard, not in one host's observation. EN 50221 §6.2
(whole multiplex sent and received back) and §5.2 (other packets unmodified)
require the loop-through; §6.3 has the module extract ECM/EMM messages from
the Transport Stream directly.

**The data-device write-progress accessor never saw a Linux error.** On 0.27.0
`LinuxCiDataDevice::write` wrapped every write error in a `DeviceOpError` with
the `WriteProgress` payload as its source, but `write_progress` and
`partial_write_progress` looked only one nesting level deep and returned
`None` every time. A host could not report the packets a torn write had not
accepted, so those packets' quarantine waited out the timeout and
`SlotMuxError::DataWrite` reported `written` as the fallback, not the device's
own count. Both accessors now walk the error's `source()` chain.

## What changed

- **Every slot PID is tracked by write sequence**, the synthesised CAT
  (`0x0001`) and a source's EMM PIDs included. A CAT or EMM packet takes a
  sequence on write, advances its slot PID's drain position on read-back like
  an ES packet, and leaves stale credit on a timeout — still never *delivered
  to a service*.
- **A read-back is classified** by `CiSlotMux::read_back_into` as
  `ReadBack::Delivered`, `ReadBack::Stale { slot_pid, origin }`, or
  `ReadBack::Undelivered`. A stale read-back — a late packet of a timed-out
  owner of the slot PID — is delivered to **no** service, even when the slot
  PID now carries another selection, and drains nothing. `read_back_with` and
  `read_back` already drop them.
- **Stale credit is consumed first** on a slot PID: the timed-out owner's
  packets were written before the next owner's and the loop-through returns
  them in write order.
- **`SlotMuxError::DataWrite { written, requested, source }`** reports a
  failed data-device write in `SlotMuxIo::feed_packet`, and the packets that
  did not reach the module are reported lost so their quarantine drains
  instead of timing out.
- **`WriteProgress` on every `CiDataDevice::write` error**, read with
  `write_progress`; the accessors see through a device's own wrapper.
- **The synthesised CAT slot PID (`0x0001`) is never quarantined.** Its
  identity is fixed and never handed to a source; a read-back on it is never
  delivered to a holder and never counts toward another slot PID's drain or
  stale credit. `0x0000`, `0x0001` and `0x1FFF` are never allocated to a
  source.

## Breaking changes

This is a 0.x minor bump, the breaking slot: the dependency moves from `^0.27`
to `^0.28`. Existing code will not compile unchanged.

- **The synthesised CAT and EMM slot PIDs carry a write sequence now.**
  `write_packet_into` and `write_source_cat` return `Ok(Some(seq))` for them,
  `write_packet` returns `Some(seq)`. Report a failed EMM/CAT write like any
  other loss; `packet_lost` no longer returns `StrayLoss` for it.
- **Deleted:** `TimeoutCause::WriteOnly` (a CAT or EMM slot PID that times out
  is `TimeoutCause::NotDrained`, a real loss gap) and
  `QuarantineRelease::routine_write_only`. `any_timed_out` and `total` no
  longer count it. A timed-out CAT/EMM slot PID now appears in `loss_gaps`.
- **`CiSlotMux::read_back_into` is new**, returning `Result<ReadBack,
  SlotMuxError>` with `ReadBack::{Delivered, Stale { slot_pid, origin },
  Undelivered}`. `read_back_with` and `read_back` keep their signatures and
  drop stale packets.
- **`SlotMuxError::DataWrite { written, requested, source }`** replaces
  `SlotMuxError::Io(e)` for a failed data-device write in
  `SlotMuxIo::feed_packet`. The `Io` arm no longer sees a data-device write
  error.
- **`CiDataDevice::write` errors must carry a `WriteProgress` payload** on
  every error, not only `PartialWrite`. An error without one is read as
  nothing accepted.

## Upgrading

1. **EMM/CAT loss reporting.** If you dropped the `PacketSeq` handling for CAT
   and EMM writes on 0.27.0 (as 0.27.0 told you to), restore it: report
   `packet_lost(seq)`/`packets_lost(range)` for those writes again.
2. **`TimeoutCause::WriteOnly` and `routine_write_only`.** Remove the arms
   that matched them. A timed-out CAT/EMM slot PID is a `loss_gaps` entry with
   `TimeoutCause::NotDrained`; warn on it with any other gap.
3. **`read_back` / `read_back_with`.** No change needed: stale packets are no
   longer delivered to any service. If you want to see a stale packet
   yourself, switch to `read_back_into` and match on `ReadBack::Stale`.
4. **`SlotMuxError::Io`.** Match `SlotMuxError::DataWrite { written,
   requested, source }` for a failed data-device write; read the progress from
   the error itself with `write_progress`.
5. **Your own `CiDataDevice`.** Put a `WriteProgress` payload on every `write`
   error; read a device error with `write_progress` instead of parsing its
   message.

## Known limitation: the drain assumes a one-for-one, in-order return

The drain accounting assumes the module returns each slot PID's packets
one-for-one in write order — one read-back advances the drain position by
exactly one write sequence. **No clause of EN 50221 guarantees this.** Base
EN 50221 states no packet order at all; ordering appears only in CI Plus
(TS 103 205 §6.2.3 Table 1, per `LTS_id`), and TS 103 205 §5.2 permits a
watermarking or transcoding CICAM to insert, delete or change packets.

The failure is asymmetric. A module returning **fewer** packets than it was
given is safe: the missing packet's quarantine times out (a spurious
`NotDrained` gap, never a misdelivery). A module returning **more** packets
than it was given is not yet handled: the extra read-backs advance the drain
past packets still in flight and could release a quarantine early — exactly
the cross-delivery bug #5110 and #5115 were about. This release does **not**
fix that. It is tracked in #5117.

## Changes in detail

See the [CHANGELOG](../../dvb-ci-runtime/CHANGELOG.md) for the full list.

---

Published from tag `dvb-ci-runtime-v0.28.0`.
