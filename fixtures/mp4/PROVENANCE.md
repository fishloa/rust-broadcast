# PROVENANCE


## fMP4 gap oracle

# fMP4 gap-tier fixture oracle (#429–#437)

Real ffmpeg-authored MP4s + the **byte-exact config-box bodies** ffmpeg writes.
Each gate builds its box from the source and must reproduce the body byte-for-byte
(same technique that verified esds/dac3/dec3 in 0.4.1). Bodies below are the bytes
**after** the 8-byte box header; truncated to 64 hex where long.

Regenerate: see the "Regeneration" section below.

## avcC / hvcC value-verification (the #425 follow-up — clean reference)

The vendored ISO/IEC 14496-15:2017 is an image-only scan, so its syntax is read from the rendered pages (`private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2017-avc-hevc-config.md`). The clean
reference is ffmpeg's own muxer (movenc.c) — the byte oracle here, read
against that 2017 transcription.

| box | source mp4 | body (hex) |
|---|---|---|
| `avcC` | `h264-high.mp4` | `0164000dffe100196764000dacd94141fb011000000300100000030320f14299…` |
| `hvcC` | `hevc-main.mp4` | `0101600000009000000000003cf000fcfdf8f800000f0320…` |
| `pasp` | (all video) | present (pixel aspect ratio) |

`avcC[0..4]` = configurationVersion(1), AVCProfileIndication(0x64=100),
profile_compatibility(0), AVCLevelIndication(0x0d=13) — matches the SPS.

## #429 CENC (`cenc.mp4`, scheme cenc-aes-ctr)

| box | len | body (hex) | notes |
|---|---|---|---|
| `tenc` | 32 | `0000000000000108 a7e61c373e219033c21091fa607bf3b8` | default_isProtected=1, IV_size=8, default_KID |
| `schm` | 20 | `00000000 63656e63 00010000` | scheme_type='cenc', version 1.0 |
| `frma` | 12 | `61766331` | original format 'avc1' |
| `senc` | 364 | `00000002 0000000f 298f062baa9886ea …` | sample_count, per-sample IV + subsample ranges |
| `saiz` | 32 | `00000000 00000000 0f 281616…` | default_sample_info_size + per-sample sizes |
| `saio` | 20 | `00000000 00000001 00005da6` | offset to senc aux data |

(No `pssh` — ffmpeg emits it only for a specific DRM system; pssh is
system-specific init data, hand-built from a spec vector.)

## #430 captions

| box | source | notes |
|---|---|---|
| `stpp` | `stpp.mp4` (TTML) | ✅ real fixture (ffmpeg `ttml` encoder) |
| `wvtt`/`vttC` | — | ⚠️ ffmpeg mp4 muxer can't write WebVTT-in-ISOBMFF; no GPAC installed → **spec vector** from ISO/IEC 14496-30 |

## #434 colr / pasp / clap (`colr-hdr.mp4`)

| box | len | body (hex) | notes |
|---|---|---|---|
| `colr` | 19 | `6e636c78 0002 0002 0009 00` | 'nclx' primaries/transfer/matrix + full_range flag |
| `pasp` | — | present | |

## #435 prft / sbgp+sgpd / subs

| box | source | len | body (hex) | notes |
|---|---|---|---|---|
| `prft` | `prft.mp4` | 32 | `01 000018 00000001 edefe3e3a7ae147a 0000000000001c20` | v1, ref_track_ID=1, ntp_timestamp, media_time |
| `sgpd` | `aac-sgpd.mp4` / `opus.mp4` | 26 | `01 000000 726f6c6c 00000002 00000001 ffff` | grouping='roll', roll_distance=-1 |
| `sbgp` | (same) | — | present | sample→group map |

### `aac-prol.mp4` (derived from `aac-sgpd.mp4`)

No encoder writes an audio pre-roll (`prol`) sample group, so this fixture is
`aac-sgpd.mp4` with only the grouping type changed from `roll` to `prol` in
both `sgpd` and `sbgp`, and the description's `roll_distance` changed from
`ffff` (-1, pre-roll by one sample) to `0050` (+80 samples), the positive form
§10.1 requires for `prol`. Every other box and byte is unchanged. It exercises
the reader's `prol` → decoder-pre-roll path.

## #436 AV1 (`av1.mp4`)

| box | len | body (hex) |
|---|---|---|
| `av01` | — | sample entry present |
| `av1C` | 25 | `81000c000a0b000000043cffbc02f80040` |

## #437 Opus / FLAC / VP9

| box | source | len | body (hex) | notes |
|---|---|---|---|---|
| `dOps` | `opus.mp4` | 19 | `00010138 0000bb80 000000…` | v1, channels=1, pre_skip=0x0138, input_sr=0xbb80=48000 |
| `dfLa` | `flac.mp4` | 50 | `00000000 80000022 1200120000…` | FLAC STREAMINFO metadata block |
| `vpcC` | `vp9.mp4` | 20 | `01000000 0014820202020000` | v1, profile/level/bit-depth/chroma |

## #431 AC-4 — UNBLOCKED via ../rust-ac4

Real fixtures from the sibling `rust-ac4` codec repo:
- `./fixtures/mp4/ac4/ac4_2ch.mp4` — real Dolby AC-4 init segment (moov + `ac-4` sample
  entry + `dac4`); the **dac4 oracle**.
- `fixtures/ts/ac4/ac4-channel.ac4` — real AC-4 elementary stream (syncframes/TOC).

| box | len | body (hex) |
|---|---|---|
| `dac4` (AC4SpecificBox = ac4_dsi_v1) | 29 | `20a401400000001fffffffe0010ff88000004200000250100000030080` |

Spec md: `ac4-dac4.md` (ETSI TS 103 190-2 §E.5). The `dac4` body is the `ac4_dsi`
derived from the AC-4 TOC; `rust-ac4`'s `ac4-si` crate parses that TOC (reference).
transmux (samples-in) can take the `dac4` as caller-supplied config (like avcC/esds)
and wrap it in the `ac-4` sample entry; gate = build the entry, re-parse, dac4 body
== oracle byte-for-byte.

## Still blocked (no fixture path)

- **HE-AAC #432** — no `libfdk_aac` in this ffmpeg (default `aac` won't emit SBR/PS).
- **MPEG-H #433** — no encoder and ISO/IEC 23008-3 not vendored.



