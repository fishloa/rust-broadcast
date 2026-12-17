# dvb-conformance 17.3.0

_Released 2026-12-17._

## Highlights

- **T-STD buffer model** (`tstd_model`, #4532): a sans-IO model of the H.222.0 §2.4.2 system target decoder (Bsys, audio Bn, video MBn/EBn with the leak method), sizing DVB AC-3/E-AC-3 and DTS buffers from ETSI TS 101 154. `ConformanceMonitor` drives it for one programme when `Config::with_tstd_reporting` is set and reports overflow and underflow as 3.3 `Buffer_error`, MBn not emptied as 3.9 and data delay as 3.10. With reporting off the indicator stream is unchanged. Anything the model cannot size, MPEG-2 video among it, is reported as `Event::Unmodelled` rather than guessed.
- **Indicator 2.3b** fires on a backward PCR step of any size without `discontinuity_indicator` (#4902), through `mpeg-ts` 0.12.1.
- `ConformanceMonitor::feed` parses each PSI/SI section once and skips sweeps until a timer can expire: a 300-sub-table EIT load feeds 95% faster.

New dependency: `broadcast-bitstream` 0.2.1, to split audio PES packets into coded frames.

## Changes in detail

### Fixed

- Indicator 2.3b fires on a backward PCR step of any size without `discontinuity_indicator` (#4902); `rules::pcr_discontinuity` returns `Backward` for it instead of `WithinRange` when the step is 100 ms or less.


### Added

- `tstd_model`: a sans-IO H.222.0 §2.4.2 model of Bsys, the audio Bn and the video MBn/EBn (#4532). Each access unit is removed from EBn or Bn at its own decoding time by `Tstd::advance_to`, so bytes that arrive late are an underflow at `tdn(j)`, with the missing byte count. MBn leaks into EBn at Rbxn by the leak method (MPEG-2, H.264, H.265, H.266) with PES header bytes discarded; Bn sizes follow §2.4.2.4 and, for DVB AC-3/Enhanced AC-3 and DTS, ETSI TS 101 154 §4.1.6.11; the one-second MBn empty rule and the 1/10/60 s data-delay limits are checked. Codec level tables are the caller's `LevelValues`; anything the model cannot size is a typed `Event::Unmodelled`, never a guess.
- `ConformanceMonitor` drives that model for one program when `Config::with_tstd_reporting` is set (`with_tstd_levels`, `with_tstd_program`): bytes are timed from the program's PCR by H.222.0 equations 2-4 and 2-5, PTS/DTS are carried onto that clock wrap-safely, audio PES packets are split into coded frames with `broadcast-bitstream`, and a continuity gap marks the access unit damaged. Overflow/underflow are emitted as 3.3 `Buffer_error`, MBn not emptied as 3.9 and data delay as 3.10, each with the typed finding in `ConformanceEvent::tstd`; every finding, including `Unmodelled`, is in `ConformanceMonitor::tstd_findings`. An unbounded (`PES_packet_length` 0) access unit is judged once the next PES packet fixes its size, and the packets held for PCR timing are bounded by `Config::with_tstd_max_held_packets` (`for_profile` presets), past which `Event::HoldLimit` is reported. With reporting off the indicator stream is unchanged. MPEG-2 video is reported unmodelled because the monitor does not parse `vbv_buffer_size` from the sequence header, so 3.9 cannot fire through the monitor; H.264/H.265/H.266 streams are sized from the caller's one level table at the level maximum, since neither the stream's level nor its HRD `cpb_size` is read. The DVB AC-3/E-AC-3 and DTS Bn sizes are TS 101 154's recommended values. New dependency: `broadcast-bitstream` (its `aac` feature is enabled only because `frame.rs` does not build without it).

### Changed

- `ConformanceMonitor::feed` skips presence and EIT P/F sweeps until an armed timer can expire and parses/CRC-validates each PAT, PMT and SI section once instead of up to four times; indicator events and timings are unchanged. On a 300-sub-table EIT load the measured median feed time fell 95.0% (66.3 ms to 3.33 ms on `france2.ts`) and 75.7% (266 ms to 64.6 ms on the SI-heavy France TNT capture).

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

---

Published from tag `dvb-conformance-v17.3.0`.
