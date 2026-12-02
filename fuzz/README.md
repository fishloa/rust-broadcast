# cargo-fuzz harness for rust-broadcast

This directory is a standalone cargo workspace (`fuzz/`), excluded from the
parent `rust-broadcast` workspace. It runs under nightly (libFuzzer requires it) and
does **not** affect the parent `cargo build --workspace --locked` gate.

## Prerequisites

```bash
cargo install cargo-fuzz   # one-time: provides `cargo fuzz`
rustup install nightly      # libFuzzer needs nightly rustc
```

## Targets

| Target                  | What it fuzzes |
|-------------------------|---------------|
| `si_table_section`      | `dvb_si::tables::AnyTableSection::parse(data)` |
| `si_descriptor_loop`    | `dvb_si::descriptors::parse_loop(data)` |
| `si_demux`              | `dvb_si::demux::SiDemux::builder().build()`, fed 188-byte chunks |
| `si_text`               | `dvb_si::text::decode(data)` and `DvbText::new(data).decode()` |
| `carousel`              | `dvb_si::carousel::ModuleReassembler` fed DSI/DII/DDB parse attempts |
| `t2mi_pump`             | `dvb_t2mi::pump::T2miPump` (TS and raw modes) |
| `bbframe`               | `dvb_bbframe::header::Bbheader::parse` + `up_iter` + `CarryOverExtractor` |
| `rtsp_headers`          | `rtsp_runtime::{Transport, SessionHeader}` parse + canonical round-trip invariants |
| `roundtrip`             | parse → serialize → re-parse: asserts serialized bytes are idempotent |
| `isobmff_reader`        | `isobmff::Reader` over an arbitrary file image: every step served from the input with small `Limits`, both sample orders and both source kinds; no panic |
| `isobmff_reader_fragmented` | `isobmff::Reader` on a fragmented image, including `seek_to` through the `sidx` and trailing `mfra` paths: every step served from the input with small `Limits`, both sample orders and both source kinds; no panic |
| `isobmff_item_boxes`    | `isobmff` item-layer boxes (`iloc`, `iinf`/`infe`, `pitm`, `iref`, `iprp`/`ipco`/`ipma`, `grpl`, `brnd`, `hdlp`) parse → serialize → re-parse equality, plus every image property and derived body; no panic |
| `isobmff_item_reader`   | `isobmff::item_reader::ItemReader` over an arbitrary image with small `Limits`, every demand served from the input; no panic |
| `isobmff_whole_file`    | whole-file read-write-read: strict `isobmff::Reader` to `Done` with every sample inside the input, rewrite through `isobmff::writer::Writer` (progressive or the same fragment boundaries), read it back, and assert the same track wire facts, sample descriptors and sample bytes |
| `dash_client_live`      | `dash_runtime::client::DashClient` on a dynamic MPD: fixture, damaged or arbitrary MPDs, refreshes swapping in other fixtures, `UTCTiming` answers, host clock calls, time jumps and steered real/damaged/failing segment answers; asserts the request window, monotonic time, no output after a terminal event, bounded bookkeeping |
| `dash_client_static`    | `dash_runtime::client::DashClient`: arbitrary or fixture MPD plus steered, damaged and failing answers completed in arbitrary order; asserts the request window, no output after a terminal event, bounded requests |
| `dash_session`          | `broadcast_client::Session` over a DASH URL end to end: fixture, damaged or arbitrary MPDs (static, dynamic, multi-Period, SegmentList, sidx), refreshes swapping in other fixtures, `UTCTiming` answers, host clock calls with skew, real, damaged and failing answers delivered in 1-byte to whole-body chunks in arbitrary order, redirects, `Retry-After` values, reconnects and variant switches; asserts unique live connection ids, no credentials off the origin, wake times in the future, no sample after a fatal error or the end of the stream, bounded requests, silence after `close()` |
| `transmux_ll_hls_segmenter` | `transmux::ll_hls::LlHlsSegmenter` as a stage: a scripted track set (video with or without B-frame reordering, audio, both) and sample sequence (decode and composition times, durations including zero and huge, sync flags, flushes, discontinuities, refused announcements and removals) under caller-supplied limits; asserts contiguous segment and part numbers, no empty part, parts inside their segment and never twice, stated durations equal to the anchor clock and, on well-formed reordered streams, to the span the part presents, `INDEPENDENT` equal to the anchor's sync samples, each sample fed and not refused in exactly one segment, in decode order |
| `transmux_segmenters`   | `transmux`'s `Segmenter`, `StreamingTsHlsSegmenter`, `LlSegmenter` and `SmoothSegmenter` (chosen by the script) fed the same scripted streams: segment bytes equal `summary.bytes`, no empty unit or track part, per-track sample counts and bytes equal what the segment holds, contiguous sequence numbers, `Segmenter` durations equal to the anchor clock and presented span, every sample accepted appears exactly once in decode order |

## Running

```bash
# From the fuzz/ directory:
cd fuzz

# Run a single target (default: infinite, stop with Ctrl+C):
cargo +nightly fuzz run si_table_section

# Run with a time limit (5 minutes):
cargo +nightly fuzz run si_table_section -- -max_total_time=300

# Run the high-value roundtrip invariant check:
cargo +nightly fuzz run roundtrip -- -max_total_time=600

# Build all targets (compile check, no fuzzing):
cargo +nightly fuzz build
```

## Corpus

Seed corpora live under `fuzz/corpus/<target>/`. They are derived from
real broadcast captures in the workspace fixtures:

- `fixtures/ts/m6-single.ts`
- `fixtures/ts/tnt-5w-12732v-isi6-10s.ts`
- `fixtures/t2mi/colombia-capital-t2mi.ts`
- `fixtures/bbframe/rai-5w-12606v-bbframe.ts`
- `fixtures/bbframe/tnt-5w-12732v-bbframe.ts`

### Re-seeding from fixtures

To add more seeds from a `.ts` fixture, split it into 188-byte packets and drop
them into the target's corpus directory:

```bash
INPUT=../fixtures/ts/m6-single.ts
CORPUS=fuzz/corpus/si_table_section
dd if="$INPUT" bs=188 count=50 2>/dev/null | split -b 188 - "$CORPUS/m6_"
```

Fuzzing also grows the corpus automatically — `cargo fuzz` persists
interesting inputs for future runs.

## Crash workflow

If a target crashes (panic, OOM, assert failure):

```bash
# 1. Reproduce with the crashing input:
cargo +nightly fuzz run <target> fuzz/artifacts/<target>/<crash-file>

# 2. Minimise the crashing input:
cargo +nightly fuzz fmt -- <target> <crash-file>
cargo +nightly fuzz tmin <target> fuzz/artifacts/<target>/<crash-file>

# 3. Turn the minimised repro into a unit test in the owning crate.
#    Example: dvb-si/src/tables/pat.rs or a new test fixture file.

# 4. File a GitHub issue with the repro. Do NOT fix the crate in this harness.
```

## Notes

- This harness is a **crash oracle**, not a bug-fix delivery mechanism.
  If a target panics, report it — do **not** touch `../dvb-*/src/`.
- `cargo build --workspace --locked` from the repository root must remain
  unaffected (the `fuzz/` directory is excluded from the workspace).
- `libfuzzer-sys` requires nightly Rust, but the parent workspace stays on
  stable 1.95.0 MSRV. Use `cargo +nightly fuzz ...` for fuzzing only.
