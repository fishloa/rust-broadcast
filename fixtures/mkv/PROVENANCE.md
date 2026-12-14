# PROVENANCE


## Regeneration

# Regenerating the Matroska (MKV) muxer fixtures (issue #915)

Real ffmpeg `-c copy` remuxes of already-committed captures — no re-encoding,
so every codec byte (SPS/PPS, AudioSpecificConfig, coded frames) is a genuine
capture, not synthesized.

```bash
# H.264 + AAC: -c copy remux of the existing TS capture.
ffmpeg -y -i fixtures/ts/h264-aac.ts -c copy fixtures/mkv/h264-aac.mkv

# HEVC + AAC: HEVC video from the existing (video-only) HEVC TS capture,
# paired with the AAC audio from the H.264/AAC TS above — two genuine
# captures muxed into one file (there is no committed HEVC+AAC capture).
ffmpeg -y -i fixtures/ts/hevc/main.ts -i fixtures/ts/h264-aac.ts \
  -map 0:v -map 1:a -c copy -shortest fixtures/mkv/hevc-aac.mkv

# VP9 + Opus: -c copy remux of the existing WebM capture (WebM is a
# Matroska profile, so this is a straight Segment/Cluster/Track re-wrap).
ffmpeg -y -i fixtures/mkv/vp9-opus.webm -c copy fixtures/mkv/vp9-opus.mkv

# AC-3 and E-AC-3: -c copy remuxes of the existing Dolby TS captures. The
# audio-only files carry `A_AC3` / `A_EAC3` with no CodecPrivate and one
# syncframe (access unit) per Block, which is what `MatroskaDemux` builds the
# `dac3` / `dec3` from (#4571). ffprobe reads both as one mono 44.1 kHz audio
# stream of 58 packets.
ffmpeg -y -i fixtures/ts/dolby/ac3.ts -map 0 -c copy fixtures/mkv/ac3.mkv
ffmpeg -y -i fixtures/ts/dolby/eac3.ts -map 0 -c copy fixtures/mkv/eac3.mkv
```


# AV1 + Opus fixture for damaged-CodecPrivate demux tests (issues #4891)

Generated from the already-committed `fixtures/ts/h264-aac.ts` (a permissive
capture), with AV1 and Opus encoders in ffmpeg 8.1.2:

```bash
ffmpeg -y -v error -i fixtures/ts/h264-aac.ts \
  -map 0:v:0 -map 0:a:0 \
  -c:v libsvtav1 -preset 8 -crf 50 -c:a libopus -b:a 32k \
  -f webm fixtures/mkv/av1-opus.webm
```

The video track carries a real `CodecPrivate` `av1C` record and the audio
track carries Opus `CodecPrivate`, so corrupting one tests per-track recovery.
