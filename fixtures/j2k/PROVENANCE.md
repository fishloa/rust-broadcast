# JPEG 2000 in HEIF (ITU-T T.815) fixtures

Four files written by `heif-enc` from libheif 1.23.1 (built in scratch from the v1.23.1 release tarball with `-DWITH_OpenJPEG_ENCODER=ON`; Homebrew's libheif has no JPEG 2000 encoder), coding through OpenJPEG 2.5.4 (BSD-2-Clause). The libheif and OpenJPEG source was built and run, never read. The files are the tool's output; no libheif or OpenJPEG code is in them beyond the OpenJPEG comment marker in the codestream (`Created by OpenJPEG version 2.5.4`).

The input is synthetic: ffmpeg 8.1.2's `testsrc2` generator, 64x48, no third-party picture.

```sh
ffmpeg -f lavfi -i testsrc2=s=64x48:d=0.04 -frames:v 1 src.ppm          # then -i src.ppm src.png
ffmpeg -f lavfi -i "testsrc2=s=64x48:d=0.04,format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='X*4'" -frames:v 1 srca.png
ffmpeg -f lavfi -i testsrc2=s=64x48:r=5:d=0.6 seq/f%02d.png            # img1..3.png are copies of f01..f03
heif-enc --jpeg2000 src.png -o j2k.heif
heif-enc --jpeg2000 srca.png -o j2ka.heif
heif-enc --jpeg2000 -L src.png -o j2kl.heif
heif-enc --jpeg2000 -S img1.png img2.png img3.png -o j2is.heif
```

| File | sha256 | What it is |
|---|---|---|
| `j2k.heif` | `93a83fd526ed4a1e7647063f24632ab8af0a9fa75f313cd26242debd3240e9c3` | One `j2k1` item, `j2kH` (a `cdef` of three channels) + `colr nclx` + `ispe` 64x48 + `pixi` 8 8 8; brands `j2ki`, `mif1`, `miaf` |
| `j2ka.heif` | `2d26c63fa8e4229a850605e2cb1d6bf75aa34e285d1a97ac86fc3efe08192f84` | The same with an alpha channel: a second `j2k1` auxiliary item with its own `j2kH` (a one-entry `cdef`) and `auxC` |
| `j2kl.heif` | `327f511af5f3c630447c6b4150cd21c9b116d1c9d2069e4ca5666d4ce2b91fac` | Lossless, full-range RGB (`matrix_coefficients` 0) |
| `j2is.heif` | `2b8968288d6651a86da5b49830f855e81e910ac323652197230491f8f477154c` | A three-frame `j2ki` image sequence (`j2is`, `msf1`): sample entry `j2ki` with compressorname `JPEG2000`, a `j2kH` child and a `ccst` |

What the independent tools read:

- `heif-info` (Homebrew libheif 1.23.1): `j2k.heif` is `image/hej2k`, main brand `j2ki`, compatible `mif1`, `j2ki`, `miaf`; 64x48, 8 bit, nclx BT.709 / sRGB / BT.601, full range. `j2is.heif` is `image/j2is`, main brand `j2is`, compatible `mif1`, `j2ki`, `miaf`, `msf1`, `isom`, `j2is`.
- `exiftool` 13.55: `j2k.heif` Major Brand `j2ki`, Image Spatial Extent 64x48, Image Pixel Depth `8 8 8`, Primary Item Reference 1. `j2is.heif` Duration 0.10 s, a track of 64x48 and handler `pict`.
- `ffprobe`: `j2is.heif` has one stream with codec tag `j2ki` and 3 frames.
- The scratch libheif build decodes all four files with `heif-dec` (its OpenJPEG decoder), which shows the codestreams and boxes are valid.
- The item data is a bare codestream (`FF4F FF51`), not a Contiguous Codestream box; T.815 6.2 says the body shall be one `jp2c` box. That is what the writer does, and the tests state it.
- The channel definitions are read from the box bytes, as written (`xxd` offsets in the tests); no installed tool prints the `cdef` table.

Not covered by any file: `j2kL` (layers), `j2kP` (prefix), a `j2kH` carrying `cmap`/`pclr`, and an `lsel` on a JPEG 2000 item. No installed tool writes them; the tests of those use values built by hand from the 2021 edition of T.815 and say so.
