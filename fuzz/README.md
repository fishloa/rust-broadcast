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
| `sec_rtmp_server_post_hs` | RTMP `ServerSession` after a valid handshake, with `connect`/`createStream`/`publish` then arbitrary chunk bytes; dictionary `fuzz/dictionaries/dict.rtmp` |
| `sec_srt_link`          | SRT HSv5 handshake to `NegotiatedParams`, then `Link` receive (ARQ/TSBPD/DROPREQ) and send/NAK/ACK paths: input records carry a datagram length up to 63 bytes and a monotonic clock step, with optional `send` per record |
| `rtsp2_client`          | `rtsp_runtime::v2::Client`: a script of host calls (connect, close, deadlines, requests in up to three sessions) and server bytes, canned answers or arbitrary ones; the caller's limits hold, each request has exactly one outcome, no password in debug output, and the same events and actions however the bytes are cut |
| `rtsp2_headers`         | every `rtsp_runtime::v2` header (RFC 7826 §18): strict and best-effort reading agree, no control character is written, the written form is a fixed point |
| `rtsp2_router`          | `rtsp_runtime::v2::{Router, Probe}`: arbitrary bytes as the first thing a connection says (any version line, `$` frames, blank lines, bodies, pipelined requests of the other version) or as the answer to the probe; the head cap holds, the chosen version never changes, nothing after a close, and the same transcript or verdict however the bytes are cut |
| `rtsp2_server`          | `rtsp_runtime::v2::Server`: a script of host calls (accept, close, deadlines, answers of every kind, forgotten sessions, media) and client bytes, canned requests or arbitrary ones, over up to three connections; the caller's limits hold, each question is answered or cancelled once, no secret in debug output, and the same events and actions however the bytes are cut |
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
| `mpeg_ts_pcr_timeline`    | `mpeg_ts::pcr::PcrTimeline`: the first two bytes name the PCR PID, the rest are TS packets; PCRs, discontinuities, byte positions up to the end: every queried time before any PCR is `None`, and times answered in stream order never go backwards; no panic |
| `transmux_ll_hls_segmenter` | `transmux::ll_hls::LlHlsSegmenter` as a stage: a scripted track set (video with or without B-frame reordering, audio, both) and sample sequence (decode and composition times, durations including zero and huge, sync flags, flushes, discontinuities, refused announcements and removals) under caller-supplied limits; asserts contiguous segment and part numbers, no empty part, parts inside their segment and never twice, stated durations equal to the anchor clock and, on well-formed reordered streams, to the span the part presents, `INDEPENDENT` equal to the anchor's sync samples, each sample fed and not refused in exactly one segment, in decode order |
| `transmux_segmenters`   | `transmux`'s `Segmenter`, `StreamingTsHlsSegmenter`, `LlSegmenter` and `SmoothSegmenter` (chosen by the script) fed the same scripted streams: segment bytes equal `summary.bytes`, no empty unit or track part, per-track sample counts and bytes equal what the segment holds, contiguous sequence numbers, `Segmenter` durations equal to the anchor clock and presented span, every sample accepted appears exactly once in decode order |
| `subtitle_segment_round_trip` | one EN 300 743 segment (`sync_byte` 0x0F, `segment_length` exact) of each typed kind through its parser: parse → serialize is byte-equal, re-parse is equal and serialization idempotent |
| `subtitle_pixel_string` | EN 300 743 §7.2.5.2 code strings at 2, 4 and 8 bits: `encode_code_string` then `PixelRunIter` recovers the same pixel runs (adjacent runs of one code merged), with no reserved run emitted |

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

Seed corpora live under `fuzz/corpus/<target>/` (gitignored) and are generated, not committed:

```bash
python3 fuzz/seed-corpus.py            # regenerate every corpus
python3 fuzz/seed-corpus.py --stats    # ...and print seeds (public, private, legacy) and bytes per target
python3 fuzz/seed-corpus.py --check    # validate fixtures and the target table; writes nothing
```

`sec_rtmp_server_post_hs` gets a mode byte of 0 or 2 (no scripted commands) and the post-handshake
tail of the RTMP publish capture, so the capture's own `connect`/`createStream`/`publish` and media
are reached; `sec_srt_link` gets a six-byte config header followed by length/step/datagram records
built from SRT data packets and a keepalive fixture, so it starts past the handshake. Both targets
share their entry with crate tests through `fuzz/support/rtmp_post_hs.rs` and
`fuzz/support/srt_link.rs`. The RTMP target uses
`fuzz/dictionaries/dict.rtmp` with its `-dict` argument:
`cargo +nightly fuzz run sec_rtmp_server_post_hs -- -dict=dictionaries/dict.rtmp`.

Every target gets seeds from every fixture of the kind it consumes, public and, when the private
checkout is present (`private/fixtures/`, or `RUST_BROADCAST_PRIVATE`), private. Without it, or
with `SKIP_PRIVATE_FIXTURES=1`, the script says so on stderr and seeds from the public fixtures
only. Nothing private is committed: the corpus directory is ignored and the script only names
private paths.

- `fuzz/seed_targets.py` is the reviewable table: target -> recipes (extractor, argument,
  control-byte prefixes). A target with no recipe is listed in `NO_SEEDS` with its reason, and
  `tools/tests/test_seed_corpus.py` fails when a new target is in neither.
- `fuzz/seed_extract.py` holds the extractors (standard library only, deterministic): TS packets,
  packet runs, CRC-checked reassembled PSI/SI sections, PES packets, elementary-stream heads,
  audio frames and NAL units, descriptor loops, ISOBMFF boxes at any depth, init segments and
  fragments, selector-byte box bodies (the arms are read from the target's own source), EBML
  elements, FLV tags, Program Stream packs and PES, MXF KLV items, playlists and manifests,
  pcap/rtpdump datagrams. Where a faithful parser would be long, the unit is a bounded slice at
  packet, box or sync alignment.
- Bounds: at most `MAX_SEEDS` seeds, `TOTAL_BYTES` per target and `MAX_SEED_BYTES` per seed
  (whole-file targets raise the per-seed cap), spread round-robin over the source files.
- Names come from a content hash, so re-running writes the same files and never grows the corpus;
  generated seeds that are no longer produced are removed.

The nightly fuzz job restores the pinned private fixtures before seeding; the PR smoke job seeds
from the public fixtures.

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
