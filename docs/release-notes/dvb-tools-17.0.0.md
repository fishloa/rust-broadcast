---
status: DRAFT
---

# dvb-tools 17.0.0

_Released 2026-12-04._

This release follows the published 16.0.0 release and folds in the version-only 16.0.1 entry that was never published. The major is family-wide: the lockstep crates build against the new `broadcast-core` wire contract and new dependency epochs, so this CLI moves with them even though its commands and output are unchanged. The work here is about owning application numbers instead of inheriting library defaults and about streaming a non-seekable inner TS instead of buffering it. There are no public API changes for a CLI user, and this release is not breaking for this crate; the library migrations behind the version bump are covered in the lockstep summary.

## Highlights

- **The CLI owns its limits.** `services`, `epg` and the SI demux use this application's own documented numbers for service count, event count, collector keys and gate capacity. The effective values are unchanged, so an existing invocation behaves as before; the libraries no longer choose numbers for it.
- **Sections feed straight into the higher-level stores.** `services` and `epg` use `ServiceList::feed_section` and `EpgStore::feed_sdt_section`, so the CLI no longer names SDT and NIT table ids itself. `t2mi --pid` parses the PID through `Pid::from_str`.
- **Shared capture reader and bitrate estimate.** The capture reader wraps `mpeg_ts::reader::PacketReader`, and `pids` uses `mpeg_ts::bitrate::PcrBitrateEstimator` instead of a local copy; output is unchanged.
- **Inner T2-MI playback streams.** `t2mi --inner` no longer buffers a whole inner TS when the input is a pipe.

## Fixed

### Capture and T2-MI playback

- `t2mi --inner` on a non-seekable input streams recovered packets; if a second PLP appears it stops with the PLP list before writing any of that PLP's packets (#4376).

### Shared implementations, unchanged output

- Services and PIDs use `dvb_si::services::ServiceList` and `mpeg_ts::bitrate::PcrBitrateEstimator`; the capture reader uses `mpeg_ts::reader::PacketReader` (#4240, #4401).
- EPG, SDT collector and SI gate limits are now this application's constants, preserving the previous effective values (#4560, #4384).

## Full changelog

## [17.0.0] - 2026-12-04
### Changed

- Version-only lockstep patch with `dvb-bbframe` 16.0.1; no change in this crate.

- The `services` command passes its own `ServiceListLimits` (65 536 services).
- the EPG store limits and the SDT collector cap are now this application's own constants (1024 services, 8192 events, 256 keys; unchanged behaviour) (#4560).
- services and epg feed sections through `ServiceList::feed_section` / `EpgStore::feed_sdt_section`; `t2mi --pid` parses through `Pid::from_str` (#4405).
- the capture reader wraps `mpeg_ts::reader::PacketReader` instead of a copy of its framing loop (#4401).
- the SI demux gate capacity is now this application's own constant (65 536, unchanged behaviour) since dvb-si no longer defaults it (#4384).
- `services` and `pids` use `dvb_si::services::ServiceList` and `mpeg_ts::bitrate::PcrBitrateEstimator` instead of their own copies; output is unchanged (#4240).

### Fixed

- `t2mi --inner` on a non-seekable input streams the recovered packets instead of buffering the whole inner TS; if a second PLP appears it stops with the PLP list before writing any of that PLP's packets (#4376).

---

Published from tag `v17.0.0`.
