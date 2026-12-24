#!/usr/bin/env python3
"""Regenerate fuzz seed corpora from the repository's tracked fixtures.

`fuzz/corpus/` is gitignored (see `fuzz/.gitignore`), so seeds cannot simply be
committed. This script rebuilds them from fixtures that *are* tracked, which
keeps the generator under review while the generated blobs stay out of git.

Why this exists at all, for `container_probe`: that crate's whole job is
recognising real file headers, and libFuzzer starting from an empty corpus will
essentially never synthesise a valid MXF partition-pack key, an EBML magic
sequence, or a self-consistent ADTS frame-length chain. Without seeds the smoke
run explores the "nothing matched" path and little else -- it exercises the
crate's exits, not its logic. Seeding with real fixture heads puts the fuzzer
inside each prober's decision tree, where the interesting arithmetic lives (the
VINT width shift, the ISOBMFF largesize walk, the BER length decode).

The head sizes straddle the decision boundaries the probers actually branch on:
below every header minimum, one byte short of a full key, mid-chain (the
`Insufficient` path), and past the strong-lattice threshold.

Beyond the hand-built seeds above, every target also gets seeds cut out of every public
fixture and, when the private checkout is present, every private one, at the unit the target
parses: see `seed_targets.py` (the target -> extractor table) and `seed_extract.py`. The
generated seeds are named `pub-<kind>-<hash>` / `prv-<kind>-<hash>` and the private ones never
enter git (the corpus directory is ignored).

Usage:
    python3 fuzz/seed-corpus.py            # regenerate every corpus
    python3 fuzz/seed-corpus.py --check    # validate sources and the table, write nothing
    python3 fuzz/seed-corpus.py --stats    # regenerate, then print seeds and bytes per target
    python3 fuzz/seed-corpus.py --out DIR  # write the corpora under DIR instead of fuzz/corpus

Idempotent: writes the same names and bytes every run, so re-running never
grows the corpus. Fixtures absent from a shallow/public clone are skipped with a
warning rather than failing, so this stays a no-op where the files do not exist.
"""

from __future__ import annotations

import argparse
import os
import pathlib
import struct
import sys

REPO = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import seed_extract  # noqa: E402
import seed_targets  # noqa: E402

CORPUS_ROOT = REPO / "fuzz" / "corpus"
PRIVATE_ENV = "RUST_BROADCAST_PRIVATE"
SKIP_PRIVATE_ENV = "SKIP_PRIVATE_FIXTURES"
ORIGIN_PUBLIC = "pub"
ORIGIN_PRIVATE = "prv"

# Sizes are chosen per boundary, not as round numbers:
#   3    - shorter than every prober's header minimum (the Insufficient floor)
#   15   - one byte short of the 16-byte MXF key / ASF GUID
#   64   - a header decodes but no frame chain reaches its threshold
#   512  - a TS lattice clears 188*2 but not the 8-sync strong threshold
#   4096 - past every strong threshold and the default probe budget's working set
HEAD_SIZES = (3, 15, 64, 512, 4096)

CORPORA: dict[str, tuple[str, ...]] = {
    "container_probe": (
        "fixtures/ts/h264-aac.ts",
        "fixtures/mp4/h264-high.mp4",
        "fixtures/mp4/cmaf/av-frag.mp4",
        "fixtures/mkv/h264-aac.mkv",
        "fixtures/mxf/op1a-mpeg2-pcm.mxf",
        "fixtures/ps/h264-ac3.ps",
        "fixtures/flv/av.flv",
        "fixtures/audio/pcm-s16le.wav",
        "fixtures/audio/opus.ogg",
        "fixtures/candidates/video.asf",
        "fixtures/audio/aac.adts",
        "fixtures/audio/audio.mp3",
        "fixtures/candidates/h264.annexb",
    ),
}


# Whole-file seeds (an MPD is XML: a head is just a truncated document). `dash_address` decodes
# its bytes as numbers, so the same MPDs only seed the neighbourhood of "mostly zero"; its own
# structure comes from libFuzzer's mutations.
WHOLE_FILE_GLOBS: dict[str, tuple[str, ...]] = {
    "broadcast_dash_round_trip": (
        "fixtures/dash/**/*.mpd",
        "fixtures/golden/dash/*.mpd",
    ),
    "dash_mpd_parse": (
        "fixtures/dash/**/*.mpd",
        "fixtures/golden/dash/*.mpd",
        "fixtures/golden/dash/dash-mpd*.golden",
        "fixtures/golden/dash/ll-dash-mpd.golden",
    ),
    "dash_address": ("fixtures/dash/**/*.mpd",),
    "srt_packet": ("fixtures/srt/*.bin",),
    "simulcrypt_message": ("fixtures/simulcrypt/*.bin",),
    "vbi_data_field": ("fixtures/subtitles/vbi-data-field.bin",),
    "emsg": ("fixtures/scte35/*emsg*.bin",),
    "timed_metadata_convert": ("fixtures/scte35/*emsg*.bin", "fixtures/hls/handbuilt/daterange*.m3u8"),
    "transmux_webm_demux": ("fixtures/mkv/*.webm", "fixtures/mkv/*.mkv"),
    "isobmff_reader": ("fixtures/mp4/**/*.mp4", "fixtures/mp4/**/*.m4a"),
    "isobmff_reader_fragmented": ("fixtures/mp4/**/*.mp4", "fixtures/dash/**/*.m4s", "fixtures/hls/cmaf-fmp4/*.m4s"),
    # The whole-file target reads, rewrites and compares: a real file image is
    # what puts it inside the plan/writer paths at all.
    # The damage target takes a whole file and damages it itself, so the real
    # progressive, fragmented and still-image images are its seeds.
    "isobmff_damage": (
        "fixtures/mp4/progressive/*.mp4",
        "fixtures/mp4/h264-aac-frag.mp4",
        "fixtures/mp4/cmaf/*.mp4",
        "fixtures/avif/*.avif",
        "fixtures/heif/*.heic",
    ),
    "isobmff_whole_file": (
        "fixtures/mp4/progressive/*.mp4",
        "fixtures/mp4/frag/*.frag.mp4",
        "fixtures/mp4/cmaf/*.mp4",
    ),
    "broadcast_bitstream_avc_slice_header_len": (
        "fixtures/candidates/h264.annexb",
        "fixtures/mp4/avc-slice-headers/*.annexb",
    ),
    "broadcast_bitstream_hevc_slice_header_len": ("fixtures/mp4/hevc-slice-headers/*.h265",),
    "hls_client_feed": ("fixtures/hls/handbuilt/*.m3u8", "fixtures/hls/*.m3u8"),
    "rtmp_flv_tags": ("fixtures/flv/*.flv",),
}


