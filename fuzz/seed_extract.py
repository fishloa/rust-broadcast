"""Extractors that cut small, valid seeds out of large fixture captures.

Pure standard library and deterministic: every function returns the same list
for the same bytes, in the same order. Each extractor takes a `Source` (one
fixture file) and an argument string and returns `[(label, blob)]`, already
ordered so that taking a prefix of the list spreads over the capture. Bounds
(windows, counts per kind, per-blob size) are the named constants below; no
extractor reads a whole large file.

Where a faithful extractor would re-implement a parser at length, the unit is
cut by plain slicing at packet, box or sync alignment, and the extractor's
docstring says so.
"""

from __future__ import annotations

import hashlib
import pathlib
import re
import struct
from dataclasses import dataclass

TS_PACKET = 188
TS_SYNC = 0x47
TS_STRIDES = (188, 192, 204)
TS_LATTICE_PROBES = 8
TS_WINDOW_BYTES = 2 << 20
TS_WINDOWS = 4
TS_WHOLE_FILE_MAX = 8 << 20
TS_SPREAD = (0.0, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875)
TS_HEAD_PACKETS = 8
TS_PUSI_PACKETS = 24
SECTION_PER_FILE = 96
SECTION_PER_TABLE_ID = 6
SECTION_MAX = 4096
PES_CAP = 65536
PES_PER_PID_FIRST = 6
PES_PER_PID_LATER = 2
ES_FIRST_BYTES = 65536
ES_LATER_BYTES = 16384
ES_PES_LIMIT = 48
PAYLOAD_RUNS = (1, 8, 64)
FRAMES_PER_BLOB = 6
FRAME_MAX = 8192
NAL_PER_TYPE = 2
NAL_MAX = 8192
SEI_PER_FILE = 6
DESC_LOOPS_PER_KIND = 4
DESC_SINGLE_PER_TAG = 2
HEAD_SIZES = (15, 512, 4096, 32768)
RAW_ES_FIRST = 65536
ES_HEAD_SIZES = (2048, 8192)
RAW_ES_LATER = 16384

MP4_TOP_LIMIT = 2000
MP4_NODE_LIMIT = 6000
MP4_MOOV_MAX = 4 << 20
MP4_FRAG_MAX = 1 << 20
MP4_NESTED_MAX = 256 << 10
MP4_PER_TYPE = 3
MP4_FRAGMENTS = 3
MP4_MDAT_STUB = 65536
MP4_WHOLE_FILE_MAX = 1 << 20
BOX_HEADER = 8
BOX_LARGE_HEADER = 16
FULLBOX_EXTRA = 4
VISUAL_ENTRY_FIELDS = 78
AUDIO_ENTRY_FIELDS = 28
AUDIO_ENTRY_V1_EXTRA = 16
AUDIO_ENTRY_V2_EXTRA = 36
SAMPLE_ENTRY_HEAD = 8

MKV_SCAN_BYTES = 4 << 20
MKV_PER_ID = 3
MKV_ELEMENT_MAX = 64 << 10
MKV_CLUSTER_STUB = 4096
MKV_NODE_LIMIT = 4000
MKV_HEADS = (4096, 65536, 262144)
EBML_MAX_ID = 4
EBML_MAX_SIZE = 8

FLV_HEADER = 9
FLV_TAG_HEADER = 11
FLV_PREV_SIZE = 4
FLV_HEAD_TAGS = (1, 4, 16)
FLV_PER_KIND = 2
FLV_TAG_LIMIT = 2000
FLV_SCAN_BYTES = 4 << 20

PS_SCAN_BYTES = 4 << 20
PS_HEADS = (4096, 65536)
PS_PACKS = 12
PS_PACK_MAX = 8192
PS_PES_PER_ID = 3
PS_PES_MAX = 65536
PS_LATER_WINDOWS = 2
PS_LATER_BYTES = 32768

KLV_KEY = 16
KLV_SCAN_BYTES = 4 << 20
KLV_PER_KEY = 2
KLV_ITEM_MAX = 64 << 10
KLV_ITEM_LIMIT = 3000

TEXT_SOURCE_MAX = 256 << 10
TEXT_HEAD = 65536
LINES_PER_FILE = 6

UDP_PAYLOAD_LIMIT = 4000
UDP_FIRST = 16
UDP_SPREAD = 32
RTP_FIXED = 12
RTP_FRAMED_PACKETS = 8
RTP_FRAME_BODY_MAX = 255
RTP_SEQS = 256
RTP_BUDGET_BYTE = 0x40
PCAP_GLOBAL = 24
PCAP_RECORD = 16
RTPDUMP_BINARY_HEADER = 16
RTPDUMP_RECORD = 8
WAV_PCM_FIRST = 65536
WAV_PCM_LATER = 16384
BIN_MAX = 64 << 10

MPEG_CRC_POLY = 0x04C11DB7
SECTION_HEADER = 3
CRC_LEN = 4
PAT_TABLE_ID = 0x00
PMT_TABLE_ID = 0x02
PAT_ENTRY = 4
PMT_FIXED = 12
STUFFING_TABLE_ID = 0xFF
SECTION_STREAM_TYPES = (0x05, 0x0B, 0x0C, 0x0D, 0x14, 0x86)
SI_PIDS = (0x00, 0x01, 0x02, 0x10, 0x11, 0x12, 0x13, 0x14)

ST_MPEG2_VIDEO = (0x01, 0x02)
ST_MPEG_AUDIO = (0x03, 0x04)
ST_ADTS = (0x0F, 0x11)
ST_AVC = (0x1B,)
ST_HEVC = (0x24,)
ST_VVC = (0x33,)
ST_MHAS = (0x2D, 0x2E)
ST_PRIVATE_PES = 0x06

PES_START = b"\x00\x00\x01"
PES_STREAM_PRIVATE1 = 0xBD
PES_HEADER_FIXED = 9
PES_STREAM_ID_ES_MIN = 0xC0


@dataclass(frozen=True)
class Source:
    path: pathlib.Path
    rel: str
    origin: str
    size: int
    kind: str

    def read(self, offset: int, count: int) -> bytes:
        with open(self.path, "rb") as handle:
            handle.seek(offset)
            return handle.read(count)

    def read_all(self, limit: int) -> bytes:
        return self.read(0, min(self.size, limit))


def digest(blob: bytes) -> str:
    return hashlib.sha1(blob).hexdigest()[:16]


def crc32_mpeg(data: bytes) -> int:
    crc = 0xFFFFFFFF
    for byte in data:
        crc ^= byte << 24
        for _ in range(8):
            crc = ((crc << 1) ^ MPEG_CRC_POLY) & 0xFFFFFFFF if crc & 0x80000000 else (crc << 1) & 0xFFFFFFFF
    return crc


_CRC_TABLE: list[int] = []


def crc32_fast(data: bytes) -> int:
    if not _CRC_TABLE:
        for n in range(256):
            crc = n << 24
            for _ in range(8):
                crc = ((crc << 1) ^ MPEG_CRC_POLY) & 0xFFFFFFFF if crc & 0x80000000 else (crc << 1) & 0xFFFFFFFF
            _CRC_TABLE.append(crc)
    crc = 0xFFFFFFFF
    for byte in data:
        crc = ((crc << 8) & 0xFFFFFFFF) ^ _CRC_TABLE[((crc >> 24) ^ byte) & 0xFF]
    return crc


def spread_offsets(total: int, step: int, count: int, fractions=TS_SPREAD) -> list[int]:
    seen: list[int] = []
    for fraction in fractions[:count]:
        offset = int(total * fraction) // step * step
        if offset not in seen:
            seen.append(offset)
    return seen


# ---------------------------------------------------------------- MPEG-TS


def ts_geometry(src: Source) -> tuple[int, int] | None:
    head = src.read(0, 204 * (TS_LATTICE_PROBES + 2) + 204)
    for stride in TS_STRIDES:
        for phase in range(stride):
            if all(
                phase + k * stride < len(head) and head[phase + k * stride] == TS_SYNC
                for k in range(TS_LATTICE_PROBES)
            ):
                return stride, phase
    return None


