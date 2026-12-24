# Test fixtures

## The rule

Every fixture lives at `<tier>/<topic>/[<set>/]<file>`, where `<tier>` is `fixtures/`
(public, redistributable) or `private/fixtures/` (the private submodule). File and
directory names are kebab-case, except inside upstream packages and test suites
whose own names are kept. No path contains a crate name: a fixture is filed by what
it is, never by which crate reads it.

## Topics

The only directories permitted directly under either tier (the guard
`workspace-guards/tests/guards/fixtures_one_home.rs` holds the list in `TOPIC_DIRS`):

| Topic | What belongs there |
|---|---|
| `ts` | MPEG-2 transport streams and TS-level oracles |
| `ps` | MPEG-2 program streams |
| `pes` | Bare PES packets |
| `mp4` | ISO BMFF files: progressive, fragmented, CMAF, LL-CMAF |
| `heif` | HEIF still images and image collections (ISO/IEC 23008-12) |
| `avif` | AVIF still images, grids, alpha and HDR (AV1 Image File Format) |
| `j2k` | JPEG 2000 in HEIF and ISOBMFF items and sequences (ITU-T T.815) |
| `jxl` | JPEG XL container files (ISO/IEC 18181-2) |
| `camm` | Camera Motion Metadata (CAMM) tracks |
| `mkv` | Matroska and WebM |
| `flv` | FLV files |
| `mxf` | MXF files |
| `hls` | M3U8 playlists and HLS segment sets |
| `dash` | MPDs and DASH segment sets |
| `smooth` | Smooth Streaming manifests and fragments |
| `si` | DVB/ATSC service information sections, tables, descriptors |
| `text` | Broadcast text code tables and expected-string oracles (e.g. EN 300 468 Annex A / ISO 6937) |
| `scte35` | SCTE 35 splice data and SCTE 214 carriage |
| `simulcrypt` | DVB SimulCrypt messages |
| `mabr` | DVB multicast ABR configuration |
| `atsc3` | ATSC 3.0 ROUTE captures |
| `cpix` | CPIX key-exchange documents |
| `rtp` | RTP/RTCP packets and captures |
| `rtsp` | RTSP session transcripts |
| `rtmp` | RTMP sessions |
| `srt` | SRT packets and handshakes |
| `rist` | RIST packets |
| `webrtc` | WHIP/WHEP, SDP, STUN, SRTP vectors |
| `flute` | FLUTE/ALC/NORM objects |
| `ule` | ULE SNDUs |
| `t2mi` | T2-MI streams |
| `bbframe` | DVB-S2/T2 BBFrame streams |
| `http` | Recorded HTTP exchanges and live-channel captures |
| `audio` | Elementary audio and loudness material |
| `video` | Elementary video and HDR/Dolby Vision material |
| `captions` | CEA-608/708 caption data |
| `subtitles` | Teletext, DVB, TTML, WebVTT, SRT subtitle material |
| `crypto` | Encryption material: SAMPLE-AES, CSA, keys |
| `misb` | MISB Local Set KLV packets: ST 0601 UAS Datalink and its nested sets |
| `tls` | Certificates and keys |
| `logs` | Recorded traces and measurement logs |
| `suites` | Third-party test suites kept under their own names |
| `candidates` | Material not yet wired to a test or awaiting a licence decision |
| `golden` | Expected outputs, as `golden/<topic>/<file>` |

## Three tiers

- `fixtures/` is public: captures and generated vectors that may be redistributed.
- `private/fixtures/` is the private submodule (`private/`): captures that are not
  redistributable, have an unclear licence, or were captured live. Tests skip loudly
  when `private/` is not checked out; with `REQUIRE_PRIVATE_FIXTURES=1` a missing
  private fixture is a hard failure.
- `third_party/mpeg-ff-conformance` is MPEG's file-format conformance suite
  (`MPEGGroup/FileFormatConformance`, Clear BSD), a read-only submodule pinned to
  one commit whose media is fetched with Git LFS and used in place: none of it is
  copied into `fixtures/` or `private/fixtures/`, and nothing is ever committed
  inside it. `test_fixtures::conformance(who)` returns its root, or skips loudly
  when it is not checked out (or is still an LFS pointer: run
  `git -C third_party/mpeg-ff-conformance lfs pull`); with
  `REQUIRE_MPEG_CONFORMANCE=1` (set in CI) its absence is a hard failure, and
  `MPEG_FF_CONFORMANCE` points at a checkout elsewhere. The six Fraunhofer HHI
  VVC files (CC BY-NC-ND) are excluded from every test by path. See
  `third_party/README.md`.

## Loading

Tests read fixtures only through `test_fixtures` (`read`, `read_to_string`, `path`,
`require`, `private`, `tsduck`, `corpus`) with the path relative to the tier, for
example `test_fixtures::read("ts/h264-aac.ts")`. They never hand-build paths and
never `include_bytes!`/`include_str!` a fixture.

## Which TS fixture is lossless