# These targets take a mode byte before the file bytes: even selects strict,
# odd selects permissive. Seed both policies so neither is reached only by
# mutation.
MODE_PREFIXED = frozenset({"isobmff_reader", "isobmff_reader_fragmented"})


def seed_whole(target: str, patterns: tuple[str, ...], check_only: bool) -> int:
    out = CORPUS_ROOT / target
    files = sorted({p for pat in patterns for p in REPO.glob(pat)})
    if check_only:
        return len(files)
    out.mkdir(parents=True, exist_ok=True)
    for path in files:
        name = "_".join(path.relative_to(REPO).parts)
        data = path.read_bytes()
        if target in MODE_PREFIXED:
            (out / f"strict_{name}").write_bytes(bytes([0]) + data)
            (out / f"permissive_{name}").write_bytes(bytes([1]) + data)
        else:
            (out / name).write_bytes(data)
    return len(files)


# `broadcast_client` takes no file bytes: its input is an 8-byte Config header (two bits per knob
# selecting a row of each knob table, 0xAA = the documented defaults) followed by 32-byte steering
# chunks. The TS payloads are compiled into the target (four real fixtures plus a PMT-flipped
# copy, source index 4), so the seeds are scripted scenarios over those, not fixture heads.
CHUNK = 32
DEFAULT_HEADER = bytes([0xAA] * 8)
EXTREME_HEADER = bytes(8)
# b2 doubles as the clock selector (b2 % 24: 0 jumps 20 s, 4..23 advance one step) and, for the
# player arm, as its action selector (b2 % 5).
CLOCK_JUMP = 0
CLOCK_STEP = 4
PLAYER_POSITION = 5
PLAYER_RENDERED = 7
SERVE = 0
RECONNECT = 4
PLAYER = 10
IDLE = 9
RTSP_PUMP = 0
RTSP_FRAMES = 2
RTSP_RUN = 8
IDS_REAL = 0b0000011
IDS_WITH_UNKNOWN = 0b1100011
IDS_ONLY_UNKNOWN = 0b1100000
SOURCES = 5
PMT_FLIP_SOURCE = 4


def step(pick: int, b1: int = 0, b2: int = CLOCK_STEP, b3: int = 0, b4: int = 0, b6: int = 0) -> bytes:
    chunk = bytearray(CHUNK)
    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[6] = pick, b1, b2, b3, b4, b6
    return bytes(chunk)


def script(header: bytes, *steps: bytes) -> bytes:
    return header + b"".join(steps)


def scenarios() -> dict[str, bytes]:
    serve_each = [
        piece
        for src in range(SOURCES)
        for piece in (step(IDLE, b2=CLOCK_JUMP), step(SERVE, b6=src))
    ]
    reconnect_other = [
        piece
        for src in range(SOURCES)
        for piece in (step(SERVE, b6=src), step(RECONNECT), step(IDLE, b2=CLOCK_JUMP))
    ]
    pmt_flip = [
        step(SERVE, b6=PMT_FLIP_SOURCE),
        step(PLAYER, b2=PLAYER_RENDERED, b3=IDS_REAL),
        step(PLAYER, b2=PLAYER_POSITION, b3=1, b4=8),
        step(PLAYER, b2=PLAYER_POSITION, b3=1, b4=64),
    ]
    unknown_ids = [
        step(SERVE, b6=0),
        step(PLAYER, b2=PLAYER_RENDERED, b3=IDS_ONLY_UNKNOWN),
        step(PLAYER, b2=PLAYER_RENDERED, b3=IDS_WITH_UNKNOWN),
        step(PLAYER, b2=PLAYER_POSITION, b3=1, b4=32),
        step(IDLE, b2=CLOCK_JUMP),
        step(SERVE, b6=1),
    ]
    rtsp = [
        step(RTSP_PUMP),
        step(RTSP_PUMP),
        *[step(RTSP_FRAMES, b1=n) for n in range(24)],
        step(RTSP_RUN, b1=16),
        step(PLAYER, b2=PLAYER_RENDERED, b3=IDS_WITH_UNKNOWN),
    ]
    return {
        "serve_each_fixture": script(DEFAULT_HEADER, *serve_each),
        "serve_each_fixture_extreme_config": script(EXTREME_HEADER, *serve_each),
        "reconnect_to_other_stream": script(DEFAULT_HEADER, *reconnect_other),
        "pmt_flip_explicit_declaration": script(DEFAULT_HEADER, *pmt_flip),
        "unknown_rendered_ids": script(DEFAULT_HEADER, *unknown_ids),
        "rtsp_play_and_packet_runs": script(DEFAULT_HEADER, *rtsp),
    }


