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
    """Elementary-stream heads of class `arg`, aligned to their first start code or syncword."""
    return [(f"es_{cls}", blob) for cls, blob in es_blobs(src) if cls == arg and blob]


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


