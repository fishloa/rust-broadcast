# Provenance

## dvb-tools test fixtures

## `sdt-nit-two-ts-shared-service-id.ts`

Synthetic capture built with TSDuck 3.44 to exercise the case where two
different transport streams each carry a service numbered `service_id =
0x0301` (ETSI EN 300 468 §5.2.2/§5.2.3 only guarantees `service_id`
uniqueness within one `(original_network_id, transport_stream_id)`
namespace) — audit finding W-DT-2 / issue #1100.

Contents: SDT actual for TS `(onid=0x0001, tsid=0x0006)` naming service
`0x0301` "Service A", SDT other for TS `(onid=0x0001, tsid=0x0007)` naming
the same numeric `service_id` "Service B", and a NIT actual listing both
transport streams, each with an `eacem_logical_channel_number_descriptor`
(tag 0x83, preceded by its `private_data_specifier_descriptor` = EACEM)
assigning LCN 101 to the first and LCN 202 to the second.

Generated from synthetic input only (no real broadcast captured); released
under the workspace licence.

```sh
cat > sdt_only.xml <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<tsduck>
  <SDT transport_stream_id="0x0006" original_network_id="0x0001" actual="true">
    <service service_id="0x0301" EIT_schedule="false" EIT_present_following="false" running_status="running" CA_mode="false">
      <service_descriptor service_type="0x01" service_provider_name="Synthetic" service_name="Service A"/>
    </service>
  </SDT>
  <SDT transport_stream_id="0x0007" original_network_id="0x0001" actual="false">
    <service service_id="0x0301" EIT_schedule="false" EIT_present_following="false" running_status="running" CA_mode="false">
      <service_descriptor service_type="0x01" service_provider_name="Synthetic" service_name="Service B"/>
    </service>
  </SDT>
</tsduck>
XML

cat > nit_only.xml <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<tsduck>
  <NIT network_id="0x0001" actual="true">
    <transport_stream transport_stream_id="0x0006" original_network_id="0x0001">
      <private_data_specifier_descriptor private_data_specifier="eacem"/>
      <eacem_logical_channel_number_descriptor>
        <service service_id="0x0301" logical_channel_number="101" visible_service="true"/>
      </eacem_logical_channel_number_descriptor>
    </transport_stream>
    <transport_stream transport_stream_id="0x0007" original_network_id="0x0001">
      <private_data_specifier_descriptor private_data_specifier="eacem"/>
      <eacem_logical_channel_number_descriptor>
        <service service_id="0x0301" logical_channel_number="202" visible_service="true"/>
      </eacem_logical_channel_number_descriptor>
    </transport_stream>
  </NIT>
</tsduck>
XML

tstabcomp --compile sdt_only.xml -o sdt_only.bin
tstabcomp --compile nit_only.xml -o nit_only.bin
tsp -I null 1000 \
    -P inject sdt_only.bin --pid 0x11 --inter-packet 50 \
    -P inject nit_only.bin --pid 0x10 --inter-packet 50 \
    -O file sdt-nit-two-ts-shared-service-id.ts
```

(TSDuck 3.44-4676, `tsp`/`tstabcomp`.)

## `ts/france-tnt-pcr.ts` (workspace root `fixtures/`, referenced by
`pids_bitrate_oracle.rs`)

Pre-existing real broadcast capture (see workspace root `fixtures/` for its
own provenance); reused here as the independent oracle for `dvb-tools pids`
bitrate estimation (audit finding W-DT-1 / issue #1100) because it carries
five independent PCR PIDs (0x0078, 0x00DC, 0x026C, 0x0208, 0x02D0), one per
service.

## `france-tnt-pcr-wrap.ts`

Derived from `ts/france-tnt-pcr.ts` to exercise the PCR-wrap follow-up to
W-DT-1 (issue #1100): PID 0x00DC isolated alone (so no *other* PCR PID can
mask the bug by giving the PID-selection logic a still-valid fallback
candidate), then its PCR values shifted with TSDuck's `pcredit --add-pcr`
(which performs correct modular PCR arithmetic on the 27 MHz clock) so they
cross the wrap partway through the file. `--add-pcr`'s value is `(2^33 *
300) - 1_500_000 - <first PCR of PID 0x00DC in ts/france-tnt-pcr.ts>` — i.e.
the shift that lands the first sample 1,500,000 ticks before the wrap.

```sh
# Isolate PID 0x00DC (its own independent PCR clock, ISO/IEC 13818-1
# §2.4.4.9) from the original capture.
tsp -I file ts/france-tnt-pcr.ts -P filter --pid 0x00DC -O file single_pid.ts