def seed_scripts(target: str, check_only: bool) -> int:
    if check_only:
        return 0
    out = CORPUS_ROOT / target
    out.mkdir(parents=True, exist_ok=True)
    blobs = scenarios()
    for name, blob in blobs.items():
        (out / f"scenario_{name}").write_bytes(blob)
    return len(blobs)


# `dash_client_static`: 4-byte header (b0: window-1 in bits 0-1, failure cap row in bits 2-3, bit 4
# pins the origin; b1: 0 = the fuzz bytes are the MPD, 1..=2 = the compiled-in fixture MPD; b2/b3:
# length of an arbitrary MPD) then 2-byte steering chunks (mode, pick). Mode 0..=4 answers with the
# real file, 5 truncates it, 6 flips a byte, 7 sends arbitrary bytes, 8..=11 fail.
DASH_CLIENT_FIXTURE_MPDS = (1, 2)
DASH_CLIENT_STEPS = 48


def dash_client_scenarios() -> dict[str, bytes]:
    out: dict[str, bytes] = {}
    for sel in DASH_CLIENT_FIXTURE_MPDS:
        for window in (0, 3):
            header = bytes([window, sel, 0, 0])
            clean = b"".join(bytes([0, n % 7]) for n in range(DASH_CLIENT_STEPS))
            out[f"mpd{sel}_window{window + 1}_clean"] = header + clean
            damaged = b"".join(bytes([n % 12, n * 5 % 256]) for n in range(DASH_CLIENT_STEPS))
            out[f"mpd{sel}_window{window + 1}_damaged"] = header + damaged
            flaky = b"".join(bytes([9 if n % 5 == 2 else 0, 0]) for n in range(DASH_CLIENT_STEPS))
            out[f"mpd{sel}_window{window + 1}_flaky"] = bytes([window | 0b1000, sel, 0, 0]) + flaky
    return out


TS_FIX_MODES = 4
TS_FIX_PACKETS = 64
TS_PACKET = 188


def seed_ts_fix(check_only: bool) -> int:
    source = REPO / "fixtures/ts/h264-aac.ts"
    if check_only or not source.exists():
        return 0
    stream = source.read_bytes()[: TS_PACKET * TS_FIX_PACKETS]
    out = CORPUS_ROOT / "ts_fix"
    out.mkdir(parents=True, exist_ok=True)
    for mode in range(TS_FIX_MODES):
        (out / f"h264-aac_mode{mode}").write_bytes(bytes([mode]) + stream)
    return TS_FIX_MODES


# `dvr_playlist`: one selector byte (bit 0: 0 = fMP4, 1 = TS; bits 1-7: the period number) then
# the playlist bytes. The container and period must match the playlist's own marker line, so
# without a seed the fuzzer has to synthesise a whole `#EXTM3U` header and marker before any
# parse succeeds, and a hard-coded container would leave the TS arm unreachable. Both seeds are
# period 4 of the writer's golden: the TS arm is that same period with the TS marker and URI and
# no `EXT-X-MAP`, which is what the TS container writes.
DVR_PLAYLIST_GOLDEN = "fixtures/golden/dvr-runtime/p4.m3u8"
DVR_PLAYLIST_PERIOD = 4


def seed_dvr_playlist(check_only: bool) -> tuple[int, list[str]]:
    source = REPO / DVR_PLAYLIST_GOLDEN
    if not source.exists():
        return 0, [DVR_PLAYLIST_GOLDEN]
    if check_only:
        return 0, []
    text = source.read_text()
    selector = DVR_PLAYLIST_PERIOD << 1
    ts_text = "".join(
        line for line in text.splitlines(keepends=True) if not line.startswith("#EXT-X-MAP:")
    )
    ts_text = ts_text.replace("CONTAINER=FMP4", "CONTAINER=TS").replace("p4.m4s", "p4.ts")
    out = CORPUS_ROOT / "dvr_playlist"
    out.mkdir(parents=True, exist_ok=True)
    seeds = {
        "p4_fmp4": bytes([selector]) + text.encode(),
        "p4_ts": bytes([selector | 1]) + ts_text.encode(),
    }
    # A keyed period with every typed-tag shape: the parse→render→re-parse
    # regression of issue #4214, so a fresh corpus starts from it.
    typed = (REPO / "fixtures" / "hls" / "handbuilt" / "dvr-runtime-typed-tags.m3u8")
    if typed.exists():
        seeds["typed_tags"] = bytes([selector]) + typed.read_bytes()
    for name, blob in seeds.items():
        (out / name).write_bytes(blob)
    return len(seeds), []


def seed_dash_client(check_only: bool) -> int:
    if check_only:
        return 0
    out = CORPUS_ROOT / "dash_client_static"
    out.mkdir(parents=True, exist_ok=True)
    blobs = dash_client_scenarios()
    for name, blob in blobs.items():
        (out / f"scenario_{name}").write_bytes(blob)
    return len(blobs)


# `dash_client_live`: 6-byte header (b0: window-1 in bits 0-1, failure cap row in bits 2-3, bit 4
# PreferHost, bit 5 pins the origin, bit 6 applies availabilityTimeOffset; b1: 0 = the fuzz bytes
# are the MPD, 1..=6 = a compiled-in live MPD; b2/b3: length of an arbitrary MPD; b4: resync period
# row in bits 0-1 and early-grace row in bits 2-3; b5: host clock mode, 0 none, 1 exact, 2 +7 s,
# 3 -90 s) then 3-byte steering chunks (mode, pick, jump). Modes 0..=7 answer with the real file,
# 8 truncates, 9 flips a byte, 10 sends arbitrary bytes, 11..=16 and 19 fail, 17 is a 304, 18
# swaps in another MPD; jump 0 advances to the client's own next wake.
DASH_LIVE_FIXTURE_MPDS = (1, 2, 3, 4, 5, 6)
DASH_LIVE_STEPS = 64