`fixtures/ts/lossless-synthetic.ts` is the primary TS fixture for new tests: a synthetic,
lossless programme (H.264 with B-frames, AAC, AC-3 and E-AC-3) with no continuity error on
any PID. `fixtures/ts/m6-single.ts` and the other live captures are lossy (`m6-single.ts` lost
about 80% of its E-AC-3 packets before it was committed) and are kept for the damage paths:
what a demuxer does with a unit that lost packets (`UnitLossPolicy`). A test that wants
a clean stream uses the lossless fixture; a test that wants damage names the lossy capture
and states which policy it runs under.

## Fuzz seeds

`fuzz/seed-corpus.py` builds every fuzz target's seed corpus from the fixtures: the public
`fixtures/` always, and the private checkout (`private/fixtures/`, or the directory named by
`RUST_BROADCAST_PRIVATE`) when it is present. `SKIP_PRIVATE_FIXTURES=1` or a missing checkout
skips the private tier loudly, as for the tests. The seeds are cut at the unit each target
parses (a TS packet, a reassembled section, a PES, a box, an init segment, a fragment, a
playlist, an RTP packet, ...) by the extractors in `fuzz/seed_extract.py`, chosen per target by
the table in `fuzz/seed_targets.py`. They land in `fuzz/corpus/`, which is gitignored, so
nothing derived from a private capture is ever committed; the seeds are named
`pub-<kind>-<hash>` and `prv-<kind>-<hash>`. Details: `fuzz/README.md`.

## PROVENANCE.md

Every fixture is covered by the nearest enclosing `PROVENANCE.md` (its set, its
topic, or the tier root), which states where the files came from, how they were made
and under what licence. README, GENERATE, MANIFEST and ORACLES notes are folded into it. `LICENSE`,
`ATTRIBUTION.txt` and `SHA256SUMS` files sit beside the data they cover.

## Goldens

Expected outputs live at `fixtures/golden/<topic>/<file>`, filed by what the output
is (an MPD under `golden/dash/`, an SDP under `golden/rtp/`), never by crate. Tests and
any bless/update mode read and write them through
`test_fixtures::path("golden/<topic>/<file>")`, never a hand-built path. A golden is
changed only by a deliberate, reviewed diff, never re-blessed to make a test pass. No
tracked file may match `*/tests/golden/*`.

## Scratch files

A test, bench, example run or tool that needs a file or directory it writes gets it
from `test_fixtures::process::scratch_dir(tag)` (a directory) or `scratch_file(tag,
name)` (one file path), never from `std::env::temp_dir()`, a `/tmp` path, `tempfile`,
`CARGO_TARGET_TMPDIR` or a path under `target/`. Both return a guard whose `Drop` removes
the tree, so scratch goes when the test ends, including when it panics. The name carries
the process id and a per-call counter, so parallel tests and parallel nextest processes
never collide.

- **Root.** `RUST_BROADCAST_SCRATCH`, when set and non-empty, names the root; otherwise
  the root is `std::env::temp_dir()`, which honours `TMPDIR` on Unix and `TMP`/`TEMP` on
  Windows. `tools/run-oracles.sh`, `tools/run-examples.sh` and the Python tool tests
  (`tools/tests/conftest.py`) read the same variable, then `TMPDIR`.
- **Debugging.** `RUST_BROADCAST_KEEP_SCRATCH=1` keeps the directory and prints its path
  to stderr when the guard drops. `tools/run-oracles.sh` keeps its log directory and
  prints it on failure, and removes it on success.
- **A long-lived child.** A test that hands the path to a process that outlives a
  statement (a server, a packager, a media server) declares that child's `KillOnDrop`
  after the guard (locals drop in reverse order) or, in a struct, before it (fields drop
  in declaration order), so the child is dead before the tree is removed.
- **Python.** Use pytest's `tmp_path`; `tools/tests/pytest.ini` removes the directory of
  every passing test.
- **Examples** take an output path argument or write under a guard that is removed when
  they end.

The `scratch` family of `workspace-guards` fails on any of the banned forms in every
member's `src/`, `tests/`, `benches/` and `examples/` and in `demo/`, `fuzz/` and
`tools/differential-sweep/`; the one allowed site is `test-fixtures/src/scratch.rs`.

## External tools

An external tool a test runs (`ffmpeg`, `ffprobe`, `mediamtx`, `srt-live-transmit`) is
started only through `test_fixtures::process`: `output_bounded` for a one-shot run,
`spawn_group` for a process that outlives a statement, and `spawn_tied_to_parent` for a
server tied to stdin. Each puts the tool in its own process group, so a kill (including
`KillOnDrop::drop`) reaches shell grandchildren, and arms a parent-death watchdog:
`PR_SET_PDEATHSIG(SIGKILL)` on Linux, and on macOS a watcher process that kills every
still-live group when the test process's pipe closes - so nextest's SIGKILL on a timeout
leaves nothing behind (#4874). The `oracle_tool_runner` guard in `workspace-guards`
fails on any other spawn of those tools.