## Regeneration

# Regenerating the fMP4 gap-tier fixtures

Real ffmpeg-authored MP4s carrying the config boxes the gap-tier features build.
Requires ffmpeg with libx264/libx265/libsvtav1/libopus/flac/libvpx-vp9 + the mp4
muxer's `-encryption_scheme`.

```bash
# avcC / hvcC (from the SPS-fixture TS)
ffmpeg -y -i fixtures/ts/h264/high.ts -c:v copy -f mp4 fixtures/mp4/h264-high.mp4
ffmpeg -y -i fixtures/ts/hevc/main.ts -c:v copy -f mp4 fixtures/mp4/hevc-main.mp4

# #429 CENC (cenc-aes-ctr)
ffmpeg -y -i fixtures/ts/h264/main.ts -c:v copy \
  -encryption_scheme cenc-aes-ctr \
  -encryption_key 76a6c65c5ea762046bd749a2e632ccbb \
  -encryption_kid a7e61c373e219033c21091fa607bf3b8 -f mp4 fixtures/mp4/cenc.mp4

# #1080 audit r05-W6 CENC with a protected *audio* track as well (`encv` +
# `enca`), the shape a real CENC asset has and which the CENC decrypt path
# used to reject outright. ffmpeg's own `-encryption_scheme` encrypts every
# track (key/KID as for cenc.mp4 above), so a single pass produces both, with
# the standard in-`stbl` `senc` layout:
ffmpeg -y -f lavfi -i "testsrc2=size=64x64:rate=10:duration=1" \
  -f lavfi -i "sine=frequency=440:duration=1" \
  -c:v libx264 -preset ultrafast -pix_fmt yuv420p -g 5 -c:a aac -b:a 64k \
  -movflags cmaf+frag_keyframe+empty_moov+default_base_moof av_clear.mp4
ffmpeg -y -i av_clear.mp4 -c copy -encryption_scheme cenc-aes-ctr \
  -encryption_key 76a6c65c5ea762046bd749a2e632ccbb \
  -encryption_kid a7e61c373e219033c21091fa607bf3b8 \
  -f mp4 fixtures/mp4/cenc-av-enca.mp4

# #1080 audit r05-W6 follow-up: a mixed file — one protected track (`encv`) and
# one UNPROTECTED track (`mp4a`) — to test that the unprotected neighbour is
# reported in `Media::skipped`, not dropped silently. `cenc-av-enca.mp4` has
# both tracks protected, so its audio sample entry is rewritten to clear: the
# `enca` four-CC becomes `mp4a` and the audio `sinf` box's type becomes `free`
# (size unchanged, so every other offset is untouched).
python3 - <<'EOF'
d = bytearray(open('cenc-av-enca.mp4', 'rb').read())
i = bytes(d).find(b'enca')
j = bytes(d).find(b'sinf', i)
d[i:i+4] = b'mp4a'
d[j:j+4] = b'free'
open('fixtures/mp4/cenc-mixed-tracks.mp4', 'wb').write(bytes(d))
EOF

# #430 captions (TTML → stpp; wvtt needs GPAC MP4Box, absent → spec vector)
printf 'WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello CMAF\n' > /tmp/cap.vtt
ffmpeg -y -i /tmp/cap.vtt -c:s ttml -f mp4 fixtures/mp4/stpp.mp4

# #434 colr(nclx) / pasp
ffmpeg -y -f lavfi -i testsrc2=size=320x240:rate=25 -frames:v 8 -c:v libx264 -pix_fmt yuv420p \
  -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc -color_range tv \
  -movflags +write_colr -f mp4 fixtures/mp4/colr-hdr.mp4

# #435 prft (fragmented + wallclock) / sgpd+sbgp (roll)
ffmpeg -y -i fixtures/ts/h264-aac.ts -map 0:v:0 -c:v copy \
  -movflags +frag_keyframe+empty_moov+separate_moof -frag_duration 1000000 \
  -write_prft wallclock -f mp4 fixtures/mp4/prft.mp4
ffmpeg -y -i fixtures/ts/h264-aac.ts -map 0:a:0 -c:a copy -f mp4 fixtures/mp4/aac-sgpd.mp4

# #436 AV1
ffmpeg -y -f lavfi -i testsrc2=size=320x240:rate=25 -frames:v 12 -c:v libsvtav1 -f mp4 fixtures/mp4/av1.mp4

# #437 Opus / FLAC / VP9
ffmpeg -y -f lavfi -i "sine=frequency=440:duration=1" -c:a libopus -f mp4 fixtures/mp4/opus.mp4
ffmpeg -y -f lavfi -i "sine=frequency=440:duration=1" -c:a flac   -f mp4 fixtures/mp4/flac.mp4
# vp9.mp4: `-t 0.4` (10 frames at 25 fps). Its `vpcC` box body is the vpcC
# oracle used by transmux/tests/it/codecs_new.rs::vpcc_round_trip_and_fields and
# isobmff/src/vp9.rs::version_1_ffmpeg_oracle_parses_and_round_trips:
#   010000000014820202020000
# (FullBox version 1; profile 0, level 20, bitDepth 8, chromaSubsampling 1,
#  CICP 2/2/2, codecInitializationDataSize 0).
ffmpeg -y -f lavfi -i testsrc2=size=320x240:rate=25 -t 0.4 -c:v libvpx-vp9 -f mp4 fixtures/mp4/vp9.mp4
```

Extract a config-box body: find the fourcc, read the big-endian `u32` size 4 bytes
before it, slice `[i-4 .. i-4+size]`, body = `[8..]`. See the "fMP4 gap oracle" section above.

# #1010 (C9) sidx — real MP4Box -dash onDemand-profile output
ffmpeg -y -f lavfi -i testsrc2=duration=2:size=160x120:rate=25 -preset ultrafast -crf 40 \
  -g 25 -pix_fmt yuv420p -c:v libx264 in.mp4