def dash_client_live_scenarios() -> dict[str, bytes]:
    out: dict[str, bytes] = {}
    for sel in DASH_LIVE_FIXTURE_MPDS:
        for host in (0, 1):
            header = bytes([3, sel, 0, 0, 0, host])
            clean = b"".join(bytes([0, n % 7, 7 if n % 2 else 1]) for n in range(DASH_LIVE_STEPS))
            out[f"live{sel}_host{host}_clean"] = header + clean
            damaged = b"".join(
                bytes([n % 20, n * 5 % 256, n % 7]) for n in range(DASH_LIVE_STEPS)
            )
            out[f"live{sel}_host{host}_damaged"] = header + damaged
            refresh = b"".join(
                bytes([18 if n % 4 == 1 else 0, n % 6, 7]) for n in range(DASH_LIVE_STEPS)
            )
            out[f"live{sel}_host{host}_refresh"] = bytes([3, sel, 0, 0, 0, host]) + refresh
    return out


def seed_dash_client_live(check_only: bool) -> int:
    if check_only:
        return 0
    out = CORPUS_ROOT / "dash_client_live"
    out.mkdir(parents=True, exist_ok=True)
    blobs = dash_client_live_scenarios()
    for name, blob in blobs.items():
        (out / f"scenario_{name}").write_bytes(blob)
    return len(blobs)


# `dash_sequence`: structured bytes (see the target). The seed routes to a timeline
# (seconds 6, timescale 100, $Number$_$SubNumber$), to its Pattern-chain shape with
# 118 * 255 + 3 = 30 093 Patterns, each P@ssp-referencing the previous (refused nesting;
# under the harness limits of 100 000 elements and 4 MiB), and to a segment
# bound of 2^20 so the chain is laid out rather than stopped by the bound.
DASH_SEQUENCE_PATTERN_CHAIN = bytes([2, 6, 2, 100, 0, 0, 1, 0, 7, 255, 1, 0, 0, 0, 0, 0, 0x10, 0, 0])


def seed_dash_sequence(check_only: bool) -> int:
    if check_only:
        return 0
    out = CORPUS_ROOT / "dash_sequence"
    out.mkdir(parents=True, exist_ok=True)
    (out / "scenario_pattern_chain").write_bytes(DASH_SEQUENCE_PATTERN_CHAIN)
    return 1


# `dash_session`: 8-byte header (b0: 0 = the fuzz bytes are the MPD, 1..=10 = a compiled-in MPD:
# four live, two livesim2 pairs, then the static ffmpeg, multi-Period, SegmentList and sidx
# presentations; b1/b2: length of an arbitrary MPD; b3: window row in bits 0-1, failure cap row in
# bits 2-3, bit 4 PreferHost, bit 5 pins the origin, bit 6 applies availabilityTimeOffset; b4:
# resync row, early-grace row, refresh-floor row; b5: host clock mode; b6: timeout rows and the
# manifest-size row; b7 bit 0: credentials) then 4-byte steering chunks (mode, aux, jump, pick).
# Modes 0..=7 answer with the real file, 8 truncates, 9 flips a byte, 10 sends arbitrary bytes,
# 11..=14 are 404/410/425/503, 15 a reset, 16 a reset mid-body, 17 a 304, 18 swaps the MPD, 19 a
# redirect, 20 a 405; aux bits 2-3 pick the delivery chunk size; jump 0 advances to the session's
# own next wake; pick 0..=2 are host calls (variant, audio, reconnect).
DASH_SESSION_MPDS = tuple(range(1, 11))
DASH_SESSION_STEPS = 96
DASH_SESSION_KNOBS = 0b0000_0011
DASH_SESSION_TIMEOUTS = 0x1A


def dash_session_scenarios() -> dict[str, bytes]:
    out: dict[str, bytes] = {}
    for sel in DASH_SESSION_MPDS:
        for host in (0, 1, 2):
            header = bytes([sel, 0, 0, DASH_SESSION_KNOBS, 0, host, DASH_SESSION_TIMEOUTS, 0])
            clean = b"".join(
                bytes([0, (n * 4) % 252, 7 if n % 2 else 1, 255 if n % 11 else 0])
                for n in range(DASH_SESSION_STEPS)
            )
            out[f"mpd{sel}_host{host}_clean"] = header + clean
            damaged = b"".join(
                bytes([n % 21, n * 5 % 256, n % 7, n % 16]) for n in range(DASH_SESSION_STEPS)
            )
            out[f"mpd{sel}_host{host}_damaged"] = header + damaged
            refresh = b"".join(
                bytes([18 if n % 4 == 1 else (19 if n % 9 == 4 else 0), n % 6, 7, n % 16])
                for n in range(DASH_SESSION_STEPS)
            )
            out[f"mpd{sel}_host{host}_refresh"] = header + refresh
            early = b"".join(
                bytes([13 if n % 3 == 0 else 0, n % 5, 1 if n % 2 else 7, 255])
                for n in range(DASH_SESSION_STEPS)
            )
            out[f"mpd{sel}_host{host}_early"] = header + early
    return out


def seed_dash_session(check_only: bool) -> int:
    if check_only:
        return 0
    out = CORPUS_ROOT / "dash_session"
    out.mkdir(parents=True, exist_ok=True)
    blobs = dash_session_scenarios()
    for name, blob in blobs.items():
        (out / f"scenario_{name}").write_bytes(blob)
    return len(blobs)


