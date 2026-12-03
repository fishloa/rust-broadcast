# HEVC slice-segment-header fixtures

Twenty-four-frame synthetic clips (192x128, 25 fps, GOP 12) made with FFmpeg 8.1.2 (`libx265`) from the `lavfi` `testsrc2` source, so no foreign media is
carried; no audio. Each is `ffmpeg -f lavfi -i testsrc2=size=192x128:rate=25 -frames:v 24 -c:v libx265 -g 12 <options> -an -tag:v hvc1 -movflags +faststart <name>.mp4`:

| File | Options | Exercises |
|---|---|---|
| `bframes-weighted.mp4` | `-x265-params bframes=3:b-pyramid=1:ref=4:weightp=1:weightb=1:log-level=none` | I/P/B, weighted P and B, wavefront entry points |
| `slices.mp4` | `-x265-params slices=3:bframes=2:ref=2:log-level=none` | three slice segments per picture (`slice_segment_address`) |
| `no-wpp.mp4` | `-x265-params no-wpp=1:bframes=2:ref=3:log-level=none` | no entry points |
| `gray.mp4` | `-pix_fmt gray -x265-params bframes=2:ref=3:weightp=1:log-level=none` | monochrome (`ChromaArrayType` 0) |
| `yuv444.mp4` | `-pix_fmt yuv444p -x265-params bframes=2:ref=3:weightp=1:log-level=none` | 4:4:4 |
| `main10-scaling.mp4` | `-pix_fmt yuv420p10le -x265-params bframes=3:ref=4:weightp=1:scaling-list=default:log-level=none` | 10-bit, `scaling_list_enabled_flag` |

Not exercised by any clip (the encoder does not write them): tiles, dependent slice segments, candidate short-term RPS in the SPS
(`short_term_ref_pic_set_sps_flag` 1), inter-RPS prediction, long-term pictures, `lists_modification_present_flag`, the PPS range extension (hand-built bits
cover those in the reader's unit tests).

`b4-cbcs-<name>.mp4`: Bento4 `mp4fragment --fragment-duration 500` then `mp4encrypt` 1.6.0.0
(`--method MPEG-CBCS --key 1:00112233445566778899aabbccddeeff:0123456789abcdef --property 1:KID:ffeeddccbbaa99887766554433221100`).
`gp-cbcs-<name>.mp4`: GPAC `gpac` 26.07 `-i <name>.mp4 cecrypt:cfile=<drm>.xml -o out.mp4:frag:cdur=0.5` with the `CENC AES-CBC Pattern` DRM file of
`fixtures/mp4/avc-slice-headers/PROVENANCE.md`. Key and KID are test-only constants. Evidence verdicts:
`private/specs-verified/de-facto/isobmff/cenc.md` section 3.2.

`seed-bframes-weighted.annexb`: the first 9000 bytes of `bframes-weighted.mp4` as Annex B (`ffmpeg -c copy -bsf:v hevc_mp4toannexb -f hevc`), the seed of the
`broadcast_bitstream_hevc_slice_header_len` fuzz target (`fuzz/seed-corpus.py`).