def ts_window_data(src: Source, stride: int, phase: int) -> list[tuple[int, bytes]]:
    if src.size <= TS_WHOLE_FILE_MAX:
        data = src.read_all(TS_WHOLE_FILE_MAX)
        return [(0, data[phase:])]
    out = []
    packets = (src.size - phase) // stride
    for offset in spread_offsets(packets, 1, TS_WINDOWS, (0.0, 0.25, 0.5, 0.75)):
        start = phase + offset * stride
        out.append((offset, src.read(start, TS_WINDOW_BYTES // stride * stride)))
    return out


def ts_packets(data: bytes, stride: int):
    sync_at = 4 if stride == 192 else 0
    for i in range(0, len(data) - stride + 1, stride):
        start = i + sync_at
        if data[start] != TS_SYNC:
            continue
        yield data[start : start + TS_PACKET]


def ts_payload_of(pkt: bytes) -> tuple[int, bool, int, bytes] | None:
    if pkt[1] & 0x80 or pkt[3] & 0xC0:
        return None
    pusi = bool(pkt[1] & 0x40)
    pid = ((pkt[1] & 0x1F) << 8) | pkt[2]
    afc = (pkt[3] >> 4) & 3
    if not afc & 1:
        return pid, pusi, pkt[3] & 15, b""
    start = 4
    if afc & 2:
        start = 5 + pkt[4]
    if start > TS_PACKET:
        return None
    return pid, pusi, pkt[3] & 15, pkt[start:]


@dataclass
class TsScan:
    sections: list[tuple[int, int, int, int, int | None, bytes]]
    pes: list[tuple[int, int, int, bytes]]
    es: list[tuple[int, bytes]]
    first_packets: list[bytes]
    pusi_packets: list[bytes]
    payload_runs: list[tuple[int, bytes]]


_SCAN_CACHE: dict[pathlib.Path, TsScan] = {}


def ts_scan(src: Source) -> TsScan:
    cached = _SCAN_CACHE.get(src.path)
    if cached is not None:
        return cached
    geometry = ts_geometry(src)
    empty = TsScan([], [], [], [], [], [])
    if geometry is None:
        _SCAN_CACHE[src.path] = empty
        return empty
    stride, phase = geometry
    windows = ts_window_data(src, stride, phase)

    section_pids = set(SI_PIDS)
    stream_types: dict[int, int] = {}
    sec_buf: dict[int, bytearray] = {}
    sec_seen: set[tuple] = set()
    per_tid: dict[int, int] = {}
    sections: list[tuple[int, int, int, int, int | None, bytes]] = []

    def emit_section(pid: int, sec: bytes) -> None:
        tid = sec[0]
        syntax = bool(sec[1] & 0x80)
        ext = (sec[3] << 8) | sec[4] if syntax and len(sec) >= 8 else 0
        ver = (sec[5] >> 1) & 0x1F if syntax and len(sec) >= 8 else 0
        num = sec[6] if syntax and len(sec) >= 8 else 0
        key = (tid, ext, ver, num, pid)
        if key in sec_seen:
            return
        if syntax and crc32_fast(sec) != 0:
            return
        if len(sections) >= SECTION_PER_FILE or per_tid.get(tid, 0) >= SECTION_PER_TABLE_ID:
            return
        sec_seen.add(key)
        per_tid[tid] = per_tid.get(tid, 0) + 1
        sections.append((tid, ext, ver, num, stream_types.get(pid), bytes(sec)))
        if tid == PAT_TABLE_ID and syntax:
            body = sec[8 : len(sec) - CRC_LEN]
            for i in range(0, len(body) - PAT_ENTRY + 1, PAT_ENTRY):
                program = (body[i] << 8) | body[i + 1]
                if program:
                    section_pids.add(((body[i + 2] & 0x1F) << 8) | body[i + 3])
        elif tid == PMT_TABLE_ID and syntax and len(sec) >= PMT_FIXED + CRC_LEN:
            info = ((sec[10] & 15) << 8) | sec[11]
            i = PMT_FIXED + info
            end = len(sec) - CRC_LEN
            while i + 5 <= end:
                st = sec[i]
                pid = ((sec[i + 1] & 0x1F) << 8) | sec[i + 2]
                stream_types[pid] = st
                if st in SECTION_STREAM_TYPES:
                    section_pids.add(pid)
                i += 5 + (((sec[i + 3] & 15) << 8) | sec[i + 4])

    def feed_section(pid: int, pusi: bool, payload: bytes) -> None:
        buf = sec_buf.get(pid)
        if pusi:
            if not payload:
                return
            pointer = payload[0]
            if buf is not None and pointer:
                buf += payload[1 : 1 + pointer]
                drain(pid, buf)
            buf = bytearray(payload[1 + pointer :])
            sec_buf[pid] = buf
        elif buf is None:
            return
        else:
            buf += payload
        drain(pid, buf)

    def drain(pid: int, buf: bytearray) -> None:
        while len(buf) >= SECTION_HEADER:
            if buf[0] == STUFFING_TABLE_ID:
                buf.clear()
                return
            total = SECTION_HEADER + (((buf[1] & 15) << 8) | buf[2])
            if total > SECTION_MAX:
                buf.clear()
                return
            if len(buf) < total:
                return
            emit_section(pid, bytes(buf[:total]))
            del buf[:total]

    pes_cur: dict[int, bytearray] = {}
    pes_count: dict[int, int] = {}
    pes_out: list[tuple[int, int, int, bytes]] = []
    es_cur: dict[int, bytearray] = {}
    es_pes_seen: dict[int, int] = {}
    es_out: list[tuple[int, bytes]] = []
    unknown_pes: set[int] = set()

    def close_pes(pid: int, window: int) -> None:
        buf = pes_cur.pop(pid, None)
        if not buf or len(buf) < PES_HEADER_FIXED or bytes(buf[:3]) != PES_START:
            return
        st = stream_types.get(pid, -1)
        stream_id = buf[3]
        limit = PES_PER_PID_FIRST if window == 0 else PES_PER_PID_LATER
        taken = pes_count.get((pid, window), 0)
        if taken < limit:
            pes_count[(pid, window)] = taken + 1
            pes_out.append((st, stream_id, window, bytes(buf[:PES_CAP])))
        es_budget = ES_FIRST_BYTES if window == 0 else ES_LATER_BYTES
        seen = es_pes_seen.get((pid, window), 0)
        if seen < ES_PES_LIMIT and (stream_id >= PES_STREAM_ID_ES_MIN or stream_id == PES_STREAM_PRIVATE1):
            hdr = PES_HEADER_FIXED + buf[8]
            if hdr <= len(buf):
                es_pes_seen[(pid, window)] = seen + 1
                acc = es_cur.setdefault((pid, window), bytearray())
                if len(acc) < es_budget:
                    acc += buf[hdr:]

    first_packets: list[bytes] = []
    pusi_packets: list[bytes] = []
    pusi_pids: set[int] = set()
    payload_runs: list[tuple[int, bytes]] = []
    busiest: dict[int, int] = {}
    run_state: dict[int, list[bytes]] = {}
    for window, (_, data) in enumerate(windows):
        for pkt in ts_packets(data, stride):
            parsed = ts_payload_of(pkt)
            if parsed is None:
                continue
            pid, pusi, _, payload = parsed
            if len(first_packets) < TS_HEAD_PACKETS and window == 0:
                first_packets.append(pkt)
            if pusi and pid not in pusi_pids and len(pusi_packets) < TS_PUSI_PACKETS:
                pusi_pids.add(pid)
                pusi_packets.append(pkt)
            busiest[pid] = busiest.get(pid, 0) + 1
            if pid in section_pids:
                feed_section(pid, pusi, payload)
                continue
            if pid in stream_types or pid in unknown_pes:
                if pusi:
                    close_pes(pid, window)
                    pes_cur[pid] = bytearray()
                if pid in pes_cur and len(pes_cur[pid]) < PES_CAP + 2 * TS_PACKET:
                    pes_cur[pid] += payload
            elif pusi and payload[:3] == PES_START:
                unknown_pes.add(pid)
                pes_cur[pid] = bytearray(payload)
        for pid in list(pes_cur):
            close_pes(pid, window)
    for (pid, window), acc in sorted(es_cur.items()):
        if acc:
            es_out.append((stream_types.get(pid, -1), bytes(acc)))

    if windows:
        main_pid = max(sorted(busiest), key=lambda p: busiest[p]) if busiest else None
        data = windows[0][1]
        if main_pid is not None:
            for pkt in ts_packets(data, stride):
                parsed = ts_payload_of(pkt)
                if parsed is None:
                    continue
                pid, pusi, _, payload = parsed
                if pid != main_pid:
                    continue
                if pusi:
                    run_state = {main_pid: [payload]}
                elif main_pid in run_state:
                    run_state[main_pid].append(payload)
                if main_pid in run_state and len(run_state[main_pid]) >= max(PAYLOAD_RUNS):
                    break
            chunks = run_state.get(main_pid, [])
            for n in PAYLOAD_RUNS:
                if chunks:
                    payload_runs.append((n, b"".join(chunks[:n])))

    ordered: list[tuple[int, int, int, int, int | None, bytes]] = []
    by_tid: dict[int, list] = {}
    for entry in sections:
        by_tid.setdefault(entry[0], []).append(entry)
    rounds = max((len(v) for v in by_tid.values()), default=0)
    for r in range(rounds):
        for tid in sorted(by_tid):
            if r < len(by_tid[tid]):
                ordered.append(by_tid[tid][r])
    result = TsScan(ordered, pes_out, es_out, first_packets, pusi_packets, payload_runs)
    _SCAN_CACHE.clear()
    _SCAN_CACHE[src.path] = result
    return result


def x_ts_pkt(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """One 188-byte packet at a time: the head, the first packet of each PID, and a spread."""
    scan = ts_scan(src)
    out = [("pkt", p) for p in scan.first_packets]
    out += [("pkt", p) for p in scan.pusi_packets]
    geometry = ts_geometry(src)
    if geometry:
        stride, phase = geometry
        total = (src.size - phase) // stride
        for offset in spread_offsets(total, 1, len(TS_SPREAD)):
            chunk = src.read(phase + offset * stride, stride)
            out += [("pkt", p) for p in ts_packets(chunk, stride)]
    return out


def x_ts_run(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Runs of `arg` consecutive packets from the head and spread offsets."""
    count = int(arg)
    geometry = ts_geometry(src)
    if geometry is None:
        return []
    stride, phase = geometry
    total = (src.size - phase) // stride
    out = []
    for offset in spread_offsets(total, 1, len(TS_SPREAD)):
        chunk = src.read(phase + offset * stride, stride * count)
        packets = list(ts_packets(chunk, stride))
        if packets:
            out.append((f"run{count}", b"".join(packets)))
    return out


def x_ts_sec(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Distinct reassembled, CRC-checked sections; `arg` filters by table_id set."""
    wanted = SECTION_FILTERS[arg]
    return [
        (f"sec{tid:02x}", sec)
        for tid, _, _, _, _, sec in ts_scan(src).sections
        if wanted is None or tid in wanted
    ]


SECTION_FILTERS: dict[str, frozenset[int] | None] = {
    "all": None,
    "pat": frozenset({0x00}),
    "dsmcc": frozenset(range(0x3A, 0x40)),
    "scte35": frozenset({0xFC}),
}


def x_ts_pes(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """PES packets cut at the next payload-unit start, per stream type."""
    return [(f"pes{st & 0xFF:02x}", blob) for st, _, _, blob in ts_scan(src).pes]


def x_ts_pes_private1(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """PES payloads of private_stream_1 whose first byte (data_identifier) is in `arg` (lo-hi)."""
    lo, hi = (int(x, 16) for x in arg.split("-"))
    out = []
    for _, stream_id, _, blob in ts_scan(src).pes:
        if stream_id != PES_STREAM_PRIVATE1 or len(blob) < PES_HEADER_FIXED:
            continue
        payload = blob[PES_HEADER_FIXED + blob[8] :]
        if payload and lo <= payload[0] <= hi:
            out.append(("pes_data", payload))
    return out


def x_ts_payload(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Payload bytes of one to 64 consecutive packets of the busiest PID, from its first unit start."""
    return [(f"payload{n}", blob) for n, blob in ts_scan(src).payload_runs if blob]


# ------------------------------------------------------- elementary streams

ES_EXT = {
    ".h264": "avc",
    ".264": "avc",
    ".annexb": "avc",
    ".h265": "hevc",
    ".265": "hevc",
    ".hevc": "hevc",
    ".ac3": "ac3",
    ".ec3": "eac3",
    ".eac3": "eac3",
    ".adts": "adts",
    ".aac": "adts",
    ".mp3": "mpega",
    ".ac4": "ac4",
    ".mhas": "mhas",
    ".dts": "dts",
}

AUDIO_SYNC_CLASSES = ("adts", "ac3", "eac3", "dts", "mpega", "ac4")


def es_class(stream_type: int, blob: bytes) -> str:
    if stream_type in ST_AVC:
        return "avc"
    if stream_type in ST_HEVC:
        return "hevc"
    if stream_type in ST_VVC:
        return "vvc"
    if stream_type in ST_MPEG2_VIDEO:
        return "mpeg2v"
    if stream_type in ST_MHAS:
        return "mhas"
    return sniff_audio(blob, stream_type)


def sniff_audio(blob: bytes, stream_type: int = -1) -> str:
    if blob[:2] == b"\x0b\x77" and len(blob) > 6:
        return "eac3" if (blob[5] >> 3) > 10 else "ac3"
    if blob[:4] == b"\x7f\xfe\x80\x01":
        return "dts"
    if blob[:2] in (b"\xac\x40", b"\xac\x41"):
        return "ac4"
    if len(blob) >= 2 and blob[0] == 0xFF and (blob[1] & 0xF6) == 0xF0:
        return "adts"
    if len(blob) >= 2 and blob[0] == 0xFF and (blob[1] & 0xE0) == 0xE0 and (blob[1] & 0x06):
        return "mpega"
    return "other"


def start_code_align(blob: bytes) -> bytes:
    at = blob.find(b"\x00\x00\x01")
    return blob[at:] if at >= 0 else blob


def sync_align(cls: str, blob: bytes) -> bytes:
    if cls in ("avc", "hevc", "vvc", "mpeg2v"):
        return start_code_align(blob)
    pattern = SYNC_PATTERNS.get(cls)
    if pattern is None:
        return blob
    at = pattern.search(blob)
    return blob[at.start() :] if at else blob


SYNC_PATTERNS = {
    "adts": re.compile(rb"\xff[\xf0-\xf1\xf8-\xf9]", re.S),
    "ac3": re.compile(rb"\x0b\x77", re.S),
    "eac3": re.compile(rb"\x0b\x77", re.S),
    "dts": re.compile(rb"\x7f\xfe\x80\x01", re.S),
    "mpega": re.compile(rb"\xff[\xe0-\xff]", re.S),
    "ac4": re.compile(rb"\xac[\x40\x41]", re.S),
}


def es_blobs(src: Source) -> list[tuple[str, bytes]]:
    """Elementary-stream heads of every classified stream in a TS or raw ES file."""
    if src.kind == "ts":
        out = []
        for st, blob in ts_scan(src).es:
            cls = es_class(st, blob)
            if cls != "other" and blob:
                out.append((cls, sync_align(cls, blob)))
        return out
    if src.kind.startswith("es:"):
        cls = src.kind[3:]
        out = []
        offsets = [0] + [int(src.size * f) for f in (0.33, 0.66) if src.size > 4 * RAW_ES_FIRST]
        for i, offset in enumerate(offsets):
            blob = src.read(offset, RAW_ES_FIRST if i == 0 else RAW_ES_LATER)
            out.append((cls, sync_align(cls, blob)))
        return out
    return []


def x_es(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Elementary-stream heads of class `arg` (2 KiB, 8 KiB and the whole window), aligned to the first start code or syncword."""
    out = []
    for cls, blob in es_blobs(src):
        if cls != arg or not blob:
            continue
        for size in ES_HEAD_SIZES:
            if size < len(blob):
                out.append((f"es_{cls}_{size}", blob[:size]))
        out.append((f"es_{cls}", blob))
    return out


def cut_frames(cls: str, blob: bytes) -> list[bytes]:
    pattern = SYNC_PATTERNS[cls]
    starts = [m.start() for m in pattern.finditer(blob[: FRAME_MAX * (FRAMES_PER_BLOB + 2)])]
    frames = []
    for a, b in zip(starts, starts[1:]):
        if 4 <= b - a <= FRAME_MAX:
            frames.append(blob[a:b])
        if len(frames) >= FRAMES_PER_BLOB:
            break
    return frames


def x_frames(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """First frames of an audio class, cut at the next syncword (no per-codec length parsing)."""
    out = []
    for cls, blob in es_blobs(src):
        if cls == arg and arg in SYNC_PATTERNS:
            out += [(f"frame_{cls}", f) for f in cut_frames(cls, blob)]
    return out


def annexb_nals(blob: bytes) -> list[bytes]:
    starts = [m.end() for m in re.finditer(rb"\x00\x00\x01", blob)]
    nals = []
    for a, b in zip(starts, starts[1:] + [len(blob) + 3]):
        nal = blob[a : b - 3] if b <= len(blob) else blob[a:]
        nal = nal.rstrip(b"\x00")
        if nal:
            nals.append(nal)
    return nals


def nal_type(cls: str, nal: bytes) -> int:
    return (nal[0] >> 1) & 0x3F if cls == "hevc" else nal[0] & 0x1F


def x_nal(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """NAL units (no start code), the first two of each NAL type, from Annex B streams or avcC/hvcC."""
    out: list[tuple[str, bytes]] = []
    for cls, blob in es_blobs(src):
        if cls != arg:
            continue
        seen: dict[int, int] = {}
        for nal in annexb_nals(blob[: ES_FIRST_BYTES]):
            if nal[0] & 0x80 or len(nal) > NAL_MAX:
                continue
            t = nal_type(cls, nal)
            if seen.get(t, 0) < NAL_PER_TYPE:
                seen[t] = seen.get(t, 0) + 1
                out.append((f"nal{t}", nal))
    if src.kind == "mp4":
        out += [(label, nal) for label, nal in mp4_param_sets(src) if label.startswith(arg)]
    return [(label.split(":", 1)[-1] if ":" in label else label, nal) for label, nal in out]


def unescape_rbsp(data: bytes) -> bytes:
    return data.replace(b"\x00\x00\x03", b"\x00\x00")


def sei_t35_payloads(src: Source) -> list[bytes]:
    out = []
    for cls, blob in es_blobs(src):
        if cls not in ("avc", "hevc"):
            continue
        for nal in annexb_nals(blob[: ES_FIRST_BYTES]):
            header = 2 if cls == "hevc" else 1
            t = nal_type(cls, nal)
            if (cls == "avc" and t != 6) or (cls == "hevc" and t not in (39, 40)):
                continue
            rbsp = unescape_rbsp(nal[header:])
            i = 0
            while i + 2 <= len(rbsp) and len(out) < SEI_PER_FILE * 4:
                ptype = 0
                while i < len(rbsp) and rbsp[i] == 0xFF:
                    ptype += 255
                    i += 1
                if i >= len(rbsp):
                    break
                ptype += rbsp[i]
                i += 1
                psize = 0
                while i < len(rbsp) and rbsp[i] == 0xFF:
                    psize += 255
                    i += 1
                if i >= len(rbsp):
                    break
                psize += rbsp[i]
                i += 1
                if ptype == 4 and psize and i + psize <= len(rbsp):
                    out.append(rbsp[i : i + psize])
                i += psize
    return out[:SEI_PER_FILE * 4]


GA94_PREFIX = b"\xb5\x00\x31GA94\x03"


def x_sei_t35(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """ITU-T T.35 SEI user-data payloads (type 4), the unit AFD/bar-data/HDR10+ parsers read."""
    return [("t35", p) for p in sei_t35_payloads(src)[:SEI_PER_FILE]]


def x_cc_data(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """The cc_data() structure inside ATSC A/53 GA94 user data."""
    return [("ccdata", p[len(GA94_PREFIX) :]) for p in sei_t35_payloads(src) if p.startswith(GA94_PREFIX)][:SEI_PER_FILE]


# ------------------------------------------------------------ descriptor loops


def section_loops(sec: bytes) -> list[tuple[str, bytes]]:
    tid = sec[0]
    end = len(sec) - CRC_LEN
    out: list[tuple[str, bytes]] = []

    def at(lo: int, length_at: int) -> int | None:
        if length_at + 2 > end:
            return None
        length = ((sec[length_at] & 15) << 8) | sec[length_at + 1]
        if length_at + 2 + length > end:
            return None
        out.append((f"loop{tid:02x}", sec[length_at + 2 : length_at + 2 + length]))
        return length_at + 2 + length

    if tid == PMT_TABLE_ID and len(sec) >= PMT_FIXED + CRC_LEN:
        nxt = at(0, 10)
        while nxt is not None and nxt + 5 <= end:
            nxt = at(0, nxt + 3)
    elif tid in (0x42, 0x46) and len(sec) >= 11 + CRC_LEN:
        i = 11
        while i + 5 <= end:
            nxt = at(0, i + 3)
            if nxt is None:
                break
            i = nxt
    elif tid in (0x40, 0x41):
        nxt = at(0, 8)
        if nxt is not None and nxt + 2 <= end:
            i = nxt + 2
            while i + 6 <= end:
                nxt = at(0, i + 4)
                if nxt is None:
                    break
                i = nxt
    elif tid == 0x4A:
        nxt = at(0, 8)
        if nxt is not None and nxt + 2 <= end:
            i = nxt + 2
            while i + 6 <= end:
                nxt = at(0, i + 4)
                if nxt is None:
                    break
                i = nxt
    elif 0x4E <= tid <= 0x6F and len(sec) >= 14 + CRC_LEN:
        i = 14
        while i + 12 <= end:
            nxt = at(0, i + 10)
            if nxt is None:
                break
            i = nxt
    elif tid == 0x01:
        out.append(("loop01", sec[8:end]))
    elif tid == 0x73 and len(sec) >= 10 + CRC_LEN:
        at(0, 8)
    return [(label, loop) for label, loop in out if loop]


def split_descriptors(loop: bytes) -> list[tuple[int, bytes]]:
    out = []
    i = 0
    while i + 2 <= len(loop):
        length = loop[i + 1]
        if i + 2 + length > len(loop):
            break
        out.append((loop[i], loop[i : i + 2 + length]))
        i += 2 + length
    return out


def x_ts_desc(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Descriptor loops of PMT/SDT/NIT/BAT/EIT/CAT/TOT sections; `arg` is `loops` or `single`."""
    out = []
    kinds: dict[str, int] = {}
    tags: dict[int, int] = {}
    for tid, _, _, _, _, sec in ts_scan(src).sections:
        for label, loop in section_loops(sec):
            if arg == "loops":
                if kinds.get(label, 0) < DESC_LOOPS_PER_KIND:
                    kinds[label] = kinds.get(label, 0) + 1
                    out.append((label, loop))
            else:
                for tag, desc in split_descriptors(loop):
                    if tags.get(tag, 0) < DESC_SINGLE_PER_TAG:
                        tags[tag] = tags.get(tag, 0) + 1
                        out.append((f"desc{tag:02x}", desc))
    return out


DVB_TEXT_TAGS = (0x40, 0x47, 0x48, 0x4D)


def x_dvb_text(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """DVB text strings (name/provider/event fields) out of network, bouquet, service and event descriptors."""
    out = []
    for tid, _, _, _, _, sec in ts_scan(src).sections:
        for _, loop in section_loops(sec):
            for tag, desc in split_descriptors(loop):
                body = desc[2:]
                if tag in (0x40, 0x47) and body:
                    out.append(("text", body))
                elif tag == 0x48 and len(body) >= 3:
                    n = body[1]
                    out.append(("text", body[2 : 2 + n]))
                    if 2 + n < len(body):
                        m = body[2 + n]
                        out.append(("text", body[3 + n : 3 + n + m]))
                elif tag == 0x4D and len(body) >= 5:
                    n = body[3]
                    out.append(("text", body[4 : 4 + n]))
                    if 4 + n < len(body):
                        m = body[4 + n]
                        out.append(("text", body[5 + n : 5 + n + m]))
    return [(label, text) for label, text in out if text]


# --------------------------------------------------------------------- MP4

MP4_SNIFF_TYPES = frozenset(
    [b"ftyp", b"moov", b"moof", b"styp", b"sidx", b"mdat", b"free", b"skip", b"wide", b"pnot", b"emsg", b"mfra", b"meta", b"prft", b"ssix", b"pdin"]
)
SIMPLE_CONTAINERS = frozenset(
    [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"dinf", b"edts", b"mvex", b"moof", b"traf", b"sinf", b"schi", b"rinf", b"iprp", b"ipco", b"grpl", b"tref", b"trgr", b"strk", b"mfra", b"udta", b"ilst", b"wave", b"gmhd"]
)
FULLBOX_CONTAINERS = {b"dref": 8, b"iref": 4}
HANDLER_OFFSET = 8
HANDLER_LEN = 4
STSD_ENTRIES_AT = 8


@dataclass
class BoxNode:
    kind: bytes
    start: int
    size: int
    header: int


def box_at(buf: bytes, off: int, end: int) -> tuple[bytes, int, int] | None:
    if off + BOX_HEADER > end:
        return None
    size = struct.unpack_from(">I", buf, off)[0]
    kind = bytes(buf[off + 4 : off + 8])
    header = BOX_HEADER
    if size == 1:
        if off + BOX_LARGE_HEADER > end:
            return None
        size = struct.unpack_from(">Q", buf, off + 8)[0]
        header = BOX_LARGE_HEADER
    elif size == 0:
        size = end - off
    if size < header or off + size > end:
        return None
    return kind, size, header


def entry_children(buf: bytes, body: int, stop: int, handler: bytes) -> int | None:
    if handler == b"vide" and body + VISUAL_ENTRY_FIELDS <= stop:
        return body + VISUAL_ENTRY_FIELDS
    if handler == b"soun" and body + AUDIO_ENTRY_FIELDS <= stop:
        version = struct.unpack_from(">H", buf, body + SAMPLE_ENTRY_HEAD)[0]
        extra = {0: 0, 1: AUDIO_ENTRY_V1_EXTRA, 2: AUDIO_ENTRY_V2_EXTRA}.get(version, 0)
        return body + AUDIO_ENTRY_FIELDS + extra
    return None


def walk_boxes(buf: bytes, start: int, end: int, state: dict, out: list[BoxNode], depth: int) -> None:
    off = start
    while off < end and len(out) < MP4_NODE_LIMIT and depth < 12:
        found = box_at(buf, off, end)
        if found is None:
            return
        kind, size, header = found
        out.append(BoxNode(kind, off, size, header))
        body = off + header
        stop = off + size
        if kind == b"hdlr" and body + HANDLER_OFFSET + HANDLER_LEN <= stop:
            state["handler"] = bytes(buf[body + HANDLER_OFFSET : body + HANDLER_OFFSET + HANDLER_LEN])
        elif kind in SIMPLE_CONTAINERS:
            inner = dict(state) if kind == b"trak" else state
            if kind == b"trak":
                inner["handler"] = b""
            walk_boxes(buf, body, stop, inner, out, depth + 1)
        elif kind in FULLBOX_CONTAINERS:
            walk_boxes(buf, body + FULLBOX_CONTAINERS[kind], stop, state, out, depth + 1)
        elif kind == b"meta" and body + 8 <= stop:
            skip = 0 if buf[body + 4 : body + 8] == b"hdlr" else FULLBOX_EXTRA
            walk_boxes(buf, body + skip, stop, state, out, depth + 1)
        elif kind == b"iinf" and body + 5 <= stop:
            walk_boxes(buf, body + FULLBOX_EXTRA + (2 if buf[body] == 0 else 4), stop, state, out, depth + 1)
        elif kind == b"stsd" and body + STSD_ENTRIES_AT <= stop:
            pos = body + STSD_ENTRIES_AT
            while pos < stop:
                entry = box_at(buf, pos, stop)
                if entry is None:
                    break
                ek, esize, ehead = entry
                out.append(BoxNode(ek, pos, esize, ehead))
                child = entry_children(buf, pos + ehead, pos + esize, state.get("handler", b""))
                if child is not None:
                    walk_boxes(buf, child, pos + esize, state, out, depth + 2)
                pos += esize
        off += size


def mp4_top(src: Source) -> list[tuple[bytes, int, int]]:
    out = []
    off = 0
    while off < src.size and len(out) < MP4_TOP_LIMIT:
        head = src.read(off, BOX_LARGE_HEADER)
        if len(head) < BOX_HEADER:
            break
        size = struct.unpack_from(">I", head, 0)[0]
        kind = head[4:8]
        if size == 1 and len(head) >= BOX_LARGE_HEADER:
            size = struct.unpack_from(">Q", head, 8)[0]
        elif size == 0:
            size = src.size - off
        if size < BOX_HEADER:
            break
        out.append((kind, off, min(size, src.size - off)))
        off += size
    return out


@dataclass
class Mp4Scan:
    top: list[tuple[bytes, int, int]]
    records: list[tuple[bytes, bytes]]
    init: bytes
    fragments: list[bytes]
    whole: bytes
    avcc: list[tuple[str, bytes]]


_MP4_CACHE: dict[pathlib.Path, Mp4Scan] = {}


def mp4_scan(src: Source) -> Mp4Scan:
    cached = _MP4_CACHE.get(src.path)
    if cached is not None:
        return cached
    top = mp4_top(src)
    loaded: list[tuple[bytes, bytes]] = []
    init = bytearray()
    fragments: list[bytes] = []
    moov_seen = False
    frag_open = None
    for idx, (kind, off, size) in enumerate(top):
        if kind in (b"ftyp", b"styp", b"sidx", b"emsg", b"prft", b"pdin") and size <= MP4_NESTED_MAX:
            data = src.read(off, size)
            loaded.append((kind, data))
            if kind == b"ftyp" and not moov_seen:
                init += data
        elif kind == b"moov" and size <= MP4_MOOV_MAX:
            data = src.read(off, size)
            loaded.append((kind, data))
            init += data
            moov_seen = True
        elif kind == b"meta" and size <= MP4_MOOV_MAX:
            loaded.append((kind, src.read(off, size)))
        elif kind == b"moof" and size <= MP4_FRAG_MAX and len(fragments) < MP4_FRAGMENTS:
            moof = src.read(off, size)
            loaded.append((kind, moof))
            nxt = top[idx + 1] if idx + 1 < len(top) else None
            if nxt and nxt[0] == b"mdat":
                if nxt[2] + size <= MP4_FRAG_MAX:
                    fragments.append(moof + src.read(nxt[1], nxt[2]))
                else:
                    stub = src.read(nxt[1], MP4_MDAT_STUB)
                    fragments.append(moof + struct.pack(">I", len(stub)) + stub[4:])
            else:
                fragments.append(moof)
    whole = b""
    if src.size <= MP4_WHOLE_FILE_MAX:
        whole = src.read_all(MP4_WHOLE_FILE_MAX)
    records: list[tuple[bytes, bytes]] = []
    avcc: list[tuple[str, bytes]] = []
    per_type: dict[bytes, int] = {}
    seen: set[str] = set()
    for kind, data in loaded:
        nodes: list[BoxNode] = []
        walk_boxes(data, 0, len(data), {"handler": b""}, nodes, 0)
        for node in nodes:
            if node.size > MP4_NESTED_MAX:
                continue
            raw = data[node.start : node.start + node.size]
            h = digest(raw)
            if per_type.get(node.kind, 0) >= MP4_PER_TYPE or h in seen:
                if node.kind in (b"avcC", b"hvcC") and len(avcc) < 8 and h not in seen:
                    seen.add(h)
                    avcc.append(("avc" if node.kind == b"avcC" else "hevc", raw))
                continue
            seen.add(h)
            per_type[node.kind] = per_type.get(node.kind, 0) + 1
            records.append((node.kind, raw))
            if node.kind in (b"avcC", b"hvcC"):
                avcc.append(("avc" if node.kind == b"avcC" else "hevc", raw))
    ordered: list[tuple[bytes, bytes]] = []
    by_type: dict[bytes, list[bytes]] = {}
    for kind, raw in records:
        by_type.setdefault(kind, []).append(raw)
    for r in range(MP4_PER_TYPE):
        for kind in by_type:
            if r < len(by_type[kind]):
                ordered.append((kind, by_type[kind][r]))
    result = Mp4Scan(top, ordered, bytes(init), fragments, whole, avcc)
    _MP4_CACHE.clear()
    _MP4_CACHE[src.path] = result
    return result


def length_prefixed(body: bytes, at: int, count: int) -> tuple[list[bytes], int]:
    out = []
    for _ in range(count):
        if at + 2 > len(body):
            break
        n = struct.unpack_from(">H", body, at)[0]
        out.append(body[at + 2 : at + 2 + n])
        at += 2 + n
    return out, at


def mp4_param_sets(src: Source) -> list[tuple[str, bytes]]:
    """SPS/PPS/VPS NAL units out of avcC and hvcC records."""
    out = []
    for cls, raw in mp4_scan(src).avcc:
        body = raw[BOX_HEADER:]
        if cls == "avc" and len(body) > 6:
            sps, at = length_prefixed(body, 6, body[5] & 0x1F)
            pps, _ = length_prefixed(body, at + 1, body[at] if at < len(body) else 0)
            out += [("avc:nal", n) for n in sps + pps if n]
        elif cls == "hevc" and len(body) > 23:
            at = 23
            for _ in range(body[22]):
                if at + 3 > len(body):
                    break
                nals, at = length_prefixed(body, at + 3, struct.unpack_from(">H", body, at + 1)[0])
                out += [("hevc:nal", n) for n in nals if n]
    return out


def x_mp4_box(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Whole boxes (header included), the first three of each type at any depth; `arg` is `*` or a comma list."""
    wanted = None if arg == "*" else {t.encode() for t in arg.split(",")}
    return [(f"box_{k.decode('latin1').strip()}", raw) for k, raw in mp4_scan(src).records if wanted is None or k in wanted]


def x_mp4_body(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Box bodies (header stripped) of the listed types."""
    wanted = {t.encode() for t in arg.split(",")}
    out = []
    for k, raw in mp4_scan(src).records:
        if k in wanted:
            head = BOX_LARGE_HEADER if struct.unpack_from(">I", raw, 0)[0] == 1 else BOX_HEADER
            out.append((f"body_{k.decode('latin1').strip()}", raw[head:]))
    return out


def x_mp4_init(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """The initialisation segment: ftyp plus moov, no media."""
    scan = mp4_scan(src)
    return [("init", scan.init)] if scan.init else []


def x_mp4_frag(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Movie fragments (moof plus its mdat, the mdat cut to a valid stub when large)."""
    return [("frag", f) for f in mp4_scan(src).fragments]


def x_mp4_file(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """A whole small file, else init plus the first fragment, else ftyp and moov."""
    scan = mp4_scan(src)
    out = []
    if scan.whole:
        out.append(("file", scan.whole))
    elif scan.init and scan.fragments:
        out.append(("initfrag", scan.init + scan.fragments[0]))
    if scan.init and len(scan.init) <= MP4_WHOLE_FILE_MAX:
        out.append(("init", scan.init))
    return out


def x_mp4_asc(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """AudioSpecificConfig bytes from `esds` DecoderSpecificInfo descriptors."""
    out = []
    for kind, raw in mp4_scan(src).records:
        if kind != b"esds":
            continue
        body = raw[BOX_HEADER + FULLBOX_EXTRA :]
        info = esds_info(body, 0)
        if info:
            out.append(("asc", info))
    return out


def esds_info(buf: bytes, depth: int) -> bytes | None:
    i = 0
    while i + 2 <= len(buf) and depth < 4:
        tag = buf[i]
        i += 1
        length = 0
        for _ in range(4):
            if i >= len(buf):
                return None
            b = buf[i]
            i += 1
            length = (length << 7) | (b & 0x7F)
            if not b & 0x80:
                break
        payload = buf[i : i + length]
        if tag == 0x05:
            return payload
        if tag == 0x03 and len(payload) >= 3:
            flags = payload[2]
            skip = 3 + (2 if flags & 0x80 else 0) + ((1 + payload[3]) if flags & 0x40 and len(payload) > 3 else 0) + (2 if flags & 0x20 else 0)
            found = esds_info(payload[skip:], depth + 1)
        elif tag == 0x04 and len(payload) >= 13:
            found = esds_info(payload[13:], depth + 1)
        else:
            found = None
        if found:
            return found
        i += length
    return None


def x_mp4_cenc(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """senc/saiz/saio bodies after their version/flags, prefixed with iv size, version and flags byte."""
    out = []
    for kind, raw in mp4_scan(src).records:
        if kind not in (b"senc", b"saiz", b"saio") or len(raw) < BOX_HEADER + FULLBOX_EXTRA:
            continue
        body = raw[BOX_HEADER:]
        version, flags = body[0], body[3]
        for iv in ((8, 16) if kind == b"senc" else (0,)):
            out.append((f"cenc_{kind.decode()}", bytes([iv, version, flags]) + body[FULLBOX_EXTRA:]))
    return out


SELECTOR_ARM = re.compile(r"^ {8}(\d+) => \{", re.M)
FOURCC_LITERAL = re.compile(rb'b"([ -~]{4})"')
FOURCC_TABLE = re.compile(r"const FOURCCS: &\[&\[u8; 4\]\] = &\[(.*?)\];", re.S)


def selector_arms(target_source: str) -> dict[int, list[bytes]]:
    table = FOURCC_TABLE.search(target_source)
    if table:
        names = re.findall(r'b"([ -~]{4})"', table.group(1))
        return {i: [n.encode()] for i, n in enumerate(names)}
    marks = list(SELECTOR_ARM.finditer(target_source))
    arms: dict[int, list[bytes]] = {}
    for m, nxt in zip(marks, marks[1:] + [None]):
        text = target_source[m.end() : nxt.start() if nxt else len(target_source)]
        arms[int(m.group(1))] = sorted(set(FOURCC_LITERAL.findall(text.encode())))
    return arms


def x_mp4_arm(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """For a selector-byte target: the selector of each arm followed by the body of a box that arm parses.

    The arms are read from the target's own source (`arg` is its path), so the table stays in step.
    """
    arms = selector_arms(pathlib.Path(arg).read_text())
    by_type: dict[bytes, list[bytes]] = {}
    for kind, raw in mp4_scan(src).records:
        head = BOX_LARGE_HEADER if struct.unpack_from(">I", raw, 0)[0] == 1 else BOX_HEADER
        by_type.setdefault(kind, []).append(raw[head:])
    out = []
    for r in range(MP4_PER_TYPE):
        for sel, types in sorted(arms.items()):
            for t in types:
                bodies = by_type.get(t, [])
                if r < len(bodies):
                    out.append((f"arm{sel}_{t.decode()}", bytes([sel]) + bodies[r]))
    return out


# ---------------------------------------------------------------- Matroska

EBML_MASTERS = frozenset(
    [0x18538067, 0x1F43B675, 0x1654AE6B, 0xAE, 0xE0, 0xE1, 0x1549A966, 0x1C53BB6B, 0x1254C367, 0x1043A770, 0x1941A469, 0xA0, 0x114D9B74, 0x6D80, 0x7373, 0x63C0, 0x45B9, 0xB6, 0xBB, 0x61A7, 0x61]
)
EBML_HEADER_ID = 0x1A45DFA3
EBML_CLUSTER_ID = 0x1F43B675


def vint(buf: bytes, off: int, keep_marker: bool) -> tuple[int, int, bool] | None:
    if off >= len(buf):
        return None
    first = buf[off]
    length = 1
    mask = 0x80
    while length <= EBML_MAX_SIZE and not first & mask:
        length += 1
        mask >>= 1
    if length > EBML_MAX_SIZE or off + length > len(buf):
        return None
    value = first if keep_marker else first & (mask - 1)
    unknown = (first & (mask - 1)) == mask - 1
    for b in buf[off + 1 : off + length]:
        value = (value << 8) | b
        unknown = unknown and b == 0xFF
    return value, length, unknown


def ebml_walk(buf: bytes, start: int, end: int, out: list, depth: int) -> None:
    off = start
    while off < end and len(out) < MKV_NODE_LIMIT and depth < 8:
        ident = vint(buf, off, True)
        if ident is None or ident[1] > EBML_MAX_ID:
            return
        size = vint(buf, off + ident[1], False)
        if size is None:
            return
        header = ident[1] + size[1]
        length = size[0]
        stop = end if size[2] or off + header + length > end else off + header + length
        out.append((ident[0], off, header, stop))
        if ident[0] in EBML_MASTERS:
            ebml_walk(buf, off + header, stop, out, depth + 1)
        off = stop


def x_mkv_elem(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """The first three elements of every id (header included); a Cluster is cut to a short valid stub."""
    data = src.read_all(MKV_SCAN_BYTES)
    nodes: list = []
    ebml_walk(data, 0, len(data), nodes, 0)
    seen: dict[int, int] = {}
    out = []
    for ident, off, header, stop in nodes:
        if seen.get(ident, 0) >= MKV_PER_ID:
            continue
        raw = data[off:stop]
        if ident == EBML_CLUSTER_ID and len(raw) > MKV_CLUSTER_STUB:
            raw = data[off : off + MKV_CLUSTER_STUB]
        if len(raw) > MKV_ELEMENT_MAX:
            continue
        seen[ident] = seen.get(ident, 0) + 1
        out.append((f"ebml{ident:x}", raw))
        if ident in EBML_MASTERS and header < len(raw):
            out.append((f"ebmlbody{ident:x}", raw[header:]))
    return out


def x_mkv_file(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Whole small file or head slices (best-effort readers take a truncated stream)."""
    out = []
    for size in MKV_HEADS:
        data = src.read(0, size)
        if data:
            out.append((f"head{len(data)}", data))
    return out


# --------------------------------------------------------------------- FLV


def flv_tags(data: bytes) -> list[tuple[int, int, int]]:
    out = []
    off = FLV_HEADER + FLV_PREV_SIZE
    while off + FLV_TAG_HEADER <= len(data) and len(out) < FLV_TAG_LIMIT:
        size = int.from_bytes(data[off + 1 : off + 4], "big")
        total = FLV_TAG_HEADER + size + FLV_PREV_SIZE
        if off + total > len(data):
            break
        out.append((data[off] & 0x1F, off, total))
        off += total
    return out


def x_flv_head(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """The file header plus the first 1, 4 and 16 whole tags."""
    data = src.read_all(FLV_SCAN_BYTES)
    tags = flv_tags(data)
    out = [("hdr", data[: FLV_HEADER + FLV_PREV_SIZE])]
    for n in FLV_HEAD_TAGS:
        if len(tags) >= n:
            last = tags[n - 1]
            out.append((f"head{n}", data[: last[1] + last[2]]))
    return out


def x_flv_tag(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Single tags (with trailing size) by tag type; `arg` is `all` or `script` (the body only)."""
    data = src.read_all(FLV_SCAN_BYTES)
    seen: dict[int, int] = {}
    out = []
    for kind, off, total in flv_tags(data):
        if seen.get(kind, 0) >= FLV_PER_KIND:
            continue
        seen[kind] = seen.get(kind, 0) + 1
        if arg == "script":
            if kind == 18:
                out.append(("script", data[off + FLV_TAG_HEADER : off + total - FLV_PREV_SIZE]))
        else:
            out.append((f"tag{kind}", data[off : off + total]))
    return out


# ----------------------------------------------------------- Program Stream

PACK_START = b"\x00\x00\x01\xba"


def x_ps_head(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Pack-aligned heads and later windows of a Program Stream."""
    data = src.read_all(PS_SCAN_BYTES)
    starts = [m.start() for m in re.finditer(re.escape(PACK_START), data)]
    out = []
    for size in PS_HEADS:
        cuts = [s for s in starts if s <= size]
        end = cuts[-1] if len(cuts) > 1 else min(size, len(data))
        if end:
            out.append((f"head{end}", data[:end]))
    for k in range(1, PS_LATER_WINDOWS + 1):
        if len(starts) > 4 * k:
            a = starts[len(starts) * k // (PS_LATER_WINDOWS + 1)]
            out.append((f"win{k}", data[a : a + PS_LATER_BYTES]))
    return out


def x_ps_pack(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Single packs (pack header through the next pack start)."""
    data = src.read_all(PS_SCAN_BYTES)
    starts = [m.start() for m in re.finditer(re.escape(PACK_START), data)]
    out = []
    for a, b in zip(starts, starts[1:]):
        if len(out) >= PS_PACKS:
            break
        if b - a <= PS_PACK_MAX:
            out.append(("pack", data[a:b]))
    return out


def ps_pes_packets(data: bytes) -> list[tuple[int, bytes]]:
    out = []
    for m in re.finditer(rb"\x00\x00\x01([\xbd\xc0-\xef])", data):
        a = m.start()
        if a + 6 > len(data):
            continue
        length = struct.unpack_from(">H", data, a + 4)[0]
        if length and a + 6 + length <= len(data) and 6 + length <= PS_PES_MAX:
            out.append((data[a + 3], data[a : a + 6 + length]))
    return out


def x_ps_pes(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Whole PES packets, the first three per stream id."""
    seen: dict[int, int] = {}
    out = []
    for sid, pkt in ps_pes_packets(src.read_all(PS_SCAN_BYTES)):
        if seen.get(sid, 0) < PS_PES_PER_ID:
            seen[sid] = seen.get(sid, 0) + 1
            out.append((f"pes{sid:02x}", pkt))
    return out


def x_ps_private1(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """private_stream_1 PES payloads (the sub-stream header onward)."""
    out = []
    for sid, pkt in ps_pes_packets(src.read_all(PS_SCAN_BYTES)):
        if sid == PES_STREAM_PRIVATE1 and len(pkt) > PES_HEADER_FIXED:
            out.append(("ps1", pkt[PES_HEADER_FIXED + pkt[8] :]))
            if len(out) >= PS_PES_PER_ID:
                break
    return out


# --------------------------------------------------------------------- MXF

KLV_PREFIX = b"\x06\x0e\x2b\x34"


def x_mxf_klv(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Whole KLV items (key, BER length, value), the first two per key, small ones only."""
    data = src.read_all(KLV_SCAN_BYTES)
    off = 0
    seen: dict[bytes, int] = {}
    out = []
    count = 0
    while off + KLV_KEY + 1 <= len(data) and count < KLV_ITEM_LIMIT and data[off : off + 4] == KLV_PREFIX:
        count += 1
        first = data[off + KLV_KEY]
        if first < 0x80:
            length, head = first, 1
        else:
            n = first & 0x7F
            if n == 0 or n > 8 or off + KLV_KEY + 1 + n > len(data):
                break
            length, head = int.from_bytes(data[off + KLV_KEY + 1 : off + KLV_KEY + 1 + n], "big"), 1 + n
        end = off + KLV_KEY + head + length
        if end > len(data):
            break
        key = data[off : off + KLV_KEY]
        if seen.get(key, 0) < KLV_PER_KEY and end - off <= KLV_ITEM_MAX:
            seen[key] = seen.get(key, 0) + 1
            out.append((f"klv{key[-8:].hex()}", data[off:end]))
        off = end
    return out


# -------------------------------------------------------------------- text


def x_text(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """A whole text document of class `arg` (m3u8, mpd, cpix, smooth, ttml, vtt, srt, sdp, mabr), else its head."""
    if src.kind != f"text:{arg}":
        return []
    data = src.read_all(TEXT_SOURCE_MAX + 1)
    if len(data) > TEXT_SOURCE_MAX:
        cut = data[:TEXT_HEAD].rfind(b"\n")
        data = data[: cut + 1 if cut > 0 else TEXT_HEAD]
    return [(f"doc_{arg}", data)]


def x_m3u8_lines(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Single tag lines starting with `arg`."""
    if src.kind != "text:m3u8":
        return []
    out = []
    for line in src.read_all(TEXT_SOURCE_MAX).split(b"\n"):
        if line.startswith(arg.encode()):
            out.append(("line", line.rstrip(b"\r")))
            if len(out) >= LINES_PER_FILE:
                break
    return out


def x_bin(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Whole small binary fixtures whose path matches the regex `arg`."""
    if src.kind != "bin" or src.size > BIN_MAX or not re.search(arg, src.rel):
        return []
    return [("bin", src.read_all(BIN_MAX))]


def x_file_head(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Heads of any file at the sizes a prober branches on."""
    out = []
    for size in HEAD_SIZES:
        data = src.read(0, size)
        if data:
            out.append((f"head{len(data)}", data))
    return out


def x_wav_pcm(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """Sample bytes of a WAV data chunk (head and one later window)."""
    if src.kind != "wav":
        return []
    data = src.read_all(1 << 20)
    at = data.find(b"data")
    if at < 0:
        return []
    pcm = data[at + 8 :]
    return [("pcm", pcm[:WAV_PCM_FIRST]), ("pcm", pcm[len(pcm) // 2 : len(pcm) // 2 + WAV_PCM_LATER])]


# -------------------------------------------------------------- UDP and RTP


def pcap_payloads(data: bytes) -> list[bytes]:
    if len(data) < PCAP_GLOBAL:
        return []
    magic = data[:4]
    if magic in (b"\xd4\xc3\xb2\xa1", b"\x4d\x3c\xb2\xa1"):
        endian = "<"
    elif magic in (b"\xa1\xb2\xc3\xd4", b"\xa1\xb2\x3c\x4d"):
        endian = ">"
    else:
        return []
    link = struct.unpack_from(endian + "I", data, 20)[0]
    skip = {1: 14, 113: 16, 0: 4, 101: 0, 108: 4}.get(link)
    if skip is None:
        return []
    out = []
    off = PCAP_GLOBAL
    while off + PCAP_RECORD <= len(data) and len(out) < UDP_PAYLOAD_LIMIT:
        incl = struct.unpack_from(endian + "I", data, off + 8)[0]
        pkt = data[off + PCAP_RECORD : off + PCAP_RECORD + incl]
        off += PCAP_RECORD + incl
        ip = pkt[skip:]
        if link == 1 and len(pkt) > 13 and pkt[12:14] == b"\x81\x00":
            ip = pkt[skip + 4 :]
        if len(ip) < 28 or ip[0] >> 4 != 4 or ip[9] != 17:
            continue
        ihl = (ip[0] & 15) * 4
        total = struct.unpack_from(">H", ip, 2)[0]
        udp_len = struct.unpack_from(">H", ip, ihl + 4)[0]
        out.append(bytes(ip[ihl + 8 : ihl + udp_len if udp_len >= 8 else total]))
    return out


def rtpdump_payloads(data: bytes) -> list[bytes]:
    nl = data.find(b"\n")
    if nl < 0:
        return []
    off = nl + 1 + RTPDUMP_BINARY_HEADER
    out = []
    while off + RTPDUMP_RECORD <= len(data) and len(out) < UDP_PAYLOAD_LIMIT:
        length, plen = struct.unpack_from(">HH", data, off)
        if length < RTPDUMP_RECORD:
            break
        out.append(data[off + RTPDUMP_RECORD : off + RTPDUMP_RECORD + plen])
        off += length
    return out


def proxy_log_payloads(data: bytes) -> list[bytes]:
    """The `.dgrams` proxy log of `private/fixtures/rist/main-profile`: direction byte, 16-bit length, datagram."""
    out = []
    off = 0
    while off + 3 <= len(data) and len(out) < UDP_PAYLOAD_LIMIT:
        (length,) = struct.unpack_from(">H", data, off + 1)
        out.append(data[off + 3 : off + 3 + length])
        off += 3 + length
    return out


def datagrams(src: Source) -> list[bytes]:
    if src.kind == "dgrams":
        return proxy_log_payloads(src.read_all(8 << 20))
    if src.kind == "pcap":
        return pcap_payloads(src.read_all(8 << 20))
    if src.kind == "rtpdump":
        return rtpdump_payloads(src.read_all(8 << 20))
    return []


def sample_datagrams(items: list[bytes]) -> list[bytes]:
    if len(items) <= UDP_FIRST + UDP_SPREAD:
        return items
    step = (len(items) - UDP_FIRST) // UDP_SPREAD
    return items[:UDP_FIRST] + items[UDP_FIRST :: step][:UDP_SPREAD]


def is_rtcp(p: bytes) -> bool:
    return len(p) >= 8 and p[0] >> 6 == 2 and 200 <= p[1] <= 204


def is_rtp(p: bytes) -> bool:
    return len(p) >= RTP_FIXED and p[0] >> 6 == 2 and not 192 <= p[1] <= 223


def rtp_body(p: bytes) -> bytes:
    off = RTP_FIXED + 4 * (p[0] & 15)
    if p[0] & 0x10 and off + 4 <= len(p):
        off += 4 + 4 * struct.unpack_from(">H", p, off + 2)[0]
    return p[off:]


def x_udp(src: Source, arg: str) -> list[tuple[str, bytes]]:
    """UDP/RTP payloads from pcap, rtpdump or a proxy log; `arg` is `rtp`, `rtcp`, `rtp_payload`, `rtp_framed`, `rtp_seqs` or `any`."""
    items = datagrams(src)
    if not items:
        return []
    rtp = [p for p in items if is_rtp(p)]
    if arg == "rtp":
        return [("rtp", p) for p in sample_datagrams(rtp)]
    if arg == "rtcp":
        return [("rtcp", p) for p in sample_datagrams([p for p in items if is_rtcp(p)])]
    if arg == "rtp_payload":
        return [("rtpbody", rtp_body(p)) for p in sample_datagrams(rtp) if len(rtp_body(p)) >= 8]
    if arg == "rtp_framed":
        bodies = [rtp_body(p) for p in rtp if 0 < len(rtp_body(p)) <= RTP_FRAME_BODY_MAX][: RTP_FRAMED_PACKETS * 2]
        out = []
        for i in range(0, len(bodies), RTP_FRAMED_PACKETS):
            group = bodies[i : i + RTP_FRAMED_PACKETS]
            out.append(("framed", bytes([RTP_BUDGET_BYTE]) + b"".join(bytes([len(b)]) + b for b in group)))
        return out
    if arg == "rtp_seqs":
        seqs = b"".join(p[2:4] for p in rtp[:RTP_SEQS])
        return [("seqs", seqs)] if seqs else []
    if arg == "any":
        return [("dgram", p) for p in sample_datagrams(items)]
    return []


# ---------------------------------------------------------------- registry

ES_KINDS = ("ts",) + tuple(f"es:{c}" for c in sorted(set(ES_EXT.values())))
ANY = None

EXTRACTORS: dict[str, tuple] = {
    "ts_pkt": (("ts",), x_ts_pkt),
    "ts_run": (("ts",), x_ts_run),
    "ts_sec": (("ts",), x_ts_sec),
    "ts_pes": (("ts",), x_ts_pes),
    "ts_pes_private1": (("ts",), x_ts_pes_private1),
    "ts_payload": (("ts",), x_ts_payload),
    "ts_desc": (("ts",), x_ts_desc),
    "dvb_text": (("ts",), x_dvb_text),
    "es": (ES_KINDS, x_es),
    "frames": (ES_KINDS, x_frames),
    "nal": (ES_KINDS + ("mp4",), x_nal),
    "sei_t35": (ES_KINDS, x_sei_t35),
    "cc_data": (ES_KINDS, x_cc_data),
    "mp4_box": (("mp4",), x_mp4_box),
    "mp4_body": (("mp4",), x_mp4_body),
    "mp4_init": (("mp4",), x_mp4_init),
    "mp4_frag": (("mp4",), x_mp4_frag),
    "mp4_file": (("mp4",), x_mp4_file),
    "mp4_asc": (("mp4",), x_mp4_asc),
    "mp4_cenc": (("mp4",), x_mp4_cenc),
    "mp4_arm": (("mp4",), x_mp4_arm),
    "mkv_elem": (("mkv",), x_mkv_elem),
    "mkv_file": (("mkv",), x_mkv_file),
    "flv_head": (("flv",), x_flv_head),
    "flv_tag": (("flv",), x_flv_tag),
    "ps_head": (("ps",), x_ps_head),
    "ps_pack": (("ps",), x_ps_pack),
    "ps_pes": (("ps",), x_ps_pes),
    "ps_private1": (("ps",), x_ps_private1),
    "mxf_klv": (("mxf",), x_mxf_klv),
    "text": (ANY, x_text),
    "m3u8_lines": (ANY, x_m3u8_lines),
    "bin": (("bin",), x_bin),
    "file_head": (ANY, x_file_head),
    "wav_pcm": (("wav",), x_wav_pcm),
    "udp": (("pcap", "rtpdump", "dgrams"), x_udp),
}


# ------------------------------------------------------- classification

SKIP_EXT = frozenset(
    [".md", ".txt", ".csv", ".py", ".sh", ".log", ".json", ".tsv", ".docx", ".pdf", ".yuv", ".framemd5", ".js", ".prom", ".pem", ".der", ".odf", ".mpp", ".png", ".jp2", ".jpg", ".hex", ".toml", ".yml", ".yaml", ".lock", ".sha256", ".oracle"]
)
SKIP_NAMES = frozenset(["LICENSE", "NOTICE", "notice", "PROVENANCE.md", "README", "COPYING"])
MP4_EXT = frozenset([".mp4", ".m4a", ".m4v", ".m4s", ".mov", ".heic", ".heif", ".avif", ".jxl", ".cmfv", ".cmfa", ".3gp"])
PCAP_MAGIC = (b"\xd4\xc3\xb2\xa1", b"\xa1\xb2\xc3\xd4", b"\x4d\x3c\xb2\xa1", b"\xa1\xb2\x3c\x4d")


def classify(path: pathlib.Path, head: bytes, size: int) -> str | None:
    ext = path.suffix.lower()
    if path.name in SKIP_NAMES or ext in SKIP_EXT or size == 0:
        return None
    if head[:4] == b"\x1a\x45\xdf\xa3":
        return "mkv"
    if head[:3] == b"FLV":
        return "flv"
    if head[:4] == b"\x00\x00\x01\xba":
        return "ps"
    if head[:4] == KLV_PREFIX:
        return "mxf"
    if ext == ".dgrams":
        return "dgrams"
    if head[:9] == b"#!rtpplay" or ext == ".rtpdump":
        return "rtpdump"
    if head[:4] in PCAP_MAGIC:
        return "pcap"
    if head[:4] == b"RIFF" and head[8:12] == b"WAVE":
        return "wav"
    if len(head) >= 8 and head[4:8] in MP4_SNIFF_TYPES and struct.unpack_from(">I", head, 0)[0] >= BOX_HEADER:
        return "mp4"
    if ext in MP4_EXT:
        return "mp4"
    text = head[:2048].lstrip(b"\xef\xbb\xbf \t\r\n")
    if text.startswith(b"#EXTM3U"):
        return "text:m3u8"
    if text.startswith(b"WEBVTT"):
        return "text:vtt"
    if ext in (".srt",):
        return "text:srt"
    if text.startswith(b"v=0") or ext in (".sdp", ".sdpfrag"):
        return "text:sdp"
    if text.startswith(b"<"):
        if b"<CPIX" in head[:4096] or b":CPIX" in head[:4096]:
            return "text:cpix"
        if b"<MPD" in head[:4096]:
            return "text:mpd"
        if b"SmoothStreamingMedia" in head[:4096]:
            return "text:smooth"
        if re.search(rb"<(\w+:)?tt[\s>]", head[:4096]):
            return "text:ttml"
        if b"Multicast" in head[:4096]:
            return "text:mabr"
        return None
    if ext in ES_EXT:
        return f"es:{ES_EXT[ext]}"
    if ext in (".ts", ".m2ts", ".mts", ".tp", ".trp", ".mpg") or ext == "":
        if ts_lattice(head):
            return "ts"
        if ext == ".mpg" and head[:4] == b"\x00\x00\x01\xb3":
            return "es:mpeg2v"
    if ext == ".bin":
        return "bin"
    return "other"


def ts_lattice(head: bytes) -> bool:
    for stride in TS_STRIDES:
        for phase in range(min(stride, max(0, len(head) - stride * TS_LATTICE_PROBES))):
            if all(head[phase + k * stride] == TS_SYNC for k in range(TS_LATTICE_PROBES)):
                return True
    return False


def enumerate_sources(root: pathlib.Path, origin: str, base: pathlib.Path) -> list[Source]:
    out = []
    for path in sorted(p for p in root.rglob("*") if p.is_file()):
        size = path.stat().st_size
        with open(path, "rb") as handle:
            head = handle.read(204 * (TS_LATTICE_PROBES + 2) + 204)
        kind = classify(path, head, size)
        if kind is None:
            continue
        out.append(Source(path, path.relative_to(base).as_posix(), origin, size, kind))
    return out