# `rtsp2_client`: flags, then pairs of an operation and an argument byte, as `Run::step` reads them.
# An answer (11) takes its number from the high half of the argument.
def rtsp2_client_scenarios() -> dict[str, bytes]:
    connect, close, deadline, open_, setup, play, pause, teardown = range(8)
    answer, frame = 11, 13
    started = [
        *(connect, 0, open_, 0, setup, 0x10, setup, 0x20, play, 0x00),
        *(answer, 0x00, answer, 0x11, answer, 0x22),
    ]
    rtp = [frame, 8, 0x24, 0, 0, 4, 0x80, 96, 0, 1]
    scripts = {
        "pipelined_play_and_teardown": [
            0, *started, *rtp, deadline, 0, answer, 0x33, pause, 0, answer, 0x42, teardown, 0,
            answer, 0x53,
        ],
        "sequential": [
            0, connect, 0, open_, 1, setup, 0x10, answer, 0x00, setup, 0x20, answer, 0x11,
        ],
        "reconnect": [0, *started, close, 0, connect, 0, answer, 0x03, play, 0, answer, 0x12],
        "digest": [0x31, connect, 0, open_, 0, setup, 0x10, answer, 0x07, answer, 0x10],
        "basic_over_tls": [0x21, connect, 1, open_, 0, setup, 0x10, answer, 0x08, answer, 0x10],
        "keep_alive_refused": [0, *started, deadline, 0, answer, 0x3A, answer, 0x43],
        "redirected": [0, *started, pause, 0, answer, 0x36],
        "unresponsive": [0, *started, play, 0, deadline, 255, deadline, 255, deadline, 255],
    }
    return {name: bytes(script) for name, script in scripts.items()}


def seed_rtsp2_client(check_only: bool) -> int:
    if check_only:
        return 0
    out = CORPUS_ROOT / "rtsp2_client"
    out.mkdir(parents=True, exist_ok=True)
    scenarios = rtsp2_client_scenarios()
    for name, blob in scenarios.items():
        (out / f"scenario_{name}").write_bytes(blob)
    return len(scenarios)


# `rtsp2_headers`: a selector byte (the header, in the order of the target's `pick!` table) then one
# RTSP 2.0 header value.
RTSP2_HEADER_VALUES: tuple[tuple[str, ...], ...] = (
    ("npt, smpte-25, clock, x-frames",),
    ("42",),
    ("close, x-option",),
    ("Tue, 04 Mar 2025 09:08:07 +0000", "4 mar 2025 09:08 GMT (note)"),
    (
        'Random-Access=1.5, Dynamic, Time-Limited=20250304T090807.5Z, Scales="-2, 0.5:4", x-a="b, c"',
        "No-Seeking, Time-Progressing, Time-Duration=0.0",
    ),
    ("npt=1-2.5, clock=20250304T090807Z-, smpte-25=1:2:3:4.05-1:2:4",),
    ("media-properties-update",),
    ("1234",),
    ("proxy-a, proxy-b",),
    ('cseq=7 status=404 reason="not here"',),
    ("play.basic, setup.rtp.rtcp.mux",),
    ("Tue, 04 Mar 2025 09:08:07 GMT", "30"),
    ("-2.5",),
    ("First-Prior",),
    ("abcDEF$-_.+09;timeout=90",),
    ("0.5 - 2.5",),
    ("play.scale, x-tag",),
    ('Server-Admin;time=20250304T090807Z;user-msg="back \\"soon\\"";x=[::1]',),
    ("npt=1:02:03.4-now", "smpte=1:02:03:04.05-", "clock=-20250304T090807Z", 'bytes="a":1-2'),
    ("12.345 0.5",),
    (
        'RTP/AVP/UDP;unicast;dest_addr=":7000"/":7001";src_addr="[::1]:7002"/"a.example:7003";'
        'ssrc=0000000A/0000000B;mode="PLAY"',
        "RTP/AVP/TCP;unicast;interleaved=2-3;client_port=1-2",
    ),
    ("play.speed",),
    (
        'url="rtsp://h/a" ssrc=0000000A:seq=1;rtptime=2 ssrc=0000000B:seq=3, url="b" ssrc=0000000C:x="y"',
    ),
    (
        'RTP/AVPF;multicast;dest_addr="233.252.0.1:7000";ttl=3;layers=2;RTCP-mux, '
        "RTP/SAVP;unicast;MIKEY=AAAA, RTP/AVP/TCP;unicast;interleaved=0-1",
    ),
)


def seed_rtsp2_headers(check_only: bool) -> int:
    if check_only:
        return 0
    out = CORPUS_ROOT / "rtsp2_headers"
    out.mkdir(parents=True, exist_ok=True)
    count = 0
    for selector, values in enumerate(RTSP2_HEADER_VALUES):
        for index, value in enumerate(values):
            (out / f"scenario_{selector:02}_{index}").write_bytes(bytes([selector]) + value.encode())
            count += 1
    return count


# `transmux_ll_hls_segmenter` / `transmux_segmenters`: 5-byte header (layout: tracks-1 in bits 0-1,
# bit 2+i = track i is audio, bit 7 = B-frame reorder; timescale index per track in 2-bit groups;
# pending-sample limit; start-time selector; flags: bits 0-1 segment target, bits 2-4 part target or
# chunk size, bits 5-6 segmenter family, bit 7 = well-formed stream) then ops of one kind byte
# (low nibble 5.. = sample of track kind>>4, 0 = flush, 1/2 = discontinuity) and, for a sample,
# step / shape / duration / size bytes. Well-formed streams repeat an I frame and groups of
# P B B in decode order, 25 frames per second.
SEGMENTER_TS_90K = 5
SEGMENTER_BOTH_90K = 0x2D
SEGMENTER_SAMPLE = 0x05
SEGMENTER_FLUSH = 0x00
SEGMENTER_DISCONTINUITY = 0x01
SEGMENTER_FRAMES = 150


