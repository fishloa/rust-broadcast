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

Usage:
    python3 fuzz/seed-corpus.py            # regenerate every corpus
    python3 fuzz/seed-corpus.py --check    # exit 1 if any source fixture is missing

Idempotent: writes the same names and bytes every run, so re-running never
grows the corpus. Fixtures absent from a shallow/public clone are skipped with a
warning rather than failing, so this stays a no-op where the files do not exist.
"""

from __future__ import annotations

import argparse
import pathlib
import sys

REPO = pathlib.Path(__file__).resolve().parent.parent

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
    "broadcast_bitstream_hevc_slice_header_len": ("fixtures/mp4/hevc-slice-headers/*.annexb",),
    "hls_client_feed": ("fixtures/hls/handbuilt/*.m3u8", "fixtures/hls/*.m3u8"),
    "rtmp_flv_tags": ("fixtures/flv/*.flv",),
}


# These targets take a mode byte before the file bytes: even selects strict,
# odd selects permissive. Seed both policies so neither is reached only by
# mutation.
MODE_PREFIXED = frozenset({"isobmff_reader", "isobmff_reader_fragmented"})


def seed_whole(target: str, patterns: tuple[str, ...], check_only: bool) -> int:
    out = REPO / "fuzz" / "corpus" / target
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
    out = REPO / "fuzz" / "corpus" / target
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
    out = REPO / "fuzz" / "corpus" / "ts_fix"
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
    out = REPO / "fuzz" / "corpus" / "dvr_playlist"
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
    out = REPO / "fuzz" / "corpus" / "dash_client_static"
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
    out = REPO / "fuzz" / "corpus" / "dash_client_live"
    out.mkdir(parents=True, exist_ok=True)
    blobs = dash_client_live_scenarios()
    for name, blob in blobs.items():
        (out / f"scenario_{name}").write_bytes(blob)
    return len(blobs)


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
    out = REPO / "fuzz" / "corpus" / "dash_session"
    out.mkdir(parents=True, exist_ok=True)
    blobs = dash_session_scenarios()
    for name, blob in blobs.items():
        (out / f"scenario_{name}").write_bytes(blob)
    return len(blobs)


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
        out = REPO / "fuzz" / "corpus" / target
        out.mkdir(parents=True, exist_ok=True)
        for name, blob in blobs.items():
            (out / f"scenario_{name}").write_bytes(blob)
    return len(blobs)


def seed(target: str, sources: tuple[str, ...], check_only: bool) -> tuple[int, list[str]]:
    out = REPO / "fuzz" / "corpus" / target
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


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--check",
        action="store_true",
        help="report missing source fixtures and exit non-zero; write nothing",
    )
    args = ap.parse_args()

    all_missing: list[str] = []
    scripted = seed_scripts("broadcast_client", args.check)
    if not args.check:
        print(f"broadcast_client: {scripted} scripted scenario seeds")
    ts_fix = seed_ts_fix(args.check)
    if not args.check:
        print(f"ts_fix: {ts_fix} seeds")
    dvr_playlist, dvr_missing = seed_dvr_playlist(args.check)
    all_missing += dvr_missing
    if not args.check:
        print(f"dvr_playlist: {dvr_playlist} seeds")
    for m in dvr_missing:
        print(f"  warning: fixture not present, skipped: {m}", file=sys.stderr)
    dash_client = seed_dash_client(args.check)
    if not args.check:
        print(f"dash_client_static: {dash_client} scripted scenario seeds")
    dash_live = seed_dash_client_live(args.check)
    if not args.check:
        print(f"dash_client_live: {dash_live} scripted scenario seeds")
    dash_session = seed_dash_session(args.check)
    if not args.check:
        print(f"dash_session: {dash_session} scripted scenario seeds")
    segmenters = seed_segmenters(args.check)
    if not args.check:
        print(f"transmux segmenters: {segmenters} scripted scenario seeds each")
    for target, patterns in WHOLE_FILE_GLOBS.items():
        count = seed_whole(target, patterns, args.check)
        if not args.check:
            print(f"{target}: {count} whole-file seeds")
    for target, sources in CORPORA.items():
        written, missing = seed(target, sources, args.check)
        all_missing += missing
        if not args.check:
            print(f"{target}: {written} seeds from {len(sources) - len(missing)} fixtures")
        for m in missing:
            print(f"  warning: fixture not present, skipped: {m}", file=sys.stderr)

    if args.check and all_missing:
        print(f"{len(all_missing)} source fixture(s) missing", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