MP4Box -dash 500 -rap -frag-rap -profile onDemand in.mp4 -out out_dash.mpd
# -> in_dashinit.mp4 carries one full sidx box (2 references). Extract with:
#   MP4Box -diso in_dashinit.mp4 -out in_dashinit.xml   # oracle: SegmentIndexBox attrs
#   python3: find b'sidx', read the big-endian u32 size 4 bytes before it,
#   slice [i-4 .. i-4+size] -> fixtures/mp4/sidx-real.bin (the full sidx box,
#   header included). GPAC's own MP4Box (not this crate) is the independent
#   oracle: reference_ID=1, timescale=12800, 2 references
#   (size=11401/dur=12800/SAP_type=1, size=10306/dur=12800/SAP_type=1).

## AUD-less AVC/HEVC (issue #1080, audit r05-W17)

H.222.0 §2.14.1/§2.17.1 require every AVC/HEVC access unit carried in a TS to
begin with an access unit delimiter. `libx264`/`libx265` do not emit one by
default (`aud=0`), so an MP4 muxed from them carries none — the exact input a
`Mp4Demux → TsMuxStage` remux receives. Kept tiny (15 frames, 320×240, one GOP).

```bash
ffmpeg -y -v error -f lavfi -i "testsrc2=size=320x240:rate=25" -frames:v 15 \
  -c:v libx264 -profile:v high -pix_fmt yuv420p \
  -x264-params "keyint=15:scenecut=0:aud=0" -an -f mp4 fixtures/mp4/noaud/h264-noaud.mp4

ffmpeg -y -v error -f lavfi -i "testsrc2=size=320x240:rate=25" -frames:v 15 \
  -c:v libx265 -profile:v main -pix_fmt yuv420p \
  -x265-params "keyint=15:scenecut=0:aud=0" -an -f mp4 fixtures/mp4/noaud/hevc-noaud.mp4
```

## HEVC VUI timing / frame-rate fixtures (`hevc_vui_*.mp4`)

Real `libx265` streams whose SPS VUI carries specific timing syntax, for the HLS
`FRAME-RATE` derivation (`private/specs-verified/mpeg/transmux/codec/vui-timing-frame-rate.md`). 25 frames,
320x240, source `lavfi testsrc2` (generated, no third-party content). The `field`
files only set the SPS flags (`field_seq_flag`, `frame_field_info_present_flag`);
their pictures are NOT really interlaced. SPS flags verified with
`ffmpeg -v trace ... -bsf:v trace_headers`:

| File | field_seq | frame_field_info | vui_num_units_in_tick / vui_time_scale | HRD | ffprobe avg_frame_rate |
|---|---|---|---|---|---|
| `hevc-vui-hrd.mp4` | 0 | 0 | 1 / 25 | present, `fixed_pic_rate_general_flag[0]=1`, `elemental_duration_in_tc_minus1[0]=0` | 25/1 |
| `hevc-vui-ntsc.mp4` | 0 | 0 | 1001 / 30000 | absent | 30000/1001 |
| `hevc-vui-field.mp4` | 1 | 1 | 1 / 25 | absent | 25/1 |
| `hevc-vui-field-hrd.mp4` | 1 | 1 | 1 / 25 | present (as above) | 25/1 |

```bash
g() { ffmpeg -y -v error -f lavfi -i "testsrc2=size=320x240:rate=$2" -frames:v 25 \
  -c:v libx265 -profile:v main -pix_fmt yuv420p \
  -x265-params "keyint=25:scenecut=0:$3log-level=error" -an -f mp4 fixtures/mp4/$1; }
g hevc-vui-hrd.mp4        25        "hrd=1:vbv-maxrate=2000:vbv-bufsize=2000:"
g hevc-vui-ntsc.mp4       30000/1001 ""
g hevc-vui-field.mp4      25        "field=1:interlace=tff:"
g hevc-vui-field-hrd.mp4  25        "field=1:interlace=tff:hrd=1:vbv-maxrate=2000:vbv-bufsize=2000:"
```

### `hevc-vps-timing.mp4` — real VPS timing (`vps_timing_info_present_flag = 1`)

libx265 never writes VPS timing, so ffmpeg's `hevc_metadata` bitstream filter ("Set VPS and VUI tick
rate") adds it to a real libx265 stream. Verified with `trace_headers` on the output file: VPS
`vps_timing_info_present_flag=1`, `vps_num_units_in_tick=1001`, `vps_time_scale=30000`, `vps_num_hrd_parameters=0`;
SPS VUI `vui_timing_info_present_flag=1` with the same pair (the spec requires them equal). The filter
sets both, so **no real stream with timing in the VPS only exists here** (a VPS-only case is covered by
pure-function tests, `private/specs-verified/mpeg/transmux/codec/hevc-vps-timing.md` §4). The mp4 timebase (`-r`) is irrelevant
to the SPS/VPS content.

```bash
ffmpeg -y -f lavfi -i "testsrc2=size=320x240:rate=25" -frames:v 25 -c:v libx265 -profile:v main -pix_fmt yuv420p \
  -x265-params "keyint=25:scenecut=0:log-level=error" -an -f hevc /tmp/src.hevc
ffmpeg -y -i /tmp/src.hevc -c copy -bsf:v "hevc_metadata=tick_rate=30000/1001" -f hevc /tmp/vps.hevc
ffmpeg -y -r 30000/1001 -i /tmp/vps.hevc -c copy -f mp4 fixtures/mp4/hevc-vps-timing.mp4
```



## Independent oracles

# Independent oracle fixtures (audit r05 W1 / W2 / W7)

"Independent" = a tool that shares no code with this crate (ffmpeg 8.1.2, Bento4 1.6.0.0, pycryptodome 3.23.0).
Every dir has `gen.sh` (deterministic: run twice, byte-identical), tool versions in its PROVENANCE.md, and a recorded `proof.log`.