# First PCR on that PID (from `tsp -P pcrextract --pcr -p 0x00DC`):
# 920154241112. Shift so it lands near the top of the 2^33*300 modulus:
tsp -I file single_pid.ts \
    -P pcredit --add-pcr 1656824636488 \
    -O file france-tnt-pcr-wrap.ts
```

(TSDuck 3.44-4676, `tsp`.) Oracle for this fixture (before the shift, since
`pcredit --add-pcr` only rewrites PCR fields, not packet count/size/timing):
`tsanalyze single_pid.ts` reports `Selected reference bitrate: 4,113,084
b/s` (188 bytes/pkt).


---


# `fixtures/ts/`

## `h264-two-resolutions.ts`

The mid-stream codec-config-change fixture for the `ts_demux` tests
(issue #1080, audit r04-W51): H.264 320x240 for 2 s immediately followed by
H.264 640x480, concatenated at the transport-stream level so a single video
PID carries two different SPS/PPS sets. Produced with ffmpeg 8.1.2
(libx264 0.165.3222):

```bash
ffmpeg -y -f lavfi -i "testsrc2=size=320x240:rate=25:duration=2" \
  -c:v libx264 -preset ultrafast -pix_fmt yuv420p -x264-params keyint=25 \
  -f mpegts lo.ts
ffmpeg -y -f lavfi -i "testsrc2=size=640x480:rate=25:duration=2" \
  -c:v libx264 -preset ultrafast -pix_fmt yuv420p -x264-params keyint=25 \
  -f mpegts hi.ts
