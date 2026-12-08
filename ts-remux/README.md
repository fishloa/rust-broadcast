# ts-remux

[![CI](https://github.com/fishloa/rust-broadcast/actions/workflows/ci.yml/badge.svg)](https://github.com/fishloa/rust-broadcast/actions)

**An MPEG-2 transport stream remultiplexer: several SPTS or MPTS inputs in, one constant-bitrate MPTS out, with PID remap, regenerated PSI/SI and every PCR recomputed from the output slot.**

```toml
ts-remux = { version = "0.2", default-features = false }
```

## What it does

`ts-remux` is a sans-IO [`Stage`](https://docs.rs/broadcast-core): feed it whole 188-byte packets tagged with an
`InputId`, poll it for output. It owns no socket, reads no clock and opens no file; the caller supplies every
bound (`RemuxLimits`) and the time.

The [crate-root guide](https://docs.rs/ts-remux) has the quickstart, the `How do I...` task index, the module map, feature flags and spec citations.

- **Programme selection** per input: every programme, or a list of `program_number`s.
- **An injective PID map**: an input PID is kept when it is free on the output, otherwise it is allocated from the caller's
  range; caller overrides win; the reserved SI PIDs and the null PID are never handed out. A PID shared by two
  programmes of one input maps once. Programme numbers follow the same rule.
- **PAT, PMT, CAT and SDT regenerated** through `dvb-si`'s builders and `SiMux`: the PMT's `PCR_PID`, every `elementary_PID` and every
  PID a descriptor carries are rewritten through the descriptor's typed form (`CA_descriptor`, CP, `xait_pid`,
  virtual-segmentation `boundary_PID`, Dolby Vision `dependency_pid`); the China caption and AVS3 library descriptors have no
  scope a stream states, so they pass through and are reported. The CAT is the union of the inputs' CA descriptors with the EMM PIDs remapped.
- **EIT actual** (present/following and schedule) is forwarded for the selected services with `service_id`, `transport_stream_id`
  and `original_network_id` rewritten and the CRC resealed. EIT other, BAT, SDT other, NIT (unless you supply one), RST, ST, DIT, SIT
  and TSDT are dropped and reported. **TDT/TOT** come verbatim from one input you nominate.
- **Scrambled programmes** pass through untouched (`transport_scrambling_control` and payload are never read);
  ECM and EMM PIDs are remapped like any other PID.
- **Constant bitrate**: slot `n` starts at the exact rational `n * 1504 * 27e6 / bitrate` ticks of the 27 MHz clock, so there is no drift;
  null packets fill the unused slots.
- **PCR recomputed from the slot**: a PCR packet leaving in slot `s` carries `slot_pcr(s) + K`, where `slot_pcr` is the slot start plus
  the byte offset of the last bit of `program_clock_reference_base` (byte 10; H.222.0 clause 2.4.2.3) and `K` is a constant per PCR PID, fixed at
  its first emission and fixed again, with `discontinuity_indicator` set, after a flagged discontinuity, a confirmed unflagged jump or `restart_input`.
  The 33-bit and 27 MHz arithmetic is `broadcast_common::clock33`'s.
- **Continuity counters keep the input's structure**: a loss stays visible downstream, a legal duplicate stays a duplicate, and the counter is renumbered only
  across a restart seam.
- **Overload is the caller's choice, per input, with no default**: `Backpressure` (the feed is refused and nothing is lost), `DropNewest` (a PCR packet evicts the
  newest non-PCR packet instead of being dropped) or `DisconnectInput`. Every drop, limit hit and repair is a typed
  `broadcast_core::damage::Damage`; state changes are `Event`s.

## What it does not do (first slice)

- No **input clock recovery**: an input whose clock differs from the output's fills or drains its queue, and the overflow policy decides.
- No **statistical multiplexing** or rate shaping: payloads are never inspected.
- No **seamless input switching** (a switch is `restart_input`, a time-base discontinuity).
- No **T-STD verification** of the output, and no PCR-only packets to repair an over-long PCR interval: if the output rate is below an input's burst rate,
  the PCR interval grows and `Event::PcrIntervalExceeded` says so.
- No NIT, BAT or EIT-other synthesis; no T2-MI, 204-byte or M2TS output; DVB tables only (no ATSC PSIP).
- `original_network_id` is the caller's or the first input's; a later input with another one is reported, not rewritten in the SDT.

The PCR the library computes is exact to one 27 MHz tick; a stream is within the +-500 ns of ETSI TR 101 290 indicator 2.4 only if
whoever sends it keeps each packet at its slot time. The library produces the values and the due time (`Out::Packets::first_slot`); the pacer owns accuracy on the wire.

## Pacing

`Pacing::Free` (files): the output clock is the slot index. A slot is released only when every input's last PCR lies beyond it, so the output depends on
the data, not on how it was chunked or when you polled. `starving()` names the inputs to read next.
`Pacing::Live`: slot `k` is released when the caller's clock reaches `base + slot(k)`; `next_deadline()` says when.

An input's queue (`max_queued_packets_per_input`) must hold the packets between two of its PCRs plus the lag; `pre_resolve_packets` (not above the queue)
must hold the packets that arrive before the input's PAT and PMTs.

## Library example

```rust,no_run
use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use mpeg_ts::pid::Pid;
use ts_remux::{
    Bitrate, Fed, InputConfig, InputId, Out, Overflow, Pacing, PidAllocator, Remux, RemuxConfig,
    RemuxLimits, Selection,
};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let nz = |n: usize| NonZeroUsize::new(n).expect("non-zero");
let limits = RemuxLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_queued_packets_per_input(nz(8192))
    .with_max_displacement(Duration::from_millis(200))
    .with_startup_wait(Duration::ZERO)
    .with_pre_resolve_packets(8192)
    .with_max_burst_packets(nz(256))
    .with_max_programmes(nz(32))
    .with_si_gate_capacity(nz(4096))
    .with_max_si_queue_packets(nz(4096))
    .with_pcr_max_interval(Duration::from_millis(100))
    .with_max_pending_reports(nz(1024))
    .with_max_report_keys(256);
let range = PidAllocator::new(Pid::try_new(0x0100)?, Pid::try_new(0x1EFF)?)?;
let config = RemuxConfig::new(0x0001, Bitrate::bps(38_000_000).expect("rate"), Pacing::Free, range, limits);
let mut remux = Remux::new(config)?;
remux.add_input(InputId::new(0), InputConfig::new(Selection::All, Overflow::Backpressure))?;

let packets: Vec<u8> = Vec::new();
remux.feed(Fed { input: InputId::new(0), bytes: &packets }, Instant::ZERO)?;
remux.finish_input(InputId::new(0));
remux.finish()?;
while let Some(out) = remux.poll() {
    if let Out::Packets { bytes, .. } = out {
        assert_eq!(bytes.len() % 188, 0);
    }
}
# Ok(()) }
```

## CLI

`cargo run -p ts-remux -- --output mux.ts --bitrate 38000000 --transport-stream-id 1 --input 0=a.ts --input 1=b.ts --select 1:257`
(feature `cli`, on by default). Flags: `--input ID=PATH` (repeatable), `--select ID:PROGRAMME,...`, `--pid-map ID:FROM=TO`, `--programme-map ID:FROM=TO`,
`--overflow ID=POLICY`, `--time-source ID`, `--queue-packets N`, `--original-network-id`, `--trace`. The numbers the library leaves to the caller are this binary's
documented constants; files are read in 1 MiB chunks and never whole.

## Standards supported

| Standard | Scope | Status |
|---|---|---|
| ITU-T H.222.0 / ISO/IEC 13818-1 | 2.4.2.2 and 2.4.2.3 PCR timing model (`private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`); 2.4.3 packet and adaptation field; 2.4.3.3 continuity and duplicates; 2.4.4 PAT, PMT, CAT; 2.7.2 PCR frequency | Full for the operations above |
| ETSI EN 300 468 | 5.2.3 SDT, 5.2.4 EIT identity fields; 5.1.4 section repetition | Actual tables only |
| ETSI TS 101 154 | 4.1.5 PCR repetition (reported), 4.1.7 PSI repetition (`SiMux`) | Reported, not enforced |
| ETSI TR 101 290 | the 2.3b step classifier shared with `dvb-conformance` (`mpeg_ts::pcr`) | Used as the discontinuity rule |

## Verification

Real captures only: two SPTS with every PID, programme number and `transport_stream_id` in common become one MPTS; a five-programme MPTS with five independent PCR clocks
is cut to two programmes; a scrambled DVB-S capture (ECM in the ES loops, EMM in the CAT) keeps its payload and scrambling bits with ECM and EMM remapped; flagged and unflagged PCR
discontinuities, a PCR wrap and a legal duplicate. For every selected PID the payload bytes are identical in and out; the output has zero TR 101 290 priority-1 errors
and zero PCR repetition or discontinuity errors through `dvb-conformance`, and each PCR is `slot_pcr + K` exactly. The independent oracle is TSDuck (`tsanalyze --normalized`):
services, PIDs, `unreferencedpids=0`, `duplicated=0`, `pcrleap=0` and a measured bitrate within 1% of the stated one; those tests skip loudly when TSDuck is absent
(`REQUIRE_TSDUCK=1` makes the absence a failure). A 120 s fuzz of the stage and a soak over generated multi-gigabyte inputs (`RUST_BROADCAST_SOAK=1`) bound the live bytes.

## Features

`std` (default) and `cli` (default, the binary). Without `std` the library is `no_std` + `alloc`.

## Licence

MIT OR Apache-2.0.