| # | Fixture (dir) | Claim it proves | Generator | Independent tool(s) | Result |
|---|---|---|---|---|---|
| A1 | `crypto/sample-aes-h264/enc-chained.*` vs `enc-reset.*` | H.264 Sample-AES CBC **chains across the encrypted blocks of a NAL**; IV reset only per NAL | `gen.sh`, `sample_aes_ref.py` | ffmpeg decrypt | chained **10/10** frames = clear; per-block reset **0/10** |
| A2 | `crypto/sample-aes-h264/bento4-sample-aes/clear/` | an independent ENCRYPTOR writes the chained form | `gen-bento4.sh` | Bento4 `mp4hls` SAMPLE-AES (encrypt), ffmpeg (decrypt) | ES byte-identical to python reference (40/40 slice NALs); ffmpeg 10/10 |
| A3 | `crypto/sample-aes-h264/tailprobe-*` | tail rule: block encrypted only if **>16 bytes remain**; exactly-16 tail stays clear | `prep_clear.py` | ffmpeg, Bento4 | `>16`: 10/10 (Bento4 40/40 identical); `>=16`: 0/10 |
| A4 | `crypto/sample-aes-h264/escprobe-*` | encrypted output gets 0x03 emulation prevention where ciphertext has `00 00 0[0-3]`; NAL is unescaped before encrypt | `prep_clear.py` | Bento4 (wire-byte identical), ffmpeg | identical incl. the inserted 03; ffmpeg 10/10 |
| A5 | `crypto/sample-aes-h264/epclear-*` | EP bytes inside the **clear** regions of a slice | - | Bento4, ffmpeg | **NO oracle**: Bento4 double-escapes, ffmpeg emits unescaped NALs; python reference (Apple text) only |
| B1 | `crypto/sample-aes-eac3/enc-reset.*` vs `enc-carried.*` | E-AC-3 (independent syncframes): 16-byte clear leader, whole 16-byte blocks encrypted, partial tail clear, **IV reset every syncframe** | `gen.sh`, `sample_aes_eac3_ref.py` | ffmpeg decrypt (TS) | reset **9/9** audio frames = clear; carried **1/9** |
| B2 | `crypto/sample-aes-eac3/bento4/{ts,packed}/` | independent ENCRYPTOR agrees | `gen-bento4.sh` | Bento4 `mp4hls` (packed + ts) | ES byte-identical to reset reference (13 syncframes); ffmpeg 9/9 on Bento4 TS |
| B3 | (none) | IV carried across an independent + **dependent** syncframes of one access unit | - | none obtainable | **NO oracle**; spec-text (Apple §2.3.1.3) only. Note ffmpeg/Bento4 reset per *independent* syncframe |
| B4 | (none) | AC-3 (non-E) Sample-AES | - | ffmpeg packed path fails on encrypted ac3/ec3 | not built |
| C1 | `mp4/cenc-layouts/enc-default-*` | CENC decrypt with tfhd `base_data_offset` (single, explicit-2-trun, implicit-2-trun) | `gen.sh`, `relayout.py` | Bento4 mp4encrypt (encrypt), mp4decrypt, ffmpeg | mp4decrypt CORRECT 3/3; ffmpeg 115/115 (single, explicit), fails implicit (its limitation) |
| C2 | `mp4/cenc-layouts/enc-base-moof-*` | same with default-base-is-moof | same | same | mp4decrypt CORRECT 3/3; ffmpeg same as C1 |
| C3 | `mp4/cenc-layouts/enc-omit-*` | omit-tfhd-offset: traf 2 base = end of traf 1 data (single / explicit / implicit multi-trun) | same | mp4decrypt, ffmpeg | **NO independent decryptor is correct** (mp4decrypt WRONG audio; ffmpeg wrong audio). Oracle = plaintext == `clear.mp4` (`clear-samples.txt`); layout offsets identical to ffmpeg's own muxer output; ffmpeg reads clear omit 115/115 |
| C4 | `mp4/cenc-layouts/clear-ffmpeg-{default,base-moof,omit}.mp4` | the three addressing forms as a real muxer writes them | `gen.sh` | ffmpeg (writer + reader), mp4dump | all read 115/115; dumps in `layouts.txt` |
| C5 | `mp4/cenc-layouts/*multitrun*`, `enc-*-{explicit,implicit}` | multiple truns per traf, explicit and implicit data offset | `relayout.py` (**hand-split; no tool emits it**) | mp4dump validated; mp4decrypt (default/base_moof only); spec-derived `frag_samples.py` | see C1-C3; implicit unreadable by ffmpeg even in clear |
| C6 | (rejected) ffmpeg `-encryption_scheme` output | - | - | ffmpeg muxer | audio of fragments >= 2 does not decrypt in ffmpeg **or** mp4decrypt; not used as an oracle |

