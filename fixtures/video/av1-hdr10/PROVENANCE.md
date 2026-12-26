# PROVENANCE

## AV1 HDR10 fixtures (`fixtures/video/av1-hdr10/`)

Synthetic, made by the SVT-AV1 encoder through ffmpeg (no third-party content).
Licence: MIT OR Apache-2.0, (c) 2026 Alex Fishlock.

- `svtav1-hdr10-64x64.ivf`: 5 frames, 64x64 10-bit, the first frame carrying the
  HDR content light level and mastering display metadata OBUs. Made with:

      ffmpeg -y -f lavfi -i testsrc=size=64x64:rate=25:duration=0.2 \
        -pix_fmt yuv420p10le -c:v libsvtav1 -preset 12 \
        -svtav1-params "mastering-display=G(0.265,0.690)B(0.150,0.060)R(0.680,0.320)WP(0.3127,0.3290)L(1000,0.0001):content-light=1000,400" \
        -f ivf svtav1-hdr10-64x64.ivf

- `svtav1-hdr10-64x64.mp4`: the same stream in MP4, made by the same command
  with `-f mp4 svtav1-hdr10-64x64.mp4` (the metadata OBUs stay in the samples,
  its `av1C` holds the sequence header only).

`ffprobe -v error -show_frames -select_streams v -show_entries frame=side_data_list`
reports the AV1 cell as `red_x` 44564/65536, `red_y` 20972/65536, `green_x`
17367/65536, `green_y` 45220/65536, `blue_x` 9830/65536, `blue_y` 3932/65536,
`white_point_x` 20493/65536, `white_point_y` 21561/65536, `min_luminance`
2/16384, `max_luminance` 256000/256, `max_content` 1000 and `max_average` 400.

The SHA-256 of every committed file, as this checkout carries it:

| file | sha256 |
|---|---|
| `svtav1-hdr10-64x64.ivf` | `9c2b011afc028e10d7691764cde293c29c58d84daf2a86ecd75c529cbb5feaf4` |
| `svtav1-hdr10-64x64.mp4` | `39874adff5db576d17b82726cdc8c50359bd8987b4d3a6ebfc8385d9638eef29` |