def segmenter_header(layout: int, tsel: int, flags: int, limit: int = 0x3F) -> bytes:
    return bytes([layout, tsel, limit, 0, flags])


def segmenter_sample(track: int, triples: int = 2) -> bytes:
    return bytes([(track << 4) | SEGMENTER_SAMPLE, triples, 0, 0, 8])


def segmenter_scenarios() -> dict[str, bytes]:
    video = b"".join(segmenter_sample(0) for _ in range(SEGMENTER_FRAMES))
    both = b"".join(segmenter_sample(n % 2) for n in range(SEGMENTER_FRAMES))
    cut = (
        b"".join(segmenter_sample(0) for _ in range(7))
        + bytes([SEGMENTER_FLUSH])
        + b"".join(segmenter_sample(0) for _ in range(13))
        + bytes([SEGMENTER_DISCONTINUITY])
        + b"".join(segmenter_sample(0) for _ in range(40))
    )
    scenarios: dict[str, bytes] = {}
    for family, name in enumerate(("cmaf", "ts_hls", "ll_dash", "smooth")):
        flags = 0x80 | (family << 5) | 0x01
        scenarios[f"{name}_reordered_video"] = segmenter_header(0x80, SEGMENTER_TS_90K, flags) + video
        scenarios[f"{name}_video_and_audio"] = segmenter_header(0x89, SEGMENTER_BOTH_90K, flags) + both
        scenarios[f"{name}_flush_and_break"] = segmenter_header(0x80, SEGMENTER_TS_90K, flags) + cut
    for part, name in enumerate(("part_1ms", "part_100ms", "part_200ms", "part_334ms", "part_500ms")):
        flags = 0x80 | (part << 2) | 0x01
        scenarios[f"ll_hls_{name}"] = segmenter_header(0x80, SEGMENTER_TS_90K, flags) + video
    scenarios["ll_hls_video_and_audio"] = (
        segmenter_header(0x89, SEGMENTER_BOTH_90K, 0x80 | (2 << 2) | 0x01) + both
    )
    scenarios["ll_hls_flush_and_break"] = segmenter_header(0x80, SEGMENTER_TS_90K, 0x80 | (2 << 2) | 0x01) + cut
    return scenarios


def seed_segmenters(check_only: bool) -> int:
    if check_only:
        return 0
    blobs = segmenter_scenarios()
    for target in ("transmux_ll_hls_segmenter", "transmux_segmenters"):
        out = CORPUS_ROOT / target
        out.mkdir(parents=True, exist_ok=True)
        for name, blob in blobs.items():
            (out / f"scenario_{name}").write_bytes(blob)
    return len(blobs)


def seed(target: str, sources: tuple[str, ...], check_only: bool) -> tuple[int, list[str]]:
    out = CORPUS_ROOT / target
    if not check_only:
        out.mkdir(parents=True, exist_ok=True)
    written = 0
    missing: list[str] = []
    for rel in sources:
        path = REPO / rel
        if not path.exists():
            missing.append(rel)
            continue
        if check_only:
            continue
        data = path.read_bytes()
        stem = pathlib.Path(rel).stem
        ext = pathlib.Path(rel).suffix.lstrip(".")
        for size in HEAD_SIZES:
            blob = data[:size]
            if not blob:
                continue
            # Name by actual length, not requested: a fixture shorter than the
            # requested head would otherwise write two names for one blob.
            (out / f"{stem}_{ext}_{len(blob)}").write_bytes(blob)
            written += 1
    return written, missing


def private_fixtures_root() -> pathlib.Path | None:
    if os.environ.get(SKIP_PRIVATE_ENV) == "1":
        print(f"private fixtures skipped: {SKIP_PRIVATE_ENV}=1", file=sys.stderr)
        return None
    env = os.environ.get(PRIVATE_ENV)
    base = pathlib.Path(env) if env else REPO / "private"
    for candidate in (base / "fixtures", base):
        if candidate.name == "fixtures" and candidate.is_dir():
            return candidate
    print(f"private fixtures skipped: no checkout at {base}; seeds come from public fixtures only", file=sys.stderr)
    return None


def collect_sources(private_root: pathlib.Path | None) -> list[seed_extract.Source]:
    sources = seed_extract.enumerate_sources(REPO / "fixtures", ORIGIN_PUBLIC, REPO)
    if private_root is not None:
        sources += seed_extract.enumerate_sources(private_root, ORIGIN_PRIVATE, private_root.parent)
    return sorted(sources, key=lambda s: (seed_extract.digest(s.rel.encode()), s.rel))


def recipe_parts(recipe: tuple) -> tuple[str, str, tuple[bytes, ...]]:
    extractor, arg = recipe[0], recipe[1]
    prefixes = recipe[2] if len(recipe) > 2 else seed_targets_none()
    return extractor, arg, prefixes


def seed_targets_none() -> tuple[bytes, ...]:
    return seed_targets.NONE


def resolve_arg(target: str, arg: str) -> str:
    return str(REPO / "fuzz" / "fuzz_targets" / f"{target}.rs") if arg == "@target" else arg


