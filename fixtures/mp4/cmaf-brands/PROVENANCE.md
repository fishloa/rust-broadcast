# Fixture provenance — `fixtures/mp4/cmaf-brands/`

CMAF tracks written by GPAC's DASH segmenter in its two CMAF modes, from a
2-second synthetic source generated locally with ffmpeg (testsrc2 + sine). Own
work, no third-party media; released under the repository's licence. They pin
the structural CMAF brands `cmf2` and `cmfc` (ISO/IEC 23000-19 7.6, 7.7) and
the `cmf2` track-run constraints (7.7.2, 7.7.3) the transmux validator checks.

Tools: ffmpeg 8.1.2, GPAC 26.07-revrelease (Homebrew, macOS).

```bash
ffmpeg -y -f lavfi -i testsrc2=size=160x120:rate=25 -f lavfi -i sine=frequency=440:sample_rate=48000 \
  -t 2 -c:v libx264 -profile:v high -level 3.0 -g 25 -pix_fmt yuv420p -b:v 40k \
  -c:a aac -b:a 32k -ac 2 av.mp4
mkdir c2 cc
(cd c2 && gpac -i ../av.mp4 -o out.mpd:cmaf=cmf2:segdur=1)
(cd cc && gpac -i ../av.mp4 -o out.mpd:cmaf=cmfc:segdur=1)
```

| File | From | SHA-256 |
|---|---|---|
| `cmf2-video-init.mp4` | `c2/av_dash_track1_init.mp4` | `ac9019c7c0c92ae7f5eaaba7bef0b4ea9dda7053521d5d332d81009ee581b7b3` |
| `cmf2-video-1.m4s` | `c2/av_dash_track1_1.m4s` | `747652c4500f663fffd1f4d4358a7c3ee6b22091f4d7fe65d6fedf4a2f42e398` |
| `cmf2-video-2.m4s` | `c2/av_dash_track1_2.m4s` | `30dfa5610d482ae90e5b51d91f56f4aff2b0cd10b3e177125f749d920f7b6354` |
| `cmf2-audio-init.mp4` | `c2/av_dash_track2_init.mp4` | `5747e540343599740f3e4c80eb40365c612fb4dcc717cd99c38f6305f4dceb0d` |
| `cmf2-audio-1.m4s` | `c2/av_dash_track2_1.m4s` | `b27badb23f0c56a76e9b5e68969d76e04114a1e2d3a6cc52f6567c18ec54ffc9` |
| `cmfc-video-init.mp4` | `cc/av_dash_track1_init.mp4` | `d9701e8e1472ef8780ad842da946ceb709f8861eeb569c4889117ead79979dbd` |
| `cmfc-video-1.m4s` | `cc/av_dash_track1_1.m4s` | `4ac66e7afea2f14f98990c62e1e14bcf6f99a33054dea60dcfce529ad37f5627` |

Independent dumps (`MP4Box -diso`, `mp4dump` of init + first segment):

- every init: `ftyp` major `iso6`, minor version 1, compatible `cmf2` (or
  `cmfc`), `iso6`, `dash`; every segment: `styp` `msdh`/`msdh`/`msix`.
- `cmf2` video: no `edts`; `tfhd` flags `0x2002a` (default sample duration 512,
  default sample flags `0x10000`); `trun` version 1, flags `0xa05`.
- `cmf2` audio: `edts`/`elst` present (allowed for audio); `tfhd` default
  duration 1024 and flags `0x2000000`; `trun` version 0, flags `0x201`.
- `cmfc` video: `edts`/`elst` (media time 1024); `tfhd` flags `0x20000`
  (track ID only, duration and flags from `trex`); `trun` version 0, flags
  `0xa05`.
