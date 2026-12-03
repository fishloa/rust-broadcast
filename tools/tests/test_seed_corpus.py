"""Tests for fuzz/seed-corpus.py and its extractors (fuzz/seed_extract.py, fuzz/seed_targets.py).

Every extractor is exercised on a small committed public fixture, so the tests pass with and
without the private checkout (`SKIP_PRIVATE_FIXTURES=1`).
"""

import importlib.util
import os
import pathlib
import subprocess
import sys

import pytest

ROOT = pathlib.Path(__file__).resolve().parents[2]
FUZZ = ROOT / "fuzz"
sys.path.insert(0, str(FUZZ))

import seed_extract as ex  # noqa: E402
import seed_targets as st  # noqa: E402

SPEC = importlib.util.spec_from_file_location("seed_corpus", FUZZ / "seed-corpus.py")
sc = importlib.util.module_from_spec(SPEC)
sys.modules["seed_corpus"] = sc
SPEC.loader.exec_module(sc)


def source(rel: str) -> ex.Source:
    path = ROOT / rel
    head = path.read_bytes()[:2048]
    kind = ex.classify(path, head, path.stat().st_size)
    return ex.Source(path, rel, "pub", path.stat().st_size, kind)


def run(out: pathlib.Path, *args: str, skip_private: bool = True) -> subprocess.CompletedProcess:
    env = dict(os.environ)
    if skip_private:
        env["SKIP_PRIVATE_FIXTURES"] = "1"
    return subprocess.run(
        [sys.executable, str(FUZZ / "seed-corpus.py"), "--out", str(out), *args],
        capture_output=True,
        text=True,
        env=env,
        check=False,
    )


def tree(out: pathlib.Path) -> dict[str, bytes]:
    return {str(p.relative_to(out)): p.read_bytes() for p in sorted(out.rglob("*")) if p.is_file()}


def test_every_fuzz_target_is_decided() -> None:
    assert sc.table_problems() == []


def test_check_passes_without_private() -> None:
    result = run(ROOT / "fuzz" / "corpus", "--check")
    assert result.returncode == 0, result.stderr


def test_loud_skip_without_private(tmp_path) -> None:
    result = run(tmp_path, skip_private=True)
    assert result.returncode == 0, result.stderr
    assert "private fixtures skipped" in result.stderr
    assert not any(name.split("/")[-1].startswith("prv-") for name in tree(tmp_path))


def test_output_is_deterministic_and_idempotent(tmp_path) -> None:
    first, second = tmp_path / "a", tmp_path / "b"
    assert run(first).returncode == 0
    assert run(second).returncode == 0
    snapshot = tree(first)
    assert snapshot == tree(second)
    assert run(first).returncode == 0
    assert tree(first) == snapshot


def test_caps_are_respected(tmp_path) -> None:
    assert run(tmp_path).returncode == 0
    for target in st.TARGETS:
        generated = [p for p in (tmp_path / target).glob("*") if p.name.split("-")[0] in ("pub", "prv")]
        limit = st.TARGETS[target].get("max_seed", st.MAX_SEED_BYTES)
        assert len(generated) <= st.MAX_SEEDS, target
        assert sum(p.stat().st_size for p in generated) <= st.TOTAL_BYTES, target
        assert all(0 < p.stat().st_size <= limit for p in generated), target


def test_stale_generated_seed_is_removed(tmp_path) -> None:
    assert run(tmp_path).returncode == 0
    stale = tmp_path / "si_demux" / "pub-stale-0000000000000000"
    stale.write_bytes(b"x")
    assert run(tmp_path).returncode == 0
    assert not stale.exists()


def test_stats_lists_targets_without_seeds(tmp_path) -> None:
    result = run(tmp_path, "--stats")
    assert result.returncode == 0
    assert "targets with no seeds:" in result.stdout
    assert "ci_apdu: no EN 50221 capture exists" in result.stdout


def test_ts_extractors() -> None:
    src = source("fixtures/ts/m6-single.ts")
    assert src.kind == "ts"
    packets = ex.x_ts_pkt(src, "")
    assert packets and all(len(b) == ex.TS_PACKET and b[0] == ex.TS_SYNC for _, b in packets)
    runs = ex.x_ts_run(src, "32")
    assert runs and all(len(b) == 32 * ex.TS_PACKET for _, b in runs)
    sections = ex.x_ts_sec(src, "all")
    assert {b[0] for _, b in sections} >= {0x00, 0x02}
    for _, sec in sections:
        assert len(sec) == 3 + (((sec[1] & 15) << 8) | sec[2])
        assert ex.crc32_fast(sec) == 0 or not sec[1] & 0x80
    assert len({b for _, b in sections}) == len(sections)
    assert ex.x_ts_pes(src, "")
    assert ex.x_ts_desc(src, "loops")
    assert ex.x_ts_desc(src, "single")
    assert ex.x_dvb_text(source("fixtures/ts/france-tnt-pcr.ts"), "")
    assert ex.x_ts_payload(src, "")


def test_es_and_bitstream_extractors() -> None:
    src = source("fixtures/ts/h264-aac.ts")
    video = ex.x_es(src, "avc")
    assert video and video[0][1].startswith(b"\x00\x00\x01")
    nals = ex.x_nal(src, "avc")
    assert {n[0] & 0x1F for _, n in nals} & {7, 8}
    assert ex.x_frames(src, "adts")
    raw = source("fixtures/candidates/h264.annexb")
    assert raw.kind == "es:avc" and ex.x_es(raw, "avc")