def build_pools(sources, wanted: set[tuple[str, str]]) -> dict:
    pools: dict[tuple[str, str], dict[int, list]] = {key: {} for key in wanted}
    for index, src in enumerate(sources):
        for extractor, arg in sorted(wanted):
            kinds, fn = seed_extract.EXTRACTORS[extractor]
            if kinds is not None and src.kind not in kinds:
                continue
            try:
                items = fn(src, arg)
            except Exception as error:  # noqa: BLE001
                print(f"warning: {extractor}({arg}) failed on {src.rel}: {error!r}", file=sys.stderr)
                continue
            if items:
                pools[(extractor, arg)][index] = items
    return pools


def plan_target(target: str, spec: dict, pools: dict, sources) -> list[tuple[str, str, bytes]]:
    max_seed = spec.get("max_seed", seed_targets.MAX_SEED_BYTES)
    streams: list[list[tuple[str, str, bytes]]] = []
    for recipe in spec["recipes"]:
        extractor, arg, prefixes = recipe_parts(recipe)
        pool = pools.get((extractor, resolve_arg(target, arg)), {})
        for index in sorted(pool):
            origin = sources[index].origin
            stream = []
            for label, blob in pool[index]:
                for prefix in prefixes:
                    stream.append((origin, label, prefix + blob))
            streams.append(stream)
    chosen: list[tuple[str, str, bytes]] = []
    seen: set[str] = set()
    total = 0
    depth = max((len(s) for s in streams), default=0)
    for r in range(depth):
        for stream in streams:
            if r >= len(stream):
                continue
            origin, label, blob = stream[r]
            if not blob or len(blob) > max_seed:
                continue
            h = seed_extract.digest(blob)
            if h in seen:
                continue
            if len(chosen) >= seed_targets.MAX_SEEDS or total + len(blob) > seed_targets.TOTAL_BYTES:
                return chosen
            seen.add(h)
            total += len(blob)
            chosen.append((origin, label, blob))
    return chosen


def seed_name(origin: str, label: str, blob: bytes) -> str:
    clean = "".join(c if c.isalnum() else "_" for c in label.lower())[:24]
    return f"{origin}-{clean}-{seed_extract.digest(blob)}"


def write_generated(target: str, plan, origins: set[str]) -> None:
    out = CORPUS_ROOT / target
    out.mkdir(parents=True, exist_ok=True)
    keep = set()
    for origin, label, blob in plan:
        name = seed_name(origin, label, blob)
        keep.add(name)
        path = out / name
        if not path.exists() or path.stat().st_size != len(blob):
            path.write_bytes(blob)
    for path in out.iterdir():
        stem = path.name.split("-", 1)[0]
        if stem in origins and path.name not in keep:
            path.unlink()


def table_problems() -> list[str]:
    problems = []
    names = sorted(p.stem for p in (REPO / "fuzz" / "fuzz_targets").glob("*.rs"))
    for name in names:
        if name not in seed_targets.TARGETS and name not in seed_targets.NO_SEEDS:
            problems.append(f"fuzz target {name} has no entry in seed_targets.py")
    for name in list(seed_targets.TARGETS) + list(seed_targets.NO_SEEDS):
        if name not in names:
            problems.append(f"seed_targets.py names {name}, which is not a fuzz target")
    for name, spec in seed_targets.TARGETS.items():
        for recipe in spec["recipes"]:
            if recipe[0] not in seed_extract.EXTRACTORS:
                problems.append(f"{name}: unknown extractor {recipe[0]}")
    return problems


def corpus_stats() -> dict[str, dict[str, int]]:
    stats = {}
    for target in sorted(p.stem for p in (REPO / "fuzz" / "fuzz_targets").glob("*.rs")):
        row = {ORIGIN_PUBLIC: 0, ORIGIN_PRIVATE: 0, "legacy": 0, "bytes": 0}
        directory = CORPUS_ROOT / target
        if directory.is_dir():
            for path in directory.iterdir():
                stem = path.name.split("-", 1)[0]
                row[stem if stem in (ORIGIN_PUBLIC, ORIGIN_PRIVATE) else "legacy"] += 1
                row["bytes"] += path.stat().st_size
        stats[target] = row
    return stats


def print_stats() -> None:
    stats = corpus_stats()
    print(f"{'target':46} {'public':>7} {'private':>8} {'legacy':>7} {'bytes':>10}")
    empty = []
    for target, row in stats.items():
        print(f"{target:46} {row['pub']:7} {row['prv']:8} {row['legacy']:7} {row['bytes']:10}")
        if not (row["pub"] or row["prv"] or row["legacy"]):
            empty.append(target)
    print(f"total: public {sum(r['pub'] for r in stats.values())}, private {sum(r['prv'] for r in stats.values())}, "
          f"legacy {sum(r['legacy'] for r in stats.values())}, bytes {sum(r['bytes'] for r in stats.values())}")
    if empty:
        print("targets with no seeds:")
        for target in empty:
            reason = seed_targets.NO_SEEDS.get(target, "no fixture of the kind it consumes is present")
            print(f"  {target}: {reason}")


def main() -> int:
    global CORPUS_ROOT
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--check", action="store_true", help="validate fixtures and the target table; write nothing")
    ap.add_argument("--stats", action="store_true", help="regenerate, then print seeds and bytes per target")
    ap.add_argument("--out", type=pathlib.Path, help="corpus root (default fuzz/corpus)")
    args = ap.parse_args()
    if args.out:
        CORPUS_ROOT = args.out.resolve()

    problems = table_problems()
    for problem in problems:
        print(problem, file=sys.stderr)
    all_missing = legacy(args.check)
    if args.check:
        if all_missing:
            print(f"{len(all_missing)} source fixture(s) missing", file=sys.stderr)
        return 1 if all_missing or problems else 0
    if problems:
        return 1

    private_root = private_fixtures_root()
    sources = collect_sources(private_root)
    wanted = {
        (recipe_parts(r)[0], resolve_arg(t, recipe_parts(r)[1]))
        for t, spec in seed_targets.TARGETS.items()
        for r in spec["recipes"]
    }
    pools = build_pools(sources, wanted)
    origins = {ORIGIN_PUBLIC} | ({ORIGIN_PRIVATE} if private_root is not None else set())
    for target, spec in sorted(seed_targets.TARGETS.items()):
        plan = plan_target(target, spec, pools, sources)
        write_generated(target, plan, origins)
    print(f"generated seeds for {len(seed_targets.TARGETS)} targets from {len(sources)} fixtures "
          f"({'public and private' if private_root else 'public only'})")
    if args.stats:
        print_stats()
    return 0


