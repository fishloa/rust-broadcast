# Fixture provenance: `fixtures/mp4/nal-video/`

The same synthetic stream (ffmpeg `testsrc2`, 320x180, 25 fps, 4 frames; own work, released under the repository's licence)
encoded to AVC, HEVC and VVC and muxed by three independent writers. Evidence for `avcC`/`hvcC`/`vvcC`:
`private/specs-verified/de-facto/isobmff/nal-video-isobmff.md`. Tests: `isobmff/tests/it/nal_video_evidence.rs`,
`broadcast-bitstream/tests/config_builders_vs_tools.rs`.

Tools: ffmpeg 8.1.2 (libx264, libx265), x265 4.2+1, vvencapp 1.14.0, GPAC `MP4Box`/`gpac` 26.07-revrelease, Bento4 `mp4mux` 1.6.0.0 (Homebrew, macOS).
File names are `<writer>-<codec>-<shape>.mp4`; the writer is `gpac`, `ffmpeg` or `bento4`. Bento4 cannot write VVC.

```bash
L=(-f lavfi -i testsrc2=size=320x180:rate=25:duration=0.16)
for pf in yuv420p yuv420p10le yuv422p10le yuv444p; do ffmpeg -y "${L[@]}" -pix_fmt $pf -strict -1 src_$pf.y4m; done
ffmpeg -y "${L[@]}" -pix_fmt yuv420p      -c:v libx264 -profile:v baseline -f h264 avc_base.264
ffmpeg -y "${L[@]}" -pix_fmt yuv420p      -c:v libx264 -profile:v high     -f h264 avc_high.264
ffmpeg -y "${L[@]}" -pix_fmt yuv420p10le  -c:v libx264 -profile:v high10   -f h264 avc_high10.264
ffmpeg -y "${L[@]}" -pix_fmt yuv422p10le  -c:v libx264 -profile:v high422  -f h264 avc_high422.264
ffmpeg -y "${L[@]}" -pix_fmt yuv444p      -c:v libx264 -profile:v high444  -f h264 avc_high444.264
# hevc_main (yuv420p), hevc_main10 (yuv420p10le), hevc_422_10 (yuv422p10le), hevc_444 (yuv444p):
ffmpeg -y "${L[@]}" -pix_fmt <pf> -c:v libx265 -x265-params log-level=error -f hevc hevc_<name>.hevc
vvencapp -i src_yuv420p10le.y4m -s 320x180 -r 25 -f 4 --preset faster -q 32 -o vvc_main10.266
# per source S (basename B):
MP4Box -add S:fps=25 -new gpac-B.mp4
ffmpeg -y -r 25 -i S -c copy ffmpeg-B.mp4
mp4mux --track h264:S#frame_rate=25 bento4-B.mp4        # AVC;  --track h265:S#frame_rate=25 for HEVC
# in-band parameter sets (avc3 / hev1 / vvi1)
MP4Box -add S:fps=25:xps_inband -new gpac-B-inband.mp4
ffmpeg -y -r 25 -i S -c copy -tag:v avc3|hev1|vvi1 ffmpeg-B-inband.mp4
mp4mux --track h264:S#frame_rate=25,format=avc3 bento4-avc-high-inband.mp4   # h265 ... format=hev1
# two-byte NAL lengths (lengthSizeMinusOne 1)
gpac -i S:fps=25 rfnalu:nal_length=2 -o gpac-B-len2.mp4
# companions
MP4Box -add "S:fps=25:clap=300,1,160,1,10,1,6,1:colr=nclx,1,1,1,0:par=4:3" -new gpac-B-companions.mp4
ffmpeg -y -r 25 -i S -c copy [-tag:v hvc1] -color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv -aspect 16:9 ffmpeg-B-companions.mp4
```

`MP4Box -add S:nal_length=1` and `gpac ... rfnalu:nal_length=1` write `lengthSizeMinusOne` 0, but one-byte lengths overflow
the 255-byte NAL limit in the media data, so those files are not committed; that record value is exercised as a
one-field change in the test.

SHA-256 of every file: `shasum -a 256 fixtures/mp4/nal-video/*.mp4`.