printf "file 'lo.ts'\nfile 'hi.ts'\n" > list.txt
ffmpeg -y -f concat -safe 0 -i list.txt -c copy h264-two-resolutions.ts
```

Oracle values from ffprobe 8.1.2 and a raw byte scan:

- first SPS (in `00 00 00 01 67`) codes 320x240, second codes 640x480;
  `ffprobe -select_streams v -show_entries packet=flags` reports 4 keyframes
  (2 clips x `keyint=25`), and each keyframe carries one SPS/PPS pair
- `ffprobe -select_streams v -show_entries stream=width,height` reports the
  first (320x240), since the container-level description is the first one



## Codec oracle

# Codec-config fixture oracle

Real fixtures (ffmpeg-encoded real bitstreams) for the SPS/PPS/VPS-decode + RFC 6381
work (#425) and the AC-3/E-AC-3 fMP4 work (#426). Oracle values are the authoritative
SPS/VPS fields dumped by `ffmpeg -bsf:v trace_headers` (H.264/H.265) and `ffprobe`
(dims/pixfmt/Dolby). Every value a decoder produces must match its row here.

Regenerate: see `fixtures/ts/PROVENANCE.md`.

## H.264 profile matrix (`fixtures/ts/h264/`, all 320×240 unless noted)

The high-profile branch (profile_idc ∈ {100,110,122,244,…}) carries extra SPS syntax
(`chroma_format_idc`, `bit_depth_*_minus8`, `seq_scaling_matrix_present_flag`) that
Baseline/Main omit — each fixture exercises a distinct decode path.

| fixture | profile | profile_idc | constraint set0/1 | level_idc | chroma_format_idc | bit_depth luma/chroma (−8) | width_mbs−1 | height_map−1 | frame_mbs_only | crop | coded W×H | rfc6381 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `baseline.ts` | Constrained Baseline | 66 | 1 / 1 | 13 | (n/a → 1) | (n/a → 0/0) | 19 | 14 | 1 | — | 320×240 | `avc1.42C00D` |
| `main.ts` | Main | 77 | 0 / 1 | 13 | (n/a → 1) | (n/a → 0/0) | 19 | 14 | 1 | — | 320×240 | `avc1.4D400D` |
| `high.ts` | High | 100 | 0 / 0 | 13 | 1 | 0 / 0 | 19 | 14 | 1 | — | 320×240 | `avc1.64000D` |
| `high10.ts` | High 10 | 110 | 0 / 0 | 13 | 1 | 2 / 2 | 19 | 14 | 1 | — | 320×240 | `avc1.6E000D` |
| `high422.ts` | High 4:2:2 | 122 | 0 / 0 | 13 | 2 | 0 / 0 | 19 | 14 | 1 | — | 320×240 | `avc1.7A000D` |
| `high444.ts` | High 4:4:4 Predictive | 244 | 0 / 0 | 13 | 3 | 0 / 0 | 19 | 14 | 1 | — | 320×240 | `avc1.F4000D` |
| `interlaced.ts` | High | 100 | 0 / 0 | 30 | 1 | 0 / 0 | 44 | 17 | **0** (MBAFF) | — | 720×576 | `avc1.64001E` |
| `high-1080-cropped.ts` | High | 100 | 0 / 0 | — | 1 | 0 / 0 | 119 | 67 | 1 | bottom=4 | **1920×1080** | — |

Coded dimensions:
- Width  = `(pic_width_in_mbs_minus1 + 1) × 16` − chroma-scaled `(crop_left+crop_right)`.
- Height = `(2 − frame_mbs_only_flag) × (pic_height_in_map_units_minus1 + 1) × 16`
  − chroma-scaled `(crop_top+crop_bottom)`.
  - `interlaced.ts`: `(2−0) × (17+1) × 16 = 576`.
  - `high-1080-cropped.ts`: `1088 − CropUnitY(=2 for 4:2:0, frame_mbs_only=1) × 4 = 1080`.

The `seq_scaling_matrix_present_flag=1` branch (SPS-embedded scaling lists) is **not**
emitted by common encoders (x264 puts custom matrices in the PPS), so it has no real
fixture — cover it with a spec-vector unit test that forces the flag and asserts the
decoder skips the scaling lists and still reaches the correct dimensions.

`h264-aac.ts` (repo root, already committed): Main profile, level 1.3, 320×240,
progressive, 4:2:0 8-bit → `avc1.4D000D`; AAC-LC 44100 Hz 1ch.

## HEVC (`fixtures/ts/hevc/`, 320×240)

| fixture | profile | pix_fmt | bit depth | notes |
|---|---|---|---|---|
| `main.ts` | Main | yuv420p | 8 | general_profile_idc=1 |
| `main10.ts` | Main 10 | yuv420p10le | 10 | general_profile_idc=2 |

VPS/SPS/`profile_tier_level` fields (general_profile_space/tier_flag/profile_idc,
compatibility flags, constraint bytes, level_idc, chroma_format_idc, bit-depths,
conformance-window-cropped dims) → dump with `trace_headers` when implementing the
HEVC path; the `hvc1.…` RFC 6381 string is built from them.

## Dolby (`fixtures/ts/dolby/`) — for #426

| fixture | codec | sample_rate | channels | bitrate |
|---|---|---|---|---|
| `ac3.ts` | AC-3 | 44100 | 1 | 192 kbps |
| `eac3.ts` | E-AC-3 | 44100 | 1 | ~192 kbps |

`dac3`/`dec3` field oracle (fscod/bsid/bsmod/acmod/lfeon; E-AC-3 substream layout)
comes from ETSI TS 102 366 Annex F when implementing #426.



## Regeneration

# Regenerating the codec-config fixtures

All fixtures are real ffmpeg-encoded bitstreams (real SPS/VPS/PTL, real syncframes),
kept tiny (≤16 frames, 320×240 unless the branch needs otherwise). Requires `ffmpeg`
with `libx264` + `libx265`, and the `ac3`/`eac3` encoders.

## H.264 profile matrix (`fixtures/ts/h264/`)

```bash
GEN() {  # profile pixfmt extra outfile
  ffmpeg -y -hide_banner -loglevel error -f lavfi -i "testsrc2=size=320x240:rate=25" \
    -frames:v 15 -c:v libx264 -profile:v "$1" -pix_fmt "$2" \
    -x264-params "keyint=15:scenecut=0$3" -an -f mpegts "$4"
}
GEN baseline yuv420p     "" fixtures/ts/h264/baseline.ts
GEN main     yuv420p     "" fixtures/ts/h264/main.ts
GEN high     yuv420p     "" fixtures/ts/h264/high.ts
GEN high10   yuv420p10le "" fixtures/ts/h264/high10.ts
GEN high422  yuv422p     "" fixtures/ts/h264/high422.ts
GEN high444  yuv444p     "" fixtures/ts/h264/high444.ts

