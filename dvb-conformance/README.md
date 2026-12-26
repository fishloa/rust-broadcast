# dvb-conformance

[![crates.io](https://img.shields.io/crates/v/dvb-conformance.svg)](https://crates.io/crates/dvb-conformance)
[![docs.rs](https://img.shields.io/docsrs/dvb-conformance)](https://docs.rs/dvb-conformance)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#related-crates-and-licence)

**ETSI TR 101 290 transport-stream conformance monitor: feed TS packets with a caller-supplied clock, get structured per-indicator events for the first, second and third measurement priorities.**

Built on `dvb-si`, `mpeg-ts`, `mpeg-pes`, `broadcast-common` and `broadcast-core`; used by
`compliance-probe`, `media-doctor`, `ts-fix`, `multimux` and `transmux`. The
[crate-root guide](https://docs.rs/dvb-conformance) has the quickstart, the
`How do I...` task index, the module map, feature flags and spec citations.

## What it does / what it does not

`ConformanceMonitor` is a sans-IO state machine that checks a transport stream
against the measurement guidelines of TR 101 290: sync and continuity
(priority 1), transport/CRC/PCR/PTS/CAT errors (priority 2), and SI
repetition, table-id and unreferenced-PID checks plus a partial T-STD buffer
model (priority 3). It follows the PAT to discover PMTs and elementary-stream
PIDs by itself. It is for monitoring probes, QC tools and test harnesses
(`compliance-probe` drives it over a live trunk; `media-doctor`, `ts-fix`,
`multimux` and `transmux` also depend on it).

It does not own a clock: you pass a monotonic `Duration` with every packet, so
anything that needs arrival-time resolution beyond that is not computable
(notably indicator 2.4, `PCR_accuracy_error`, which needs +/-500 ns hardware
timestamps; the `PcrAccuracyError` variant exists for completeness and is never
emitted). It does not do I/O, does not repair streams (see `ts-fix`), and
models only part of the T-STD (see below).

## Standards supported

All rows are monitors: you feed packets and read the findings (`check`). Transcription: `private/specs-verified/dvb/dvb-conformance/tr_101_290.md`. The per-indicator tables further down say how each one was proved.

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ETSI TR 101 290 V1.4.1 (2020-06) §5.2.1 Table 5.0a | Priority 1: TS sync loss 1.1, sync byte error 1.2, PAT error 1.3.a, continuity count error 1.4, PMT error 1.5.a, PID error 1.6; by design without the older PAT_error 1.3 and PMT_error 1.5, which the text says to replace by 1.3.a and 1.5.a | check | none known (not compared with the text) |
| ETSI TR 101 290 V1.4.1 §5.2.2 Table 5.0b | Priority 2: transport error 2.1, CRC error 2.2, PCR repetition 2.3a, PCR discontinuity 2.3b, PTS error 2.5, CAT error 2.6 | check | none known (not compared with the text) |
| ETSI TR 101 290 V1.4.1 §5.2.2 Table 5.0b | PCR accuracy error 2.4 | check | Not emitted: it needs timing of the packets on the wire to +/-500 ns, which a stream of packets does not carry; the `PcrAccuracyError` variant exists and never fires |
| ETSI TR 101 290 V1.4.1 §5.2.3 Table 5.0c | Priority 3 table checks: NIT error 3.1 (3.1.a, 3.1.b), SI repetition error 3.2, unreferenced PID 3.4, SDT error 3.5 (3.5.b), EIT error 3.6 (3.6.b, 3.6.c), RST error 3.7, TDT error 3.8 | check | 3.2 uses one common limit for tables that `RepetitionTable` does not name; 3.1.b and 3.5.b are proved on hand-built streams only |
| ETSI TR 101 290 V1.4.1 §5.2.3 Table 5.0c | Priority 3 buffer checks: buffer error 3.3, empty buffer error 3.9, data delay error 3.10, from a model of the buffers of the transport system target decoder | check | 3.3 by default covers overflow of the system buffer TBsys only; the main buffers of one program (video, audio, PSI) are modelled only with `Config::with_tstd_reporting`. Through the monitor 3.9 never fires (it applies to MPEG-2 video, whose buffer the monitor cannot size; it is reachable through the `Tstd` API). 3.10 uses the H.222.0 limit of 10 s for H.264, H.265, H.266 and ISO/IEC 14496 data, where TR 101 290 says 1 s. Buffer sizes by codec level are the caller's (`Config::with_tstd_levels`) |
| ETSI TR 101 290 V1.4.1 (indicator 3.2 and the shared `SiMinGapError`), ETSI TR 101 211 V1.9.1 §4.4 | Minimum gap between two sections of the same sub-table (25 ms) and the maximum repetition intervals | check | none known (not compared with the text) |
| ITU-T H.222.0 (08/2023) §2.4.3.3 | Continuity counter rules including the one legal duplicate packet (shared with `ts-fix` and `media-doctor` through `mpeg_ts::ts_dup`) | check | none known (not compared with the text) |
| ITU-T H.222.0 (08/2023) §2.4.2 | Transport system target decoder: byte timing from the PCR (equations 2-4, 2-5), buffers TBn and TBsys, and with `Config::with_tstd_reporting` Bsys, Bn, MBn, EBn for one program, with the H.264, H.265 and H.266 extensions (§2.14.3.1, §2.17.2, §2.23.2) | check | Only one program is modelled; the stream's level and NAL HRD `cpb_size` are not read, so level limits come from the caller |

By design: no I/O and no repair of streams (see `ts-fix`). Section parsing is done by `dvb-si` (ETSI EN 300 468).

## Feature flags

| Feature | Default | What it enables |
|---|---|---|---|
| `std` | yes | Forwards `std` to `broadcast-common`, `dvb-si`, `mpeg-ts`; off gives `no_std` + `alloc` |
| `serde` | no | `serde::Serialize` on `ConformanceEvent`, `Indicator`, `Priority`, `Stats` |

`serde` is opt-in and off by default; enable it explicitly:

```toml
dvb-conformance = { version = "17", features = ["serde"] }
```

```toml
[dependencies]
dvb-conformance = "17"
```

## Quick start

```rust
# #[cfg(feature = "std")]
# fn main() {
use core::time::Duration;
use dvb_conformance::ConformanceMonitor;
use mpeg_ts::reader::PacketReader;
use mpeg_ts::resync::ResyncConfig;
use std::fs::File;
use std::num::NonZeroUsize;

// A committed capture, streamed in 1 MiB reads; the path is relative to the crate root.
let file = File::open("../fixtures/ts/m6-single.ts").unwrap();
let read_chunk = NonZeroUsize::new(1 << 20).unwrap();
let mut monitor = ConformanceMonitor::new(NonZeroUsize::new(1024).unwrap()); // TR 101 290 thresholds
for (i, pkt) in PacketReader::new(file, read_chunk, ResyncConfig::standard()).enumerate() {
    let pkt = pkt.unwrap();
    let t = Duration::from_micros(i as u64 * 40); // caller-supplied monotonic clock
    for event in monitor.feed(&pkt, t) {
        eprintln!("[{}] {} (clause {}): {}", event.priority.name(),
                  event.indicator.name(), event.indicator.clause(), event.detail);
    }
}
let stats = monitor.stats();
assert!(stats.packets > 0 && stats.in_sync);
# }
# #[cfg(not(feature = "std"))]
# fn main() {}
```

`ConformanceMonitor::with_config(config)` tunes every threshold: build
`Config::new(caller_cap)` (the tracked-SI-key bound is required), set the fields
you need, then pass it in: PAT/PMT intervals, `pid_error_period`, sync
acquire/loss counts, PCR repetition and discontinuity limits, PTS repetition,
SI repetition intervals, the 3.4 unreferenced-PID period, the 25 ms minimum gap
and the `_other` intervals. `Config` is `#[non_exhaustive]`, so a struct literal
from outside the crate does not compile.
Examples: `cargo run -p dvb-conformance --example monitor_stream` and
`--example priority_breakdown`.

## What is implemented

| Item | Purpose |
|---|---|
| `ConformanceMonitor` (`new`, `with_config`, `feed(packet, t) -> &[ConformanceEvent]`, `stats`) | The monitor |
| `repetition::RepetitionTable` (`STANDARD`) | The TR 101 211 §4.4 section intervals the 3.2 checks use |
| `rules::{sync_byte_error, PtsBaseline, PtsRepetitionTracker, CcObservation, CcVerdict, ContinuityCounterTracker, PcrDiscontinuity, pcr_discontinuity}` | The individual indicator rules, usable without the monitor |
| `Config` | Hysteresis/timeout parameters (`Config::new(max_tracked_si_keys)`, then field assignment; remaining defaults are the TR 101 290 values) |
| `ConformanceEvent { indicator, priority, pid: Option<Pid>, at, detail }` | One raised error |
| `Indicator` (28 variants; `priority()`, `name()`, `clause()`), `Priority` (`First`, `Second`, `Third`) | What was raised |
| `Stats { packets, events, in_sync }` | Diagnostic counters |

### Proof level

`tests/it/real_faults.rs` raises every indicator below on a real faulty
stream where one exists. *Real* is a recording that is itself faulty; *Derived*
is a clean stretch of a real capture with one documented, deterministic fault
injected (a PID or table dropped for a window, sync bytes overwritten, a PCR
stepped, a packet moved to another PID), and the unfaulted capture must raise
none of that indicator. Where TSDuck reports the same fault (`tsp -P
continuity`, `tsanalyze`) the test asserts it agrees. *Hand-built streams only*
means no real or derived stream raises the indicator yet; those are proved in
`src/tests/mod.rs` alone. The clean real captures raise no priority-1 or priority-2
indicator (`clean_real_captures_raise_no_priority_one_or_two_indicator`).

### Priority 1 (Table 5.0a)

| Clause | Indicator | Notes | Proved on |
|---|---|---|---|
| 1.1 | `TsSyncLoss` | Hysteresis: 5 consecutive good sync bytes to acquire, 2 bad to lose | Derived: real capture with two sync bytes overwritten |
| 1.2 | `SyncByteError` | `sync_byte != 0x47` | Derived: real capture with one sync byte overwritten |
| 1.3.a | `PatError2` | PAT absent > 500 ms; wrong table_id or scrambled on PID 0 | Derived: real capture, PAT removed for 3 s |
| 1.4 | `ContinuityCountError` | CC wrap, with the H.222.0 one-legal-duplicate allowance | Real: four TSDuck-suite recordings; `tsp -P continuity` agrees on every count |
| 1.5.a | `PmtError2` | PMT absent > 500 ms per `program_map_PID`; scrambled PMT PID | Derived: real capture, PMT removed for 3 s |
| 1.6 | `PidError` | Referenced ES PID absent > 5 s | Derived: real capture, video PID removed for 8 s; real: TSDuck-suite `test-084` |

### Priority 2 (Table 5.0b)

| Clause | Indicator | Notes | Proved on |
|---|---|---|---|
| 2.1 | `TransportError` | `transport_error_indicator` set | Real: TSDuck-suite `test-143`; `tsanalyze` agrees on the count (19) |
| 2.2 | `CrcError` | CRC-32 mismatch on a completed long-form section | Real: TSDuck-suite `test-143` (PMT) and `test-184` (EIT) |
| 2.3a / 2.3b | `PcrRepetitionError`, `PcrDiscontinuityError` | PCR interval > 100 ms; PCR delta > 100 ms without `discontinuity_indicator` (modular PCR arithmetic from `broadcast_common::clock33`) | 2.3a: derived (PCR PID removed for 400 ms) and real (TSDuck-suite `test-062`); 2.3b: derived (PCR stepped 2 s) and real (TSDuck-suite `test-143`) |
| 2.4 | `PcrAccuracyError` | **Never emitted** (needs +/-500 ns hardware timing) | Not emitted |
| 2.5 | `PtsError` | PTS interval > 700 ms | Real: `fixtures/ts/france2.ts` (912 ms video PTS gap) |
| 2.6 | `CatError` | Wrong table_id on PID 1; scrambled packets with no CAT seen | Real: TSDuck-suite `test-143` (scrambled, no CAT) |

### Priority 3 (Table 5.0c)

| Clause | Indicator | Notes | Proved on |
|---|---|---|---|
| 3.1 / 3.1.b | `NitError`, `NitOtherError` | Disallowed table_id on PID 0x10; NIT_actual absent > 10 s; NIT_other sections > 10 s apart | 3.1: real (the off-air France TNT capture in `private/fixtures/ts`, no independent oracle); 3.1.b: hand-built streams only, no real capture carries NIT other sections |
| 3.2 | `SiRepetitionError` | Max interval: NIT_actual 10 s, SDT_actual 2 s, EIT P/F actual 2 s, TDT 30 s; timers lazily armed | Real: the off-air France TNT capture; no independent oracle |
| 3.3 | `BufferError` | TBsys overflow only (512 B, 1 Mbit/s drain, fed per TS packet) | Hand-built streams only (the partial model raises it on conformant captures, so a real capture proves nothing) |
| 3.4 | `UnreferencedPid` | A PID not referenced by PAT/CAT/PMT/well-known SI persists > 500 ms | Real: TSDuck-suite `test-143`; `tsanalyze` also reports unreferenced PIDs |
| 3.5 / 3.5.b | `SdtError`, `SdtOtherError` | PID 0x11 table_id set; SDT_actual absent > 2 s; SDT_other spacing | 3.5: real (the off-air France TNT capture, no independent oracle); 3.5.b: hand-built streams only, the captures with SDT other sections are too short to span 10 s |
| 3.6 / 3.6.b / 3.6.c | `EitError`, `EitOtherError`, `EitPfError` | PID 0x12 table_id set; EIT P/F actual absent > 2 s; other spacing; missing P/F section | 3.6: derived (EIT p/f removed for 35 s) and real (TSDuck-suite `test-059`); 3.6.b: derived (EIT other removed for 35 s); 3.6.c: derived (p/f following sections removed) |
| 3.7 | `RstError` | Disallowed table_id on PID 0x13 (no absence threshold in the spec) | Derived: a real PAT section moved onto PID 0x13 |
| 3.8 | `TdtError` | Disallowed table_id on PID 0x14; TDT absent > 30 s | Derived: real capture, TDT/TOT removed for 50 s |
| 3.9 | `EmptyBufferError` | TBn/TBsys empty at least once per second | Hand-built streams only (partial model) |
| 3.10 | `DataDelayError` | Data delay through TBn/TBsys > 1 s | Hand-built streams only (partial model) |
| shared | `SiMinGapError` | Two sections of the same sub-table `(pid, table_id, table_id_extension)` < 25 ms apart (interval per sub-table, TR 101 211 §4.4) | Real: TSDuck-suite `test-120` (sections 40 us apart) |

### T-STD buffer model (3.3, 3.9, 3.10)

`src/tstd.rs` models TBn (per PID, 512 B) and TBsys (512 B, 1 Mbit/s drain,
fed per packet by PSI only); its constants cite H.222.0 §2.4.2.4.

`tstd_model` adds the main buffers of H.222.0 §2.4.2 for one program
(`Config::with_tstd_program`, otherwise the first program whose PMT arrives),
run only with `Config::with_tstd_reporting`:

- Bytes are timed from the program's PCR (equations 2-4 and 2-5, so a
  program's packets are held until its next PCR) and each access unit leaves
  EBn or Bn at its own decoding time, from the DTS/PTS carried wrap-safely
  onto that clock. Late bytes are an underflow at `tdn(j)`.
- Video: MBn -> EBn by the leak method at Rbxn, PES headers discarded; one
  access unit per PES packet. MPEG-2 also gets the one-second MBn empty rule.
- Audio: Bn for MPEG-1/2 audio ("other audio", 3584 bytes), DVB AC-3 and
  Enhanced AC-3 (5696 bytes) and DTS (9088 bytes); the two DVB sizes are
  what ETSI TS 101 154 §4.1.6.11 *recommends*, so an overflow against them
  breaches a DVB guideline, not an H.222.0 requirement. One access unit per
  coded frame, an E-AC-3 dependent substream sharing its independent frame's
  decoding time; ADTS and ISO/IEC 14496-3 by channel count.
- Bsys: PAT, CAT and the program's PMT, drained at Rsys (equation 2-7).
- Overflow and underflow are reported as 3.3, MBn not emptied as 3.9 and
  data delay as 3.10, each with the typed finding in `ConformanceEvent::tstd`.
  The 3.9 rule applies to MPEG-2 video only, which the monitor cannot size,
  so through the monitor 3.9 never fires; it is reachable through the direct
  `Tstd` API. For 3.10 the limit is H.222.0's: 10 s for H.264/H.265/H.266
  and ISO/IEC 14496 data, where TR 101 290 states 1 s.
- An access unit of a PES packet with `PES_packet_length` 0 is judged only
  once the next PES packet fixes its size; the verdict is dated `tdn(j)`.
- The packets held for PCR timing are bounded by the caller
  (`Config::with_tstd_max_held_packets`, sized by `for_profile`); past the
  bound they are timed at the last PCR rate, or dropped when there is none,
  and `tstd_model::Event::HoldLimit` is reported.

The codec level tables (Rmax, VBVmax, MaxBR, MaxCPB, the NAL factors) are not
in H.222.0 and are the caller's (`Config::with_tstd_levels`). The monitor
reads neither the stream's level nor its NAL HRD `cpb_size`, so every H.264,
H.265 and H.266 stream of the program is sized from that one table at the
level maximum (EBSn = NAL MaxCPB, MBSn = BSmux + BSoh): a stream that signals
a smaller `cpb_size` gets a larger EBn and a smaller MBn than §2.14.3.1
gives it. What the monitor
cannot know is reported as `tstd_model::Event::Unmodelled` through
`ConformanceMonitor::tstd_findings`, never as an indicator: MPEG-2 video
(`vbv_buffer_size` is in the sequence header, which is not parsed), ADTS and
LATM audio (channel count), the `vbv_delay` method, HRD-managed transfer,
scrambled PES packets and trick mode. A PES packet without a PTS or DTS, or
an unreadable audio frame header, is reported once and modelling continues:
the untimed bytes leave with the next timed access unit. A continuity gap
marks the access unit damaged rather than an underflow. TBn
and TBsys -> MBn/Bn/Bsys transfers are instantaneous at packet end, and the
low-delay flags are honoured only through the direct `Tstd` API.

### Known limitations

- 3.4 does not exempt CAT-referenced EMM PIDs (CA descriptors are not decoded)
  or PIDs the operator defines as private data, so those streams can give a
  false positive.
- Clock monotonicity is the caller's responsibility; non-monotonic timestamps
  produce spurious events.
- EIT P/F is tracked at table level (any table_id `0x4E` section resets the
  timer) to avoid false positives on dense schedules.

## Design notes

- **Sans-IO, caller clock.** All presence/absence checks run on the
  `Duration` you pass; no `Instant`, no threads.
- **Single reading of duplicates.** The "two, and only two" legal-duplicate
  rule is `mpeg_ts::ts_dup`, shared with `ts-fix` and `media-doctor`
  so the three tools cannot disagree (issue #956).
- **No 33-bit arithmetic of its own.** `workspace-guards/tests/guards/clock33.rs` bans a local
  2^33 / `abs_diff`; PCR/PTS wrap handling is `broadcast_common::clock33`.
- **Honest gaps over false positives.** An indicator that cannot be computed
  honestly is documented and not emitted rather than approximated.
- Public enums carry `name()` and `Display`; `no_std` + `alloc`.

## Related crates and licence

Depends on `broadcast-common`, `mpeg-ts` and `dvb-si`. Used by
`compliance-probe`, `media-doctor`, `ts-fix`, `multimux` and `transmux`. Lockstep
version with `dvb-si`, `dvb-t2mi`, `dvb-bbframe`, `dvb-tools`.

MSRV 1.95.0. Licensed under [MIT](https://github.com/fishloa/rust-broadcast/blob/main/LICENSE-MIT) or
[Apache-2.0](https://github.com/fishloa/rust-broadcast/blob/main/LICENSE-APACHE), at your option.
