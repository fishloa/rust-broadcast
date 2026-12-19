# mpeg-pes 0.11.1

_Released 2026-12-19._

### Added

- `StreamId::is_padding_stream`: true for `padding_stream` (0xBE, ISO/IEC 13818-1 Table 2-22), the PES of stuffing bytes that carries no elementary-stream data (§2.4.3.7) (#5037).
- `PesAssembler::with_on_gap(max_unit_size, on_gap)` and `PesAssembler::pop_lost`: under `mpeg_ts::unit::OnGap::HandOut` a PES packet a continuity gap caught is still never handed out by `pop()` and is still reported by `take_damage()`, and its bytes as received up to the gap are handed out by `pop_lost()` so a caller can read what the damaged unit carried; `PesAssembler::new` keeps `OnGap::Discard` (#5048).

### Changed

- `PesAssembler::pop_lost` (under `OnGap::HandOut`) also returns a bounded PES packet that closed short of its stated length — at the next `payload_unit_start` or at `flush` — as received, reported once as its loss like a gap-caught unit; a caller can now salvage a damaged AC-3 / E-AC-3 unit frame by frame (#5053).

---

Published from tag `mpeg-pes-v0.11.1`.