# interlaced (frame_mbs_only_flag=0, MBAFF) — needs a broadcast size
ffmpeg -y -hide_banner -loglevel error -f lavfi -i "testsrc2=size=720x576:rate=25" \
  -frames:v 16 -c:v libx264 -profile:v high -pix_fmt yuv420p \
  -flags +ilme+ildct -x264-params "interlaced=1:tff=1:keyint=16:scenecut=0" \
  -an -f mpegts fixtures/ts/h264/interlaced.ts

# frame_cropping_flag=1 (1088 coded → 1080 displayed)
ffmpeg -y -hide_banner -loglevel error -f lavfi -i "testsrc2=size=1920x1080:rate=25" \
  -frames:v 12 -c:v libx264 -profile:v high -pix_fmt yuv420p \
  -x264-params "keyint=12:scenecut=0" -an -f mpegts fixtures/ts/h264/high-1080-cropped.ts
```

## HEVC (`fixtures/ts/hevc/`)

```bash
ffmpeg -y -hide_banner -loglevel error -f lavfi -i "testsrc2=size=320x240:rate=25" \
  -frames:v 15 -c:v libx265 -profile:v main -pix_fmt yuv420p \
  -x265-params "keyint=15:scenecut=0" -an -f mpegts fixtures/ts/hevc/main.ts
ffmpeg -y -hide_banner -loglevel error -f lavfi -i "testsrc2=size=320x240:rate=25" \
  -frames:v 15 -c:v libx265 -profile:v main10 -pix_fmt yuv420p10le \
  -x265-params "keyint=15:scenecut=0" -an -f mpegts fixtures/ts/hevc/main10.ts
```

## Dolby (`fixtures/ts/dolby/`)

```bash
ffmpeg -y -hide_banner -loglevel error -f lavfi -i "sine=frequency=440:duration=2" \
  -c:a ac3  -b:a 192k -f mpegts fixtures/ts/dolby/ac3.ts
ffmpeg -y -hide_banner -loglevel error -f lavfi -i "sine=frequency=440:duration=2" \
  -c:a eac3 -b:a 192k -f mpegts fixtures/ts/dolby/eac3.ts
```

## HE-AAC in TS (`fixtures/ts/heaac/heaac-v{1,2}-adts.ts`, issue #1428)

Real HE-AAC (ADTS in TS) from the macOS AudioToolbox encoder, audio of this
workspace's own `fixtures/ts/h264-aac.ts`, video stream-copied. ffmpeg 8.1.2
(`aac_at`) rejects the profile names `aac_he`/`aac_he_v2`; the numeric
AudioToolbox profile values `4` (HE-AAC) and `28` (HE-AAC v2) work (same values
as the `heaac-v{1,2}.mp4` oracles). The source audio is mono; both profiles are
asked for stereo with `-ac 2` (v1 given mono produces parametric stereo).

```bash
ffmpeg -y -i fixtures/ts/h264-aac.ts -map 0:v:0 -map 0:a:0 -c:v copy \
  -c:a aac_at -profile:a 4 -ac 2 -b:a 48k -f mpegts fixtures/ts/heaac/heaac-v1-adts.ts
ffmpeg -y -i fixtures/ts/h264-aac.ts -map 0:v:0 -map 0:a:0 -c:v copy \
  -c:a aac_at -profile:a 28 -ac 2 -b:a 32k -f mpegts fixtures/ts/heaac/heaac-v2-adts.ts
