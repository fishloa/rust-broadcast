# media-doctor 0.20.2

_Released 2026-12-19._

Rebuilt against the 2026-12-19 wave; no API change. The per-PID PES reassembly and live watch now hand each TS packet's continuity to `mpeg-pes` `PesAssembler`, which drops the unit a continuity gap caught and closes a bounded PES at its stated length (#5048); each loss is reported as a `pes-damage` finding plus a counter and a per-PID gauge in `watch`.

## Changes in detail

### Changed

- The per-PID `PtsCheck`/`CodecSignallingCheck`/`ParamSetsCheck`/`InterlaceCheck` reassembly and the live `WatchState` pass each TS packet's continuity (`continuity_counter` and adaptation-field `discontinuity_indicator`, ISO/IEC 13818-1 §2.4.3.3) to `mpeg-pes` `PesAssembler`, which now discards the unit a continuity gap caught and closes a bounded PES at its `PES_packet_length` (#5048). Each loss the assembler takes (a continuity gap, a short bounded unit, trailing bytes past a finished unit, or the unit cap) is reported as a `pes-damage` finding (`Severity::Warning`) in the diagnostics, a `media_doctor_pes_damage_total` counter and a per-PID `media_doctor_pes_damaged` gauge in `watch` (new `WatchSnapshot::pes_damage` and `WatchSnapshot::pes_damaged`); a unit dropped on a continuity gap no longer reaches the codec checks.

---

Published from tag `media-doctor-v0.20.2`. See `v17.4.0.md`.