def test_mp4_extractors() -> None:
    src = source("fixtures/mp4/cmaf/av-frag.mp4")
    assert src.kind == "mp4"
    types = {label for label, _ in ex.x_mp4_box(src, "*")}
    assert {"box_ftyp", "box_moov", "box_moof"} <= types
    assert ex.x_mp4_init(src, "")[0][1][4:8] == b"ftyp"
    assert ex.x_mp4_frag(src, "")
    assert ex.x_mp4_file(src, "")
    assert ex.x_mp4_body(src, "avcC")
    assert ex.x_mp4_asc(src, "")
    assert ex.x_mp4_cenc(source("fixtures/mp4/h264-aac-frag.mp4"), "") is not None
    arms = ex.x_mp4_arm(src, str(FUZZ / "fuzz_targets" / "isobmff_tier1_boxes.rs"))
    assert all(len(b) >= 1 for _, b in arms)


def test_selector_arms_read_from_target_source() -> None:
    arms = ex.selector_arms((FUZZ / "fuzz_targets" / "isobmff_tier1_boxes.rs").read_text())
    assert arms[0] == [b"chnl"] and arms[1] == [b"dmix"]
    table = ex.selector_arms((FUZZ / "fuzz_targets" / "isobmff_sample_entries.rs").read_text())
    assert table[0] == [b"avc1"]


def test_matroska_flv_ps_mxf_extractors() -> None:
    mkv = source("fixtures/mkv/h264-aac.mkv")
    labels = [label for label, _ in ex.x_mkv_elem(mkv, "")]
    assert "ebml1a45dfa3" in labels and ex.x_mkv_file(mkv, "")
    flv = source("fixtures/flv/av.flv")
    heads = ex.x_flv_head(flv, "")
    assert heads[0][1].startswith(b"FLV") and len(heads) > 1
    assert ex.x_flv_tag(flv, "all")
    ps = source("fixtures/ps/h264-ac3.ps")
    assert ex.x_ps_head(ps, "")[0][1].startswith(b"\x00\x00\x01\xba")
    assert ex.x_ps_pack(ps, "") and ex.x_ps_pes(ps, "")
    mxf = source("fixtures/mxf/op1a-mpeg2-pcm.mxf")
    assert all(b.startswith(b"\x06\x0e\x2b\x34") for _, b in ex.x_mxf_klv(mxf, ""))


def test_text_and_bin_extractors() -> None:
    m3u8 = source("fixtures/hls/handbuilt/daterange-scte35-media.m3u8")
    assert m3u8.kind == "text:m3u8"
    assert ex.x_text(m3u8, "m3u8")[0][1].startswith(b"#EXTM3U")
    assert ex.x_text(m3u8, "mpd") == []
    assert all(b.startswith(b"#EXT-X-DATERANGE") for _, b in ex.x_m3u8_lines(m3u8, "#EXT-X-DATERANGE"))
    vtt = source("fixtures/subtitles/subs.vtt")
    assert ex.x_text(vtt, "vtt")
    assert ex.x_bin(source("fixtures/srt/libsrt-ackack.bin"), "srt/")
    assert ex.x_file_head(vtt, "")


def test_udp_extractors() -> None:
    pcap = source("fixtures/rist/rist-simple-loss25pct-loopback.pcap")
    assert pcap.kind == "pcap"
    assert ex.x_udp(pcap, "rtp") and ex.x_udp(pcap, "rtcp")
    assert all(b[0] >> 6 == 2 for _, b in ex.x_udp(pcap, "rtp"))
    assert ex.x_udp(source("fixtures/rtp/st2022-6-hbrmt-1080i5994-single-frame-loopback.pcap"), "rtp_payload")


def test_wav_and_sei_extractors() -> None:
    assert ex.x_wav_pcm(source("fixtures/audio/pcm-s16le.wav"), "")
    assert ex.x_sei_t35(source("fixtures/ts/h264-aac.ts"), "") is not None


def test_private_root_resolution(tmp_path, monkeypatch) -> None:
    monkeypatch.delenv("SKIP_PRIVATE_FIXTURES", raising=False)
    (tmp_path / "fixtures").mkdir()
    monkeypatch.setenv("RUST_BROADCAST_PRIVATE", str(tmp_path))
    assert sc.private_fixtures_root() == tmp_path / "fixtures"
    monkeypatch.setenv("SKIP_PRIVATE_FIXTURES", "1")
    assert sc.private_fixtures_root() is None
    monkeypatch.delenv("SKIP_PRIVATE_FIXTURES")
    monkeypatch.setenv("RUST_BROADCAST_PRIVATE", str(tmp_path / "absent"))
    assert sc.private_fixtures_root() is None


def test_private_seeds_used_when_present(tmp_path) -> None:
    if os.environ.get("SKIP_PRIVATE_FIXTURES") == "1" or not (ROOT / "private" / "fixtures").is_dir():
        pytest.skip("private fixtures not available")
    result = run(tmp_path, skip_private=False)
    assert result.returncode == 0, result.stderr
    assert any(p.name.startswith("prv-") for p in (tmp_path / "si_demux").iterdir())