**Claims with NO independent oracle:** A5 (EP inside clear regions), B3 (IV carry across dependent syncframes), B4 (AC-3),
C3 (any decryptor of omit_tfhd_offset+CENC), implicit-trun with ffmpeg, and `saio` semantics for omit (moof-relative,
matching ffmpeg's muxer only).
Corrections to existing repo claims: `crypto/sample-aes/PROVENANCE.md` / `sample_aes::tests::eac3_multi_syncframe_carries_iv`
carry the IV across two **independent** syncframes; ffmpeg and Bento4 reset it there (see B1/B2/B3).



## Notes

# transmux test fixtures

Independent-oracle fixtures for the crypto fixes (audit r05 W1/W2/W7) are indexed in the table above (paths relative to `fixtures/`):
`crypto/sample-aes-h264/`, `crypto/sample-aes-eac3/`, `mp4/cenc-layouts/`, each with a `gen.sh` and a PROVENANCE.md recording tool versions
and evidence. (`crypto/sample-aes/` holds the older E-AC-3 5.1 fixture used by a src unit test.)


## `piff-sample-encrypted.mp4`

A real PIFF-CBC sample-encrypted, fragmented MP4 (audit run 7, W15) —
generated from this workspace's own `fixtures/ts/h264-aac.ts` with Bento4:

```bash
ffmpeg -y -i fixtures/ts/h264-aac.ts -c copy /tmp/base.mp4
mp4fragment /tmp/base.mp4 /tmp/frag.mp4
mp4encrypt --method PIFF-CBC \
  --key 1:0123456789abcdef0123456789abcdef:0123456789abcdef \
  /tmp/frag.mp4 fixtures/mp4/piff-sample-encrypted.mp4
```

Track 1 (video) is PIFF-CBC encrypted: the fragment's `traf` carries the PIFF
"UUID Sample Encryption Box" (`A2394F52-5A9B-4F14-A244-6C427C648DF4`), which
`fragment_looks_encrypted` must recognise. The key/IV are a throwaway
test vector, not secret. Own work — MIT OR Apache-2.0.


## `tref-avcp.mp4`

A progressive MP4 carrying real `tref` (TrackReferenceBox) boxes written by an
independent tool, for the `TrackReferenceBox` round-trip tests (ISO/IEC
14496-12:2026 §8.3.3; the `avcp` reference type is ISO/IEC 14496-15:2017
§5.4.3.3). Generated from this workspace's own `fixtures/ts/h264-aac.ts`:

```bash
ffmpeg -y -i fixtures/ts/h264-aac.ts -t 0.5 -c copy base.mp4
cp base.mp4 fixtures/mp4/tref-avcp.mp4
MP4Box -ref 1:avcp:2 -ref 2:cdsc:1 fixtures/mp4/tref-avcp.mp4   # GPAC 26.07
```

Track 1 (video) carries `tref`>`avcp` -> track 2; track 2 (audio) carries
`tref`>`cdsc` -> track 1. The references are arbitrary (track 2 is not a
parameter set stream); only the box wire form is under test. Own work —
MIT OR Apache-2.0.


## `clap-vs-crop.mp4`

A 1920x1080 H.264 progressive MP4 whose `clap` disagrees with the codec's own
crop, for the `clap` precedence tests (ISO/IEC 14496-12:2026 §12.1.4: `clap`
over-rides the codec-level declarations). The SPS crops 1088 to 1080 rows; the
`clap` written by GPAC is a 1904x1072 aperture at offset 0/0 (so its left/top
edges fall at 8 and 4 within the 1920x1080 sample entry).

```bash
ffmpeg -y -f lavfi -i testsrc=size=1920x1080:rate=25 -frames:v 4 \
  -c:v libx264 -pix_fmt yuv420p -g 2 v.mp4
MP4Box -add v.mp4#video:clap=1904,1,1072,1,0,1,0,1 -new fixtures/mp4/clap-vs-crop.mp4   # GPAC 26.07
```

Synthetic `testsrc` picture, own work — MIT OR Apache-2.0.

## `fuzz-regressions/<target>/crash-*`

Inputs `cargo fuzz` found for the named `isobmff_*` target, kept verbatim as
regression tests in `isobmff/tests/it/fuzz_regressions.rs` (and
`whole_file_round_trip.rs` for `isobmff_whole_file`, whose rewrite helpers live there).
`isobmff_item_reader/crash-d0cd3a9a…` ends inside a top-level header that
declares a `largesize`; `isobmff_damage/crash-a7c557cf…` has a cut `moov` and
an unparseable `sidx`; `isobmff_damage/crash-d7936507…` opens with an `imda`
whose declared size cuts its identifier; `isobmff_whole_file/crash-9b4990ff…` has
two chunks of one track at the same offset, holding samples of different
lengths. Generated by libFuzzer from the workspace's own fuzz
targets, own work — MIT OR Apache-2.0.

## `mpeg4/` — ISO/IEC 14496-14 file format and ALAC

Own work, MIT OR Apache-2.0. Each file is under 10 kB and was generated from
ffmpeg/lavfi and GPAC, with values checked against `MP4Box -diso` (GPAC 26.07).

| File | Command | Proves |
|---|---|---|
| `mpeg4-visual.mp4` | `ffmpeg -f lavfi -i testsrc=size=128x96:rate=5 -t 0.4 -c:v mpeg4 -an -movflags +use_metadata_tags+omit_tfhd_offset` | `mp4v`, its `esds` (`objectTypeIndication="32" streamType="4"`), `iods`-less `moov`, `vide` handler |
| `frag-mp4v-fragmented.mp4` | `ffmpeg -f lavfi -i testsrc=size=64x64:rate=5 -t 0.4 -c:v mpeg4 -an -movflags +dash+separate_moof` | `mp4v` in a fragmented file, its `sidx` (`size="2726" duration="4096"`) |
| `two-track.mp4` | `MP4Box -add mpeg4-visual.mp4#1 -add gpac-iod-mpeg4-aac.mp4#2 -brand mp42 -new two-track.mp4` | `mp42`, the `iods` box (`MP4InitialObjectDescriptor objectDescriptorID="od1"`), `mp4v` and `mp4a` tracks |
| `alac.m4a` | `ffmpeg -f lavfi -i sine=sample_rate=44100 -t 0.3 -c:a alac` | an ffmpeg-authored `alac` entry and its cookie (`maxRun="0" maxFrameBytes="8196" avgBitRate="705600"`) |
| `sub-movtext.mp4` | `ffmpeg -i s.srt -c:s mov_text -f mp4` | a `tx3g` subtitle track written by ffmpeg |

The first three files carry FFMpeg's QuickTime-style visual-entry defaults
(`data_reference_index = 0`, `resolution = 0x00010000`); the two files under test
for the visual entry were rewritten to the ISO values ffmpeg's own MP4 path and
GPAC write (`data_reference_index = 1`, `72 << 16` resolution) so that the entry
matches what `MP4Box` reports and what the configuration boxes derive from.

## `cmaf/seg-init.mp4`, `cmaf/seg-1.m4s`

A GPAC DASH init segment and one media segment, for the DASH brands the init
carries:

```bash
MP4Box -dash 200 -frag 100 -segment-name seg-live_ -out seg-live.mpd fixtures/mp4/mpeg4/two-track.mp4
```

`seg-init.mp4` holds a `moov` whose `mp4v` track is the one described above;
`seg-1.m4s` is a `styp` (`msdh`/`msix`/`lmsg`) followed by a `sidx`
(`reference_ID="1"`, two references: 2598 bytes/2048 and 1119 bytes/2048) and
two `moof`s. Own work, MIT OR Apache-2.0.

## `nalu/` — ISO/IEC 14496-15:2017 HEVC tile tracks

Own work, MIT OR Apache-2.0. Generated with kvazaar 2.3.2 and GPAC 26.07, values
checked against `MP4Box -diso`.
| File | Command | Proves |
|---|---|---|
| `hevc-tiles.mp4` | `ffmpeg -f lavfi -i testsrc=size=256x128:rate=10 -frames:v 4 -pix_fmt yuv420p -f rawvideo in.yuv`; `kvazaar -i in.yuv --input-res 256x128 --tiles 2x1 --slices tiles --mv-constraint frametilemargin --preset ultrafast -q 40 -o tiled.hevc`; `MP4Box -add tiled.hevc:split_tiles -new hevc-tiles.mp4` | an `hvc2` tile base track with a `sabt` reference, two `hvt1` tile tracks with `tbas` references, and one `trif` sample group per tile track (`TileRegionGroupEntry ID="2" … independent="1" full_picture="0" filter_disabled="1" x="0" y="0" w="128" h="128"`, and `ID="3"` at `x="128"`) |
## `oma/`
OMA DRM Content Format 2.0.1 files (OMA-TS-DRM-DCF-V2_0_1-20080226-A). Own
work, MIT OR Apache-2.0. The source media are ffmpeg/lavfi test signals
(`sine=frequency=440:duration=0.5` encoded `-c:a aac -b:a 32k` as `in.mp4`;
`testsrc=size=64x48` one frame as `tiny.jpg`); the keys are the AES test key
`2b7e151628aed2a6abf7158809cf4f3c`, so nothing protected is protected.
| `gpac-pdcf-ctr.mp4` | `MP4Box -crypt drm.xml in.mp4` (GPAC 26.07; `CrypTrack scheme_type="odkm" IV_size="16" contentID=... rightsIssuerURL=...`) | a PDCF `odkm` with `ohdr` first and `odaf` second (`EncryptionMethod="2"`, `odaf data="0x00000000000010"`) |
| `bento4-pdcf-ctr.mp4` | `mp4encrypt --method OMA-PDCF-CTR --key 1:<k>:0001020304050607 --property 1:ContentId:cid:bento4-pdcf@example.com --property 1:RightsIssuerUrl:http://ri.example.com/roap --property 1:Silent:on-demand in.mp4` (Bento4 1.6.0) | a PDCF `odkm` that writes `odaf` before `ohdr`, and a textual header |
| `bento4-dcf-cbc.odf` | `mp4dcfpackager --method CBC --content-type image/jpeg --content-id cid:bento4-dcf@example.com --rights-issuer http://ri.example.com/roap --key <k>:<iv> --textual-header Silent:on-demand;http://ri.example.com/silent --textual-header Content-Location:tiny.jpg tiny.jpg` (Bento4 1.6.0) | a Discrete Media DCF: `odcf` brand, 64-bit `odrm`/`odda`, `odhe`, two textual headers |
| `dcf-full.odf` | written field by field to the clause 5 and 6 syntax (no tool writes the optional boxes); decoded by Bento4 `mp4dump` (every box) and GPAC `MP4Box -diso` (`mdri`, `odtt`, `odrb`) | `grpi`, `odhe` flag 1 with `udta`/`icnu`/`infu`, and an `mdri` with `odtt`, `odrb` and `free` |
## `dece/ffmpeg-dece-boxes.mp4`
DECE Common File Format 2.2 boxes in a real fragmented AVC file. Own work, MIT
OR Apache-2.0. The source is
`ffmpeg -f lavfi -i testsrc=size=64x48:rate=10 -t 1 -c:v libx264 -g 5 -bf 1 -pix_fmt yuv420p -movflags +frag_keyframe+empty_moov+default_base_moof -tag:v avc1`
(two fragments of five samples). No tool writes the DECE boxes, so they were
added field by field to the 2.2 syntax: `ccff` and `uvvu` appended to the
`ftyp` compatible brands; a `bloc` after the `ftyp`; `coin` (version 1, three
brand entries, one asset id, one dependent asset id) and `ainf` (hidden,
`profile_version` 0x02323220) at the end of the `moov`; and in each `traf` an
`avcn` holding the sample entry's own `avcC` record and a `trik` (IDR level 1,
then unknown level 2). Each `trun` `data_offset` and the `tfra` `moof_offset`s
were moved by the bytes added, and `ffprobe -count_frames` still decodes all
ten frames. `MP4Box -diso` decodes `bloc`, `ainf` and `trik`.
## `jp2/`
Rec. ITU-T T.800 (06/2019) Annex I JP2 files. Own work, MIT OR Apache-2.0.
The source images are ffmpeg/lavfi `testsrc=size=32x24` single frames.
| `opj-rgb.jp2` | `opj_compress -i rgb.png -o opj-rgb.jp2 -n 3 -r 20` (OpenJPEG 2.5.4) | `jP`, `ftyp` (`jp2 `), `jp2h` with `ihdr` (3 components, 8-bit) and an enumerated sRGB `colr`, `jp2c` |
| `opj-rgba.jp2` | `opj_compress -i rgba.png -o opj-rgba.jp2 -n 3 -r 20` | a `cdef` box: three colour channels and one opacity channel |
| `palette-res-uinf.jp2` | `opj_compress` of a greyscale `testsrc` PGM (`-n 3 -r 10`), then boxes added field by field to the Annex I syntax: in `jp2h` an sRGB `colr`, a 256-entry three-column 8-bit `pclr`, a `cmap` mapping component 0 through palette columns 0 to 2, and a `res ` with `resc` (11811/1 x 10^0 both ways) and `resd` (72/254 x 10^4); after `jp2c` a `uinf` (`ulst` with one UUID, `url ` `http://example.com/jp2-vendor`), a `uuid` and an `xml ` box | the palette path, both resolution boxes and the UUID Info superbox; `opj_decompress` decodes it and `exiftool -v2` reports `CaptureYResolution = 11811`, `DisplayYResolution = 0.2834646` (72/254), `URL = http://example.com/jp2-vendor` |
| `bpcc-rgb.jp2` | `opj-rgb.jp2` with `ihdr` `BPC` set to 255 and a `bpcc` box (7, 7, 7) added after `ihdr` | `bpcc`; `exiftool` reports `BitsPerComponent : Variable`. Annex I says `bpcc` is absent when every component has the same depth; this file states the equal depths anyway, which every reader tried decodes |
## `uncv/`
ISO/IEC 23001-17 uncompressed video and images written by GPAC 26.07's
`uncvg` filter (`gpac -i uncvg:<options> -o <file>`), 16x8 pixels. Own work,
MIT OR Apache-2.0; values checked against `MP4Box -diso`.
| File | `uncvg` options | Proves |
| `gpac-uncv-rgb.mp4` | `vsize=16x8:c=R8,G8,B8:dur=1/5` | an `uncv` track entry with `cmpd` (4, 5, 6) and a version-0 `uncC` |
| `gpac-unci-rgb.heic` | `vsize=16x8:c=R8,G8,B8:fps=0:dur=0` | an `unci` item with `cmpd` and `uncC` properties |
| `gpac-unci-pal.heic` | `c=p8:fps=0:dur=0` | `cmpd` with a palette component and a 10-entry `cpal` |
| `gpac-unci-bayer.heic` | `c=f8:fps=0:dur=0` | a filter-array component and a 2x2 `cpat` |
| `gpac-unci-bpm.heic` | `c=R8,G8,B8:bpm=c2,r3,4x5:fps=0:dur=0` | `sbpm` with one bad row, column and pixel |
| `gpac-unci-cloc.heic` | `c=Y8,U8,V8:sampling=420:interleave=comp:cloc=2:fps=0:dur=0` | 4:2:0 planar `uncC` and `cloc` |
| `gpac-unci-stereo.heic` | `c=R8,G8,B8:stereo:fps=0:dur=0` | `fpac` (packing 3, interpretation 1) |
## `quicktime/` — QuickTime and Apple boxes (#4258)
Own work, MIT OR Apache-2.0, made 2026-11-29/30 with ffmpeg 8.1.2 and GPAC
26.07 (`MP4Box`); values checked against `MP4Box -diso`, `mp4dump` and
`ffprobe`. Every raw-video file is `ffmpeg -f lavfi -i testsrc=size=48x16:rate=10:duration=0.2
-vf setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709 -c:v <enc>
-pix_fmt <fmt> -tag:v <tag> -bitexact` into `.mov` (two frames).
| File | Command | Proves |
|---|---|---|
| `raw-2vuy.mov` | `<enc>` rawvideo, `-pix_fmt uyvy422 -tag:v 2vuy` | a `2vuy` entry with `fiel` (1, 0), `colr` `nclc` 1/1/1, `pasp` 1:1, `clap` 48x16 |
| `raw-yuv2.mov` | rawvideo, `yuyv422`, `yuv2` | `yuv2`, same extensions |
| `raw-v308.mov` | `v308`, `yuv444p` | `v308` |
| `raw-v408.mov` | `v408`, `yuva444p` | `v408` (depth 32) |
| `raw-v410.mov` | `v410`, `yuv444p10le` | `v410` |
| `raw-v210.mov` | `v210`, `yuv422p10le` | `v210` |
| `raw-yuv2-gama-tff.mov` | rawvideo `yuyv422 -tag:v yuv2`, `-vf setparams=field_mode=tff -field_order tt -movflags +write_gama -mov_gamma 2.2` (no colour params) | `gama` 144179 (2.2 in 16.16), `fiel` (2, 9), and no `colr`: the TN2162 missing-`colr` finding |
| `qt-mpeg2-stps-text-tmcd.mov` | `ffmpeg -f lavfi -i testsrc=size=32x16:rate=10:duration=1.2 -f lavfi -i sine=frequency=440:sample_rate=8000:duration=1.2 -i s.srt -map 0 -map 1 -map 2 -c:v mpeg2video -g 4 -bf 2 -flags -cgop -b:v 20k -c:a pcm_s16le -ac 1 -c:s mov_text -tag:s text -timecode 01:00:00:00 -bitexact` (`s.srt`: one cue "Hi", 0-0.5 s) | `stps` (samples 5, 8, 11), a `sowt` entry with `chan` (tag `(100 << 16) | 1`), a `text` track whose `gmhd` holds `gmin` and the `text` matrix atom, and a `tmcd` track whose `gmhd` holds `tcmi` ("Lucida Grande", size 12) |
| `qt-aac51-wave-chan.mov` | `ffmpeg -f lavfi -i sine=frequency=440:sample_rate=8000:duration=0.3 -af "pan=5.1\|c0=c0\|c1=c0\|c2=c0\|c3=c0\|c4=c0\|c5=c0" -c:a aac -b:a 32k -bitexact` | a version 1 `mp4a` with `wave` (`frma` mp4a, `mp4a`, `esds`, terminator) and `chan` (tag 0x10000, bitmap 63) |
| `qt-pcm-chan-descriptions.mov` | `ffmpeg -f lavfi -i anullsrc=channel_layout=FL+SL+BR+TBL:sample_rate=8000 -t 0.05 -c:a pcm_s16le -bitexact` | a `sowt` entry whose `chan` is `UseChannelDescriptions` (tag 0, bitmap 0) with four 20-byte descriptions, labels 1, 10, 6, 16, flags 0, coordinates 0 (`MP4Box -diso`: `<AudioChannelDescription label="1" flags="00000000" coordinates="0.000000 0.000000 0.000000"/>`, labels 10, 6, 16 likewise) |
| `hevc-vexu-stereo.mov` | `ffmpeg -f lavfi -i testsrc=size=64x32:rate=10:duration=0.2 -c:v libx265 -tag:v hvc1 -metadata:s:v stereo_mode=left_right -bitexact st.mkv`, then `ffmpeg -i st.mkv -c copy -tag:v hvc1 -strict experimental st.mov` | an `hvc1` entry with `vexu` > `eyes` > `stri` (left and right eye views) |
| `mp4box-chpl.mp4` | `MP4Box -add src.mp4 -chap ch.txt -new` (`src.mp4`: libx264 `testsrc=size=32x16`, 1 s; `ch.txt`: `00:00:00.000 One` / `00:00:00.700 Second chapter`) | a version 1 Nero `chpl` with two chapters |

