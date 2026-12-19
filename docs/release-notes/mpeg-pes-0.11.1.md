# mpeg-pes 0.11.1

_Released 2026-12-19._

`PesAssembler` is rebuilt on `mpeg-ts`'s `UnitReassembler`, so it is the one owner of PES reassembly and now sees each packet's continuity: a continuity gap drops the PES in progress and a bounded PES completes at its stated length. A caller that only reads data streams can also get the stamped `padding_stream` classified, and `pop_lost` hands back what a damaged unit carried.

## Upgrading

`PesAssembler::feed` takes the packet's continuity and no longer returns the completed packet; take completed packets from `pop()`, drain loss reports with `take_damage()`, and keep `flush()` for end of stream (it now hands out only an unbounded PES). Migration:

```rust
// before
let prev: Option<Vec<u8>> = assembler.feed(pusi, payload);
// after
assembler.feed(pusi, payload, None); // or Some(mpeg_ts::unit::Continuity::new(cc, discontinuity))
while let Some(pes) = assembler.pop() { /* ... */ }
let damage = assembler.take_damage();
```

Pass `None` if you have no continuity counter (no duplicate discard and no gap detection then); `PesAssembler` is no longer `Clone`. This is technically breaking and ships as a patch under the workspace's 0.x policy.

## Changes in detail

### Changed

- Technically breaking: `PesAssembler::feed(payload_unit_start, payload)` is now `PesAssembler::feed(payload_unit_start, payload, continuity: Option<mpeg_ts::unit::Continuity>)` and returns `()`: a caller passes the packet's `continuity_counter` and `discontinuity_indicator` when it has them (or `None`: no duplicate discard and no gap detection then), and takes completed packets from the new `pop()` (more than one can complete on one feed); `take_damage()` reports every dropped unit, and `flush()` hands out only an unbounded PES that reached end of stream (#5048). `PesAssembler` is no longer `Clone`. A continuity gap drops the PES in progress and reports it; a bounded PES (`PES_packet_length` non-zero, ISO/IEC 13818-1 §2.4.3.7) completes at its stated length instead of running on to the next `payload_unit_start`, and a bounded unit short at end of stream is dropped and reported (previously `flush()` returned whatever had been buffered).

- `PesAssembler::pop_lost` (under `OnGap::HandOut`) also returns a bounded PES packet that closed short of its stated length — at the next `payload_unit_start` or at `flush` — as received, reported once as its loss like a gap-caught unit; a caller can now salvage a damaged AC-3 / E-AC-3 unit frame by frame (#5053).

### Added

- `StreamId::is_padding_stream`: true for `padding_stream` (0xBE, ISO/IEC 13818-1 Table 2-22), the PES of stuffing bytes that carries no elementary-stream data (§2.4.3.7) (#5037).
- `PesAssembler::with_on_gap(max_unit_size, on_gap)` and `PesAssembler::pop_lost`: under `mpeg_ts::unit::OnGap::HandOut` a PES packet a continuity gap caught is still never handed out by `pop()` and is still reported by `take_damage()`, and its bytes as received up to the gap are handed out by `pop_lost()` so a caller can read what the damaged unit carried; `PesAssembler::new` keeps `OnGap::Discard` (#5048).

---

Published from tag `mpeg-pes-v0.11.1`.