```

Verified with `ffprobe -v error -analyzeduration 10M -probesize 10M -select_streams a:0
-show_entries stream=codec_name,profile,sample_rate,channels,channel_layout -of default=nw=1`:

| File | codec_name | profile | sample_rate | channels | ADTS header |
|---|---|---|---|---|---|
| `heaac-v1-adts.ts` | aac | HE-AAC | 44100 | 2 (stereo) | `fff1 5c80`: profile LC, sfi 7 (22050 core), channel_configuration 2 |
| `heaac-v2-adts.ts` | aac | HE-AACv2 | 44100 | 2 (stereo) | `fff1 5c40`: profile LC, sfi 7 (22050 core), channel_configuration 1 |

The ADTS header of an HE-AAC stream states only the core rate (22050 Hz) and
core channels; the SBR/PS signalling is inside the raw_data_block, which
transmux never decodes. These files carry no DVB `AAC_descriptor`, so they
exercise the per-route override path.

## Re-derive the oracle

```bash
# H.264/H.265 SPS/VPS fields (authoritative):
ffmpeg -hide_banner -loglevel trace -i <fixture> -c copy -bsf:v trace_headers -f null - 2>&1 \
  | grep -E 'profile_idc|constraint_set|level_idc|chroma_format_idc|bit_depth|pic_(width|height)|frame_mbs_only|frame_crop'
# RFC 6381 avc1 bytes (profile.constraint.level):
ffmpeg -loglevel error -i <fixture> -c:v copy -bsf:v filter_units=pass_types=7 -f h264 - | xxd | head
```

## ts-fix test fixtures

- `m6-single.ts` — copy of the workspace fixture `fixtures/ts/m6-single.ts`.
- `pat-with-nit.ts` — the workspace fixture `fixtures/ts/h264-aac.ts` with one PAT
  entry added (`program_number` 0 → `network_PID` 0x0010) by TSDuck 3.44-4676:
  `tsp -I file fixtures/ts/h264-aac.ts -P pat --nit 16 -O file fixtures/ts/pat-with-nit.ts`.
  Used as the input for the TSDuck oracle tests in `ts-fix/tests/it/tsduck_oracle.rs`. Same licence as
  its source fixture (the workspace licence).

## Streaming-first demux baseline

- `demux-baseline.txt` — the streaming-first Phase 6 slice 2 differential gate
  (orchestrator p6s2). Per public `fixtures/ts/**/*.ts`/`*.m2ts` file it records
  each demuxed track's codec, timescale, sample count, first/last PTS and DTS,
  sync-sample count, an FNV-1a 64 over the concatenated coded sample bytes, an
  FNV-1a 64 over the per-sample `(dts, pts, duration)` sequence and the track's
  `start_decode_time`, then the movie timescale, PCR count, degraded and skipped
  reports. Produced by running `transmux`'s whole-buffer `TsDemux` from
  `origin/main` at commit `54ea69378` over the files as committed. The
  streaming `StreamingTsDemux` must reproduce every line byte-for-byte, fed in
  1-byte, 188-byte and 64 KiB chunks
  (`transmux/tests/it/ts_demux_baseline.rs`).

`demux-baseline.txt`, `france2.ts` track 4 (Data), `timing_fnv` only (audit R9-11, #4708; owner-authorised re-pin): `56401f907ab81e47` became
`acc7dbebb670bbc9`. One sample duration (a data track's first stamp is 0, the next a real clock value, a 4535791104-tick step) exceeded 32 bits and was
truncated modulo 2^32 (240823808); it now saturates at `u32::MAX` and the demuxer reports `DamageKind::LimitReached` ("sample duration").
Sample count, first/last timestamps, sync count, coded-byte hash and `start_decode_time` are unchanged, and no other line changed.

## `lossless-synthetic.ts`

The primary TS fixture for new tests: a **lossless** single-programme stream
(no continuity error on any PID, checked with TSDuck `tsp -P continuity` and by
`transmux`'s own detector), unlike `m6-single.ts`, a decimated capture that
lost about 80% of its E-AC-3 packets and is kept as the damage fixture.

Entirely synthetic: ffmpeg `lavfi` `testsrc2` and `sine` sources encoded with
libx264 and ffmpeg's native `aac`, `ac3` and `eac3` encoders. No foreign media
and no third-party content; encoder output is not covered by the encoders'
licences. Four seconds, 261 884 bytes, 1 349 packets on the programme's PIDs.

Contents: PAT, PMT (PID 0x1000), SDT (provider `Synthetic`, name `Lossless`),
PCR on the video PID; PID 0x100 H.264 Main 320x180 25 fps with two B-frames and a
25-frame GOP (100 frames, 4 IDR), PID 0x101 AAC-LC stereo 48 kHz (189 frames),
PID 0x102 AC-3 stereo (125 frames), PID 0x103 E-AC-3 stereo (125 frames). The
frame counts equal `ffprobe -count_packets`.

Generated with ffmpeg 8.1.2 (libx264, Apple clang build), byte-for-byte
reproducible (two runs, same MD5 `96d8ee8b261cf4174d09956ecd182c34`):

```sh
ffmpeg -y -bitexact -fflags +bitexact -flags:v +bitexact -flags:a +bitexact \
  -f lavfi -i "testsrc2=size=320x180:rate=25:duration=4" \
  -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=4" \
  -f lavfi -i "sine=frequency=660:sample_rate=48000:duration=4" \
  -f lavfi -i "sine=frequency=880:sample_rate=48000:duration=4" \
  -map 0:v -map 1:a -map 2:a -map 3:a \
  -c:v libx264 -preset medium -profile:v main -bf 2 -g 25 -sc_threshold 0 \
  -x264-params "bframes=2:keyint=25:min-keyint=25:scenecut=0:threads=1" \
  -b:v 200k -pix_fmt yuv420p \
  -c:a:0 aac -b:a:0 64k -c:a:1 ac3 -b:a:1 96k -c:a:2 eac3 -b:a:2 96k -ac 2 \
  -f mpegts -mpegts_transport_stream_id 1 -mpegts_service_id 1 \
  -mpegts_pmt_start_pid 4096 -mpegts_start_pid 256 \
  -metadata service_provider=Synthetic -metadata service_name=Lossless \
  lossless-synthetic.ts