### `tmcd-*.mov`: timecode start values (#5356)
Own work, MIT OR Apache-2.0, made 2026-12-29 (ffmpeg 8.1.2, macOS AVFoundation). Each is two frames of
`testsrc2=size=64x48`; the `tmcd` sample holds the start as a frame number (checked: `ffprobe` shows the
`timecode` tag in the second column). `ff-*`: `ffmpeg -f lavfi -i testsrc2=size=64x48:rate=<rate> -frames:v 2
-c:v mpeg4 -q:v 31 -timecode <tc> -fflags +bitexact <name>.mov`. `av-*`: `tools/gen-tmcd-avassetwriter.swift
<out> <fps> <frame number> [df]` (AVAssetWriter, `kCMTimeCodeFormatType_TimeCode32`; the frame number is the
one the program was given).
| File | rate, `-timecode` | Sample (frame number) / flags |
|---|---|---|
| `tmcd-ff-24-10h.mov` | 24, `10:00:00:00` | 864000, flags 0, 24 frames |
| `tmcd-ff-2398-1h.mov` | 24000/1001, `01:00:00:00` | 86400, flags 0, 24 frames, 24000/1001 |
| `tmcd-ff-2997-1h.mov` | 30000/1001, `01:00:00:00` | 108000, flags 0, 30 frames, 30000/1001 |
| `tmcd-ff-25-1h.mov`, `-50-1h`, `-60-1h` | 25, 50, 60, `01:00:00:00` | 90000, 180000, 216000, flags 0 |
| `tmcd-ff-25-zero.mov`, `-25-last` | 25, `00:00:00:00`, `23:59:59:24` | 0, 2159999 |
| `tmcd-ff-2997df-0059/0100/0959/1000/1h/last.mov` | 30000/1001, `00:00:59;29`, `00:01:00;02`, `00:09:59;29`, `00:10:00;00`, `01:00:00;00`, `23:59:59;29` | 1799, 1800, 17981, 17982, 107892, 2589407; flags 1 |
| `tmcd-ff-5994df-0100.mov`, `-1000` | 60000/1001, `00:01:00;04`, `00:10:00;00` | 3600, 35964; flags 1 |
| `tmcd-av-24-10h.mov`, `-25-1h`, `-2997df-1h` | AVAssetWriter 24/864000, 25/90000, 30 drop/107892 | flags 0 (1 for drop); `ffprobe` shows `10:00:00:00`, `01:00:00:00`, `01:00:00;00` |