def srt_data_packet(seq: int, payload: bytes) -> bytes:
    """One SRT data datagram addressed to the link's own socket id (#4944)."""
    header = struct.pack(">IIII", seq & 0x7FFFFFFF, 0xE0000000, 0, 0x22222222)
    return header + payload


def srt_record(datagram: bytes, step: int, send: bool = False) -> bytes:
    """Length, clock step and datagram, in the format `sec_srt_link` reads."""
    body = datagram[:63]
    return bytes([len(body) | (0x80 if send else 0), step]) + body


def seed_ingest_sessions(check_only: bool) -> dict[str, int]:
    """Mode/config header plus post-handshake bytes for the two ingest targets (#4944)."""
    results: dict[str, int] = {}
    keep: dict[str, set[str]] = {}
    rtmp = REPO / "fixtures/rtmp/obs-publish.bin"
    if not rtmp.exists():
        results["sec_rtmp_server_post_hs"] = 0
    else:
        out = CORPUS_ROOT / "sec_rtmp_server_post_hs"
        if check_only:
            results["sec_rtmp_server_post_hs"] = 2
        else:
            out.mkdir(parents=True, exist_ok=True)
            body = rtmp.read_bytes()[3073:]
            keep["sec_rtmp_server_post_hs"] = set()
            for mode in (0, 2):
                name = f"scenario_mode{mode}"
                keep["sec_rtmp_server_post_hs"].add(name)
                (out / name).write_bytes(bytes([mode]) + body)
            results["sec_rtmp_server_post_hs"] = 2

    srt = REPO / "fixtures/srt/libsrt-keepalive.bin"
    header = bytes([120, 150, 50, 80, 4, 7])
    gap_header = bytes([1, header[1], header[2], header[3], header[4], header[5]])
    scenarios = {
        "synthetic_arq": gap_header
        + srt_record(srt_data_packet(7, b"one"), 4)
        + srt_record(srt_data_packet(8, b"two"), 4)
        + srt_record(srt_data_packet(10, b"gap"), 4, send=True)
        + srt_record(srt_data_packet(9, b"recovered"), 4),
    }
    if srt.exists() and not check_only:
        scenarios["fixture_keepalive"] = header + srt_record(srt.read_bytes(), 4)
    out = CORPUS_ROOT / "sec_srt_link"
    if check_only:
        results["sec_srt_link"] = 2 if srt.exists() else 1
    else:
        out.mkdir(parents=True, exist_ok=True)
        keep["sec_srt_link"] = set()
        for name, blob in scenarios.items():
            file_name = f"scenario_{name}"
            keep["sec_srt_link"].add(file_name)
            (out / file_name).write_bytes(blob)
        results["sec_srt_link"] = len(scenarios)
    if not check_only:
        for target, names in keep.items():
            out = CORPUS_ROOT / target
            for path in out.glob("scenario_*"):
                if path.name not in names:
                    path.unlink()
    return results


def legacy(check_only: bool) -> list[str]:
    all_missing: list[str] = []
    for target, count in seed_ingest_sessions(check_only).items():
        if not check_only:
            print(f"{target}: {count} session seeds")
    scripted = seed_scripts("broadcast_client", check_only)
    if not check_only:
        print(f"broadcast_client: {scripted} scripted scenario seeds")
    ts_fix = seed_ts_fix(check_only)
    if not check_only:
        print(f"ts_fix: {ts_fix} seeds")
    dvr_playlist, dvr_missing = seed_dvr_playlist(check_only)
    all_missing += dvr_missing
    if not check_only:
        print(f"dvr_playlist: {dvr_playlist} seeds")
    for m in dvr_missing:
        print(f"  warning: fixture not present, skipped: {m}", file=sys.stderr)
    for name, fn in (
        ("dash_client_static", seed_dash_client),
        ("dash_client_live", seed_dash_client_live),
        ("dash_session", seed_dash_session),
        ("rtsp2_client", seed_rtsp2_client),
        ("rtsp2_headers", seed_rtsp2_headers),
        ("dash_sequence", seed_dash_sequence),
    ):
        count = fn(check_only)
        if not check_only:
            print(f"{name}: {count} scripted scenario seeds")
    segmenters = seed_segmenters(check_only)
    if not check_only:
        print(f"transmux segmenters: {segmenters} scripted scenario seeds each")
    for target, patterns in WHOLE_FILE_GLOBS.items():
        count = seed_whole(target, patterns, check_only)
        if not check_only:
            print(f"{target}: {count} whole-file seeds")
    for target, sources in CORPORA.items():
        written, missing = seed(target, sources, check_only)
        all_missing += missing
        if not check_only:
            print(f"{target}: {written} seeds from {len(sources) - len(missing)} fixtures")
        for m in missing:
            print(f"  warning: fixture not present, skipped: {m}", file=sys.stderr)
    return all_missing


if __name__ == "__main__":
    raise SystemExit(main())
