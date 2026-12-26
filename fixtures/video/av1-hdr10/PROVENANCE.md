# PROVENANCE

## AV1 HDR10 fixtures (`fixtures/video/av1-hdr10/`)

Synthetic, made by the SVT-AV1 encoder through ffmpeg (no third-party content).
Licence: MIT OR Apache-2.0, (c) 2026 Alex Fishlock.

- `svtav1-hdr10-64x64.ivf`: 5 frames, 64x64 10-bit, BT.2020 primaries, PQ
  transfer, BT.2020 non-constant luminance matrix, the first frame carrying the
  HDR content light level and mastering display metadata OBUs. Made with:

      ffmpeg -y -f lavfi -i testsrc=size=64x64:rate=25:duration=0.2 \
        -pix_fmt yuv420p10le -c:v libsvtav1 -preset 12 \
        -svtav1-params "color-primaries=9:transfer-characteristics=16:matrix-coefficients=9:mastering-display=G(0.265,0.690)B(0.150,0.060)R(0.680,0.320)WP(0.3127,0.3290)L(1000,0.0001):content-light=1000,400" \
        -f ivf svtav1-hdr10-64x64.ivf

- `svtav1-hdr10-64x64.mp4`: the same stream in MP4, made by the same command
  with `-f mp4 svtav1-hdr10-64x64.mp4` (the metadata OBUs stay in the samples,
  its `av1C` holds the sequence header only).

`ffprobe -v error -show_entries stream=color_primaries,color_transfer,color_space`
reports `bt2020`, `smpte2084`, `bt2020nc`; `ffprobe -v error -show_frames
-select_streams v -show_entries frame=side_data_list` reports the AV1 cell as
`red_x` 44564/65536, `red_y` 20972/65536, `green_x` 17367/65536, `green_y`
45220/65536, `blue_x` 9830/65536, `blue_y` 3932/65536, `white_point_x`
20493/65536, `white_point_y` 21561/65536, `min_luminance` 2/16384,
`max_luminance` 256000/256, `max_content` 1000 and `max_average` 400.

The SHA-256 of every committed file, as this checkout carries it:

| file | sha256 |
|---|---|
| `svtav1-hdr10-64x64.ivf` | `95a8057b70859667c45b733d79ab660c09ab0b9b8211f6de67a3afda73fa9721` |
| `svtav1-hdr10-64x64.mp4` | `d80aba68c6851abb94723a7df9db2c744dece27d1865b3f8c0928860e6e0ed4f` |