No installed tool writes `v216`/`sgbt`, `chrm`, `must`, `hero` or `alis`; those
are covered by constructed-bytes tests and, for `alis` and `tapt`, by the
private Apple-authored `private/fixtures/mp4/quicktime/iphone-x-live-photo.mov`.

## `piff/`, `smooth/`, `adobe/`, `isma/`
PIFF 1.1, MS-SSTR, Adobe F4V 10.1 and ISMACryp 1.1 boxes (#4258). Own work,
MIT OR Apache-2.0. Source media are ffmpeg 8.1.2 lavfi test signals; every key
is a throwaway test vector. `src.mp4` =
`ffmpeg -f lavfi -i testsrc=size=64x48:rate=10:duration=2 -f lavfi -i sine=d=2 -c:v libx264 -g 10 -c:a aac -shortest src.mp4`,
`frag.mp4` = `mp4fragment src.mp4 frag.mp4` (Bento4 1.6.0), `v.mp4` =
`ffmpeg -f lavfi -i testsrc=size=64x48:rate=10:duration=1 -c:v libx264 -g 5 v.mp4`.
Values checked against `MP4Box -diso` (GPAC 26.07).
| File | Command | Proves |
|---|---|---|
| `piff/bento4-piff-ctr.mp4` | `mp4encrypt --method PIFF-CTR --key 1:000102030405060708090a0b0c0d0e0f:0001020304050607 --property 1:KID:a0a1a2a3a4a5a6a7a8a9aaabacadaeaf --key 2:101112131415161718191a1b1c1d1e1f:1011121314151617 --property 2:KID:b0b1b2b3b4b5b6b7b8b9babbbcbdbebf frag.mp4 bento4-piff-ctr.mp4` | PIFF TENC (AlgorithmID 1, IV_size 8) in `schi`; PSEC in `traf` with flags 2 (video, subsamples) and 0 (audio) |
| `piff/bento4-piff-cbc.mp4` | the same with `--method PIFF-CBC` and IVs `00010203040506070809000000000000` / `10111213141516171819000000000000` | TENC AlgorithmID 2, IV_size 16; PSEC with 16-byte IVs and two subsamples per video sample |
| `piff/gpac-piff.mp4` | `MP4Box -crypt piff.xml v.mp4` with `<GPACDRM type="PIFF">`, a `DRMInfo type="pssh"` of `ID128` PlayReady and `data="0x01020304"`, and `CrypTrack IV_size="8" first_IV="0x0001020304050607" saiSavedBox="uuid_psec"` | the PIFF PSSH uuid box in `moov` (SystemID PlayReady, Data `01020304`); GPAC writes its PSEC in `trak` with version 1 |
| `smooth/ffmpeg-ismv-lookahead.mp4` | `ffmpeg -f lavfi -i testsrc=size=64x48:rate=10:duration=6 -f lavfi -i sine=d=6 -c:v libx264 -g 10 -c:a aac -f ismv -frag_duration 1000000 -ism_lookahead 2 out.mp4` (SHA-256 dd02c311573d671502a832f7b37e41c6f1e8ebf8858473def5140958f8d2d518) | version-1 `tfxd` and `tfrf` in every `traf`; the one-byte `tfrf` FragmentCount (61-byte box for two entries) |
| `adobe/gpac-adobe-drm.mp4` | `MP4Box -crypt adobe.xml v.mp4` with `<GPACDRM type="ADOBE">` and `CrypTrack key=... first_IV="0x0f0e0d0c0b0a09080706050403020100" selectiveType="RAP" metadata="dGVzdC1tZXRhZGF0YQ=="` | `adkm` > `ahdr` (version 2) > `aprm` > `aeib` (`AES-CBC`, 16) and `akey` > `flxs`, and `adaf` (IV length 16, first byte `0x10`) |
| `adobe/ffmpeg-hds-bootstrap.abst` | `ffmpeg -i src.mp4 -c copy -f hds hds` (the `stream0.abst` it writes) | `abst` with one `asrt` (1, 1) and one `afrt` (TimeScale 1000, fragment 1 at 0 lasting 2197) |
| `isma/gpac-isma.mp4` | `MP4Box -crypt isma.xml v.mp4` with `<GPACDRM type="ISMA">` and `CrypTrack IsSelectiveEncryption="0" salt="0x0102030405060708" kms_URI="https://kms.example/key"` | `iAEC` scheme with version-0 `iKMS` and `iSFM` (IV_length 2); GPAC writes no `iSLT` |

## `one-frame.mp4`
Own work, MIT OR Apache-2.0 (#5191). A one-frame progressive MP4 (H.264, 160x120, 25 fps, sample duration 40 ms) for the looped one-frame playout test:
`ffmpeg -f lavfi -i testsrc=size=160x120:rate=25 -frames:v 1 -c:v libx264 -preset veryslow -crf 40 -pix_fmt yuv420p -movflags +faststart one-frame.mp4` (ffmpeg 8.1.2).
