# AVC slice-header fixtures

Twenty-four-frame synthetic clips (160x96, 25 fps, GOP 12) made with FFmpeg 8.1.2 (`libx264` 0.165.3222) from the `lavfi`
`testsrc2` source, so no foreign media is carried; no audio. Each is
`ffmpeg -f lavfi -i testsrc2=size=160x96:rate=25 -frames:v 24 -c:v libx264 -g 12 <options> -an -movflags +faststart <name>.mp4`:

| File | Options | Exercises |
|---|---|---|
| `cavlc-p.mp4` | `-profile:v baseline -x264-params ref=3` | CAVLC, I and P slices |
| `cabac-b-weightp.mp4` | `-profile:v high -x264-params bframes=3:b-pyramid=normal:ref=4:weightp=2:weightb=1` | CABAC, B slices, weighted P, list modification, adaptive marking |
| `cabac-slices.mp4` | `-profile:v high -x264-params slices=4:bframes=2:ref=2` | four slices per picture (`first_mb_in_slice` != 0) |
| `cabac-mbaff.mp4` | `-profile:v high -x264-params interlaced=1:bframes=2:ref=3` | MBAFF frames (`mb_adaptive_frame_field_flag`) |
| `cabac-gray.mp4` | `-pix_fmt gray -x264-params bframes=2:weightp=2:ref=3` | monochrome (`ChromaArrayType` 0: no chroma weights) |
| `cabac-444.mp4` | `-pix_fmt yuv444p -x264-params bframes=2:ref=3:weightp=2` | 4:4:4 |
| `cavlc-b-weightp.mp4` | `-profile:v main -x264-params cabac=0:bframes=3:ref=4:weightp=2:b-pyramid=normal` | CAVLC with B slices and weighted P |

Not exercised by any clip: explicit weighted bi-prediction (`weighted_bipred_idc` 1; the encoder writes 2), slice groups, SP/SI
slices, field pictures, `colour_plane_id`, long-term marking (hand-built bits cover those in the reader's unit tests).

`b4-cbcs-<name>.mp4`: Bento4 `mp4fragment --fragment-duration 500` then `mp4encrypt` 1.6.0.0
(`--method MPEG-CBCS --key 1:00112233445566778899aabbccddeeff:0123456789abcdef --property 1:KID:ffeeddccbbaa99887766554433221100`).
`gp-cbcs-<name>.mp4`: GPAC `gpac` 26.07 `-i <name>.mp4 cecrypt:cfile=<drm>.xml -o out.mp4:frag:cdur=0.5` with the `CENC AES-CBC Pattern` DRM
file of `fixtures/mp4/cenc-interop/PROVENANCE.md` (1:9, 16-byte IV `00112233445566778899aabbccddeeff`). Key and KID are test-only constants.
Evidence verdicts: `private/specs-verified/de-facto/isobmff/cenc.md` section 3.

`seed-cabac-b-weightp.annexb`: the first 9000 bytes of `cabac-b-weightp.mp4` as Annex B (`ffmpeg -c copy -bsf:v h264_mp4toannexb -f h264`), the seed of the
`broadcast_bitstream_avc_slice_header_len` fuzz target (`fuzz/seed-corpus.py`).