```

Its `demux-baseline.txt` section was recorded from the streaming demuxer
(the whole-input demuxer that produced the other sections no longer exists) at
1-byte, 188-byte and 64 KiB feeds, and its per-stream sample counts were
checked against the `ffprobe` counts above.

## `demux-baseline.txt` re-pin for the damaged-unit policy (#4717)

Owner decision 2026-12-03: one policy for a unit that lost packets, default `Drop`, the same for
packets held from before the PMT and live ones (the pre-PMT replay used to deliver damaged units).
Five sections changed tracks or reports; the rest are byte-identical.

Checked by dumping every sample (PID, codec, dts, pts, length, FNV of the bytes) of every public and
private baseline capture before and after, and requiring each sample of each surviving track to equal
one of the earlier output (no sample appears that was not there, none changed):

- `m6-single.ts`, `m6-discontinuity.ts`, `m6-duplicate.ts`: the three E-AC-3 tracks (PIDs 0x82 0x83
  0x84, 8/6/3 samples) are gone, every unit of those PIDs being damaged; the Data track on PID 0x8C
  keeps 1 of its 2 samples (the other was a damaged pre-PMT unit). Each section gains three
  `stream without an intact unit` reports, one per E-AC-3 PID. The other three Data tracks are identical.
- `france-pcr-discontinuity.ts`, `france-tnt-pcr.ts`, `ts-midpacket-phase.ts`: tracks and samples
  identical; only `degraded=` gains `stream without an intact unit` reports for declared PIDs that
  never yielded an intact unit.
- `lossless-synthetic.ts` is new (see its section).

`fixtures/golden/mp4/track-ids.txt` and the `ts/m6-single.ts` hash in
`transmux/tests/it/sweep_output_golden.rs` moved for the same reason.

## `demux-baseline.txt` re-pin for `padding_stream` PES dropped at demux (#5037)

A `padding_stream` PES (`stream_id` 0xBE, ISO/IEC 13818-1 §2.4.3.7, Table 2-22) is stuffing, not
elementary-stream data: the TS demuxer now drops it instead of delivering it as a data sample
(one `MetadataSkipped` damage report per padding PES). Seven public sections changed, and in each
only `codec=Data` track lines: every other track line and every `movie_timescale` line is
byte-identical. A Data line that keeps its sample count keeps its exact `bytes_fnv`/`timing_fnv`
(`france-pcr-discontinuity.ts`, `france-tnt-pcr.ts` keep tracks 11-13, having lost the two
padding-only tracks 9-10 and 12-13's neighbour); the rest lose the padding samples:

- `france2.ts` track 4 (PID 0x8C) 6 -> 2 samples (the two `private_stream_1` subtitle PES; the four
  8-byte `0xFF` padding PES are gone) and is now timed (`first_dts` 4535791104); PID 0x8E (track 5)
  carried only padding PES and announces no track.
- `france-tnt-uhf32-dvbt-20s.ts`, `france-tnt-uhf32-si-audio.ts`, `france-tnt-uhf32-video-head-6-mb.ts`,
  `france-tnt-uhf32-video-w30-mb-10-mb.ts`: the padding-only Data tracks disappear and the rest
  renumber; the tracks that remain are as recorded, re-indexed.
- `m6-single.ts`/`m6-discontinuity.ts`/`m6-duplicate.ts` track 2 (PID 0x8C) 6 -> 1 sample (its one
  `private_stream_1` PES, `09aca9a4feb51913`, timed at 7418703136); the other four tracks identical.
- `tnt-5w-12732v-isi6-10s.ts` Data tracks 11-18 shrink to their `private_stream_1` PES only:
  18/21/19/22/19/20/22/19 -> 1/4/1/8/1/1/7/1 samples, padding-only PIDs gone; every other track and
  summary line identical.

The private `demux-baseline.txt` is re-pinned in the private repo for the same change.

## `demux-baseline.txt` re-pin for a live data sample emitted with no stated duration (#5419)

A PES-carried data track (DVB subtitles, teletext, private data) now emits each sample as soon as
its PES completes and states no duration, so every `codec=Data` track with timed samples changes
only its `timing_fnv` (the per-sample `(dts, pts, duration)` hash, where `duration` is now
absent). Sample counts, first/last timestamps, sync counts, `bytes_fnv`, `start_decode_time`, every
other track line and every summary line are unchanged. Public sections changed: `france2.ts` track
4; `m2ts-192.m2ts` track 1; `tnt-5w-12732v-isi6-10s.ts` tracks 12, 14, 17.

## `h264-two-aac-tones.ts`, `h264-only-testsrc.ts`, `aac-only-tone.ts`

Made with ffmpeg 8.1.2 from its own test sources, own work, MIT OR Apache-2.0 (#5276): 20 s of
160x120 H.264 Main at 25 fps with a key frame every second, and two mono AAC-LC tracks a player test
can tell apart by pitch: 440 Hz (`eng`) and 1500 Hz (`fra`). The other two files are its video and
its first audio track alone.

```
ffmpeg -f lavfi -i testsrc2=size=160x120:rate=25 -f lavfi -i sine=frequency=440:sample_rate=48000 \
  -f lavfi -i sine=frequency=1500:sample_rate=48000 -map 0 -map 1 -map 2 -t 20 \
  -c:v libx264 -profile:v main -preset veryfast -b:v 40k -maxrate 60k -bufsize 60k \
  -g 25 -keyint_min 25 -sc_threshold 0 -bf 0 -pix_fmt yuv420p -c:a aac -b:a 40k \
  -metadata:s:a:0 language=eng -metadata:s:a:1 language=fra \
  -flags +bitexact -fflags +bitexact h264-two-aac-tones.ts
ffmpeg -i h264-two-aac-tones.ts -map 0:v -c copy -flags +bitexact -fflags +bitexact h264-only-testsrc.ts
ffmpeg -i h264-two-aac-tones.ts -map 0:a:0 -c copy -flags +bitexact -fflags +bitexact aac-only-tone.ts
```
