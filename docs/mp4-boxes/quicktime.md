# QuickTime

Atoms a `.mov` carries. Generated: see the [index](../MP4-BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-quicktime (tools/gen-mp4-boxes-doc.py) -->
## Boxes (8)

| Code | Name | Rust type | Typed fields | Standard and clause | Read/write | Notes |
|---|---|---|---|---|---|---|
| `blin` | The stereo camera system baseline box | [`StereoCameraSystemBaselineBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.StereoCameraSystemBaselineBox.html) | accessors: `baseline_value`, `flags`, `trailing`, `version` | Apple stereo video signalling: the video extended usage (no clause cited) | read + write | not in any MP4RA table |
| `cams` | The stereo camera system baseline box | [`StereoCameraSystemBaselineBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.StereoCameraSystemBaselineBox.html) | accessors: `baseline_value`, `flags`, `trailing`, `version` | Apple stereo video signalling: the video extended usage (no clause cited) | read + write | not in any MP4RA table |
| `cmfy` | The stereo comfort disparity adjustment box | [`StereoComfortDisparityAdjustmentBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.StereoComfortDisparityAdjustmentBox.html) | accessors: `disparity_adjustment`, `flags`, `in_range`, `trailing`, `version` | Apple stereo video signalling: the video extended usage (no clause cited) | read + write | not in any MP4RA table |
| `eyes` | The stereo view box | [`StereoViewBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.StereoViewBox.html) | accessors: `baseline`, `camera_system`, `children`, `comfort`, `hero`, `information`, `required`, `trailing` | Apple stereo video signalling: the video extended usage (no clause cited) | read + write | not in any MP4RA table |
| `hero` | The hero stereo eye description box | [`HeroStereoEyeDescriptionBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.HeroStereoEyeDescriptionBox.html) | accessors: `flags`, `hero_eye`, `trailing`, `version` | Apple stereo video signalling: the video extended usage (no clause cited) | read + write | not in any MP4RA table |
| `must` | The required box types box | [`RequiredBoxTypesBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.RequiredBoxTypesBox.html) | accessors: `flags`, `required`, `required_box_types`, `trailing`, `version` | Apple stereo video signalling: the video extended usage (no clause cited) | read + write | not in any MP4RA table |
| `prji` | The projection information box | [`ProjectionInformationBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.ProjectionInformationBox.html) | accessors: `flags`, `projection_kind`, `trailing`, `version` | Apple stereo video signalling: the video extended usage (no clause cited) | read + write | not in any MP4RA table |
| `rect` | The rectilinear projection box | [`RectilinearProjectionBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.RectilinearProjectionBox.html) | accessors: `flags`, `trailing`, `version` | Apple stereo video signalling: the video extended usage (no clause cited) | read + write | not in any MP4RA table |

## Quicktime atoms (5)

| Code | Name | Rust type | Typed fields | Standard and clause | Read/write | Notes |
|---|---|---|---|---|---|---|
| `albm` | - | - | - | - | - | named in module `metadata`; no type of its own |
| `auth` | - | - | - | - | - | named in module `metadata`; no type of its own |
| `cprt` | Copyright Box | [`CopyrightBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.CopyrightBox.html) | accessors: `flags`, `is_null_terminated`, `language`, `notice`, `notice_str`, `version` | one bit then three 5-bit letters, §8.10.2.2 | read + write |  |
| `elng` | Extended Language Box | [`ExtendedLanguageBox`](https://docs.rs/isobmff/latest/isobmff/track_desc/struct.ExtendedLanguageBox.html) | accessors: `flags`, `language`, `language_str` | ISO/IEC 14496-12:2026 §8.4.6 | read + write |  |
| `load` | Track loading settings atom | [`PreloadBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.PreloadBox.html) | accessors: `preload_duration`, `preload_flags`, `preload_start_time` | QuickTime File Format. `preload_duration` of `0xF (no clause cited) | read + write |  |
<!-- END GENERATED: mp4-boxes-quicktime -->
