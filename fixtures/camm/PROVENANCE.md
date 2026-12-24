# CAMM (Camera Motion Metadata) fixtures

## `camm-mapillary.mp4`

A `camm` metadata track written by `mapillary_tools` 0.15.2 (BSD-2-Clause, PyPI; `construct` 2.10.70) into a synthetic H.264 video. No third-party picture, video or metadata is an input.

The video is ffmpeg 8.1.2's `testsrc2` generator (`sha256` of the intermediate is not pinned; the output below is):

```sh
ffmpeg -f lavfi -i testsrc2=s=64x48:r=5:d=1 -c:v libx264 -preset veryfast -pix_fmt yuv420p -movflags +faststart src.mp4
```

`mapillary_tools`' `camm_builder.camm_sample_generator2` and `simple_mp4_builder.transform_mp4` add the track from this input, written with `uv venv; uv pip install mapillary_tools==0.15.2`:

```python
mini=[geo.Point(time=0.0,lat=51.5,lon=-0.25,alt=10.5,angle=None), geo.Point(time=0.5,lat=51.75,lon=-0.5,alt=None,angle=None)]
gps=[CAMMGPSPoint(time=0.25,lat=48.5,lon=2.25,alt=35.5,angle=None,epoch_time=1234567890.5,gps_fix_type=3,horizontal_accuracy=1.5,vertical_accuracy=2.5,velocity_east=0.25,velocity_north=-0.5,velocity_up=0.125,speed_accuracy=0.75),
     CAMMGPSPoint(time=0.75,lat=-33.5,lon=151.25,alt=-2.5,angle=None,epoch_time=1234567891.5,gps_fix_type=-1,horizontal_accuracy=3.0,vertical_accuracy=4.0,velocity_east=1.0,velocity_north=2.0,velocity_up=-3.0,speed_accuracy=0.5)]
accl=[AccelerationData(time=0.125,x=0.5,y=-9.75,z=1.25)]
gyro=[GyroscopeData(time=0.375,x=0.0625,y=-0.125,z=2.5)]
magn=[MagnetometerData(time=0.625,x=20.5,y=-30.25,z=40.0)]
info=CAMMInfo(mini_gps=mini,gps=gps,accl=accl,gyro=gyro,magn=magn)
transform_mp4(open('src.mp4','rb'), camm_sample_generator2(info))
```

`sha256` `338ca6917577890daba0886c95ade90718fbe1f94fa7030bea5e0d22d408a08c`.

What the independent tools read:

- `mapillary_tools`' own parser (`extract_camm_info`) returns the values above (the missing altitude of the second minimal GPS point is written, and read back, as `-1.0`), and in `telemetry_only` mode the three IMU samples.
- Its sample table: seven `camm` samples at byte offsets 3118, 3146, 3162, 3222, 3238, 3266 and 3282 with sizes 28, 16, 60, 16, 28, 16 and 60 at 0.0, 0.125, 0.25, 0.375, 0.5, 0.625 and 0.75 s, of CAMM types 5, 3, 6, 2, 5, 7 and 6.
- `ffprobe` lists a `data` stream with codec tag `camm` and 7 frames beside the 5-frame H.264 stream. `MP4Box -info` reports `Unknown box type camm in parent stsd`.
- A type 6 packet is 60 bytes: `reserved` and `type` (4) + 8 + 4 + 8 + 8 + 7 x 4. `gps_fix_type` is therefore four bytes; `mapillary_tools` writes and reads it as a signed 32-bit little-endian integer (`Int32sl`), and writes `-1` for "no value" in the second point. That is one project for writer and reader, and the CAMM page states no width.
- The track's handler type is `camm` (the page says `meta`).

Packet types 0 (angle axis), 1 (exposure time) and 4 (position) are not written by any installed tool; tests of them use values built by hand from the page and say so.
