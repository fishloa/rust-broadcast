# JPEG XL container fixtures

Written by `cjxl` 0.12.0 (libjxl, BSD-3-Clause) from synthetic input: ffmpeg's `testsrc2` generator, 64x48, 5 fps, 1 s. No third-party picture, video or metadata is an input. The files are tool output and carry no licence beyond that of the generator and encoder.

| Tool | Version |
|---|---|
| `ffmpeg` | 8.1.2 |
| `cjxl` / `djxl` / `jxlinfo` (libjxl) | 0.12.0 |
| `exiftool` | 13.55 |

Source files, in a scratch directory (not committed):

```sh
ffmpeg -f lavfi -i testsrc2=s=64x48:r=5:d=1 -frames:v 1 a.png
ffmpeg -f lavfi -i testsrc2=s=64x48:r=5:d=1 a.gif
ffmpeg -f lavfi -i testsrc2=s=64x48:r=5:d=1 -frames:v 1 a.jpg
printf '<x:xmpmeta xmlns:x="adobe:ns:meta/"/>' > a.xmp
cp a.jpg ae.jpg && exiftool -overwrite_original -Make=TestMake -Model=TestModel -Orientation#=1 ae.jpg
exiftool -b -exif ae.jpg > exif.raw        # 134 bytes of TIFF data, starts "MM\0*"
```

| File | Command | sha256 |
|---|---|---|
| `plain.jxl` | `cjxl a.png plain.jxl --container=1` | `e2975c4c6da766ea97149922c14a0b92d7478ddcd7a73c39ad867f1fd68b50b9` |
| `l10.jxl` | `cjxl a.png l10.jxl --container=1 --codestream_level=10` | `949b63efd55607316ff0fbcf49f0a4cf6adf5d076e1aff2572ae2b26ea15c178` |
| `naked.jxl` | `cjxl a.png naked.jxl --container=0` | `01ccad36439deb5acadbbdb2d10fe944477fc640992cf6d932f3ee20ac2ee499` |
| `idx.jxl` | `cjxl a.gif idx.jxl --container=1 --frame_indexing=11111` | `928dd72ef4f2ca48beecd84f2bd6af249f07ab6d368eb9aad6b7b2da4b0fac0d` |
| `anim0.jxl` | `cjxl a.gif anim0.jxl --container=0` | `4079037d208ff87b271227400206ce7a8da94f40d7df5736b41acb9aac25bdc1` |
| `stream.jxl` | `cjxl a.gif stream.jxl --container=1 --output_mode=2` | `c6441a8501578d83b0ef0213ff9a3d4e72d477213e2f09f2a68a986347ff8a9a` |
| `oooflat.jxl` | `cjxl grey.png oooflat.jxl --container=1 --output_mode=2` (`grey.png`: `ffmpeg -f lavfi -i color=c=gray:s=700x600 -frames:v 1 grey.png`); 480 bytes, version 1, 15 parts written in the order 0 1 3 4 6..14 5 2 | `04596b2696da178e4908acddd65560e8a3f8418775f1892286bed099431277e7` |
| `oooflat-naked.jxl` | `cjxl grey.png oooflat-naked.jxl --container=0`; the codestream the parts of `oooflat.jxl` join to, and what `djxl` decodes both to | `d4bff637761a5aff4f0abdc3a312a8ea3016f435356b2c4956e4dca9acb107e5` |
| `xmp.jxl` | `cjxl a.png xmp.jxl -x xmp=a.xmp --compress_boxes=0` | `3e90bd35ecad57a3418f046ac903aa16db805abe15d906a915da5a5e09dc7bb7` |
| `xmpb.jxl` | `cjxl a.png xmpb.jxl -x xmp=a.xmp --compress_boxes=1` | `a60089b0d4f9a2e91f55dd22a6fc2ec0d0a8bc52d5dab20298cf94fdb00b420d` |
| `exifraw.jxl` | `cjxl a.png exifraw.jxl -x exif=exif.raw --compress_boxes=0` | `062a9cb862c1407faa96949dd4680fb550231a365daba81c9a19ba0f4df4e220` |
| `exifbox.jxl` | `cjxl a.png exifbox.jxl -x exif=exif.raw` | `df41b1e55316ba8a974d4792e7642a6bc8f082d229307c9592c81adff855daf0` |
| `recon.jxl` | `cjxl a.jpg recon.jxl` | `deefa9dfff256910908dcbfaea87c3c4447cb3ad20ca3c6b42edebd9d7120471` |
| `exifrecon0.jxl` | `cjxl ae.jpg exifrecon0.jxl --compress_boxes=0` | `c1fdeea024c70e4cef8b353d9f5a3a78bfd8b49b545e2ecde2a5588f83cde826` |

## What independent tools say

`jxlinfo -v` lists, for every file, the boxes below in this order (size is the whole box):

| File | Boxes |
|---|---|
| `plain.jxl` | `JXL ` 12, `ftyp` 20, `jxlc` 2149 |
| `l10.jxl` | `JXL ` 12, `ftyp` 20, `jxll` 9, `jxlc` 2149 |
| `idx.jxl` | `JXL ` 12, `ftyp` 20, `jxlp` 1284, 93, 114, 143, 143, then `jxli` 34 |
| `exifraw.jxl` | `JXL `, `ftyp`, `jxlp` 16, `Exif` 146 ("Uncompressed Exif metadata"), `jxlp` 2149 |
| `exifbox.jxl` | `JXL `, `ftyp`, `jxlp` 16, `brob` 102 ("Brotli-compressed Exif metadata"), `jxlp` 2149 |
| `xmpb.jxl` | `JXL `, `ftyp`, `jxlp` 16, `brob` 53 ("Brotli-compressed xml  metadata"), `jxlp` 2149 |
| `recon.jxl` | `JXL `, `ftyp`, `jxlp` 17, `jbrd` 183, `jxlp` 1796 |
| `exifrecon0.jxl` | `JXL `, `ftyp`, `jxlp` 17, `jbrd` 186, `Exif` 146, `jxlp` 1796 |

`jxlinfo` reports a 64x48 image in every file, 8-bit RGB, `Orientation: 1`; `idx.jxl` and `anim0.jxl` are a five-frame animation (`Ticks per second (numerator / denominator): 100 / 1`, each frame 200.0 ms), and `jxlinfo` prints `Frame index box present` for `idx.jxl`. `exiftool -a -G1 -s` on `exifraw.jxl` and `exifrecon0.jxl` reads `Make: TestMake`, `Model: TestModel`.

The codestream bytes of the `jxlp` parts of `plain`, `exifraw`, `exifbox`, `xmp` and `xmpb` joined in order are byte-identical to `naked.jxl` (checked with a short Python script that walks the boxes, and by the crate test). The joined parts of `idx.jxl` equal `anim0.jxl` (1717 bytes).

## Not covered

No installed tool writes a `jhgm` gain-map box (`cjxl` 0.12.0 has no gain-map option; no other JPEG XL writer is installed), a `jumb` box or a `jxpl` box. `jhgm` is therefore not typed in code.
