# QuickTime

[isobmff on docs.rs](https://docs.rs/isobmff) · [README][crate-readme] · [Index][index] · [Movie, tracks and media information][movie_and_tracks] · [Sample tables and sample groups][sample_tables] · [Movie fragments and event messages][fragments] · [Protection and encryption][encryption] · [Metadata and user data][metadata] · [Metadata tracks and timed events][metadata_tracks] · [Still images and items][still_images] · [QuickTime][quicktime] · [Hint tracks, file delivery and streaming formats][hint_and_delivery] · [Other boxes][other_boxes] · [Sample entries][sample_entries] · [Codec configuration records and sample-entry children][codec_config] · [Sample groups][sample_groups] · [Identifiers typed as enums][identifiers] · [What is held but not typed][not_typed]

Atoms a `.mov` carries. Generated: see the [index][index].
<!-- BEGIN GENERATED: mp4-boxes-quicktime (tools/gen-mp4-boxes-doc.py) -->
## Boxes (8)

| Code | What it is, standard | Fields |
|---|---|---|
| `blin` | **Stereo Camera System Baseline Box**<br>[`StereoCameraSystemBaselineBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.StereoCameraSystemBaselineBox.html)<br>read + write · in no MP4RA table<br><sub>Apple stereo video signalling: the video extended usage (no clause cited)</sub> | `baseline_value()`: `u32`<br>`flags()`: `u32`<br>`trailing()`: `&[u8]`<br>`version()`: `u8` |
| `cams` | **Stereo Camera System Baseline Box**<br>[`StereoCameraSystemBaselineBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.StereoCameraSystemBaselineBox.html)<br>read + write · in no MP4RA table<br><sub>Apple stereo video signalling: the video extended usage (no clause cited)</sub> | `baseline_value()`: `u32`<br>`flags()`: `u32`<br>`trailing()`: `&[u8]`<br>`version()`: `u8` |
| `cmfy` | **Stereo Comfort Disparity Adjustment Box**<br>[`StereoComfortDisparityAdjustmentBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.StereoComfortDisparityAdjustmentBox.html)<br>read + write · in no MP4RA table<br><sub>Apple stereo video signalling: the video extended usage (no clause cited)</sub> | `disparity_adjustment()`: `i32`<br>`flags()`: `u32`<br>`in_range()`: `bool`<br>`trailing()`: `&[u8]`<br>`version()`: `u8` |
| `eyes` | **Stereo View Box**<br>[`StereoViewBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.StereoViewBox.html)<br>read + write · in no MP4RA table<br><sub>Apple stereo video signalling: the video extended usage (no clause cited)</sub> | `baseline()`:<br>&emsp;`Option<&`[`StereoCameraSystemBaselineBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.StereoCameraSystemBaselineBox.html)`>`<br>`camera_system()`:<br>&emsp;`Option<&StereoCameraSystemBox>`<br>`children()`: `&[`[`StereoViewChild`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/enum.StereoViewChild.html)`]`<br>`comfort()`: `Option<&StereoComfortBox>`<br>`hero()`: `Option<&`[`HeroStereoEyeDescriptionBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.HeroStereoEyeDescriptionBox.html)`>`<br>`information()`:<br>&emsp;`Option<&`[`StereoViewInformationBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.StereoViewInformationBox.html)`>`<br>`required()`: `Option<&`[`RequiredBoxTypesBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.RequiredBoxTypesBox.html)`>`<br>`trailing()`: `&[u8]` |
| `hero` | **Hero Stereo Eye Description Box**<br>[`HeroStereoEyeDescriptionBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.HeroStereoEyeDescriptionBox.html)<br>read + write · in no MP4RA table<br><sub>Apple stereo video signalling: the video extended usage (no clause cited)</sub> | `flags()`: `u32`<br>`hero_eye()`: [`HeroEye`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/enum.HeroEye.html)<br>`trailing()`: `&[u8]`<br>`version()`: `u8` |
| `must` | **Required Box Types Box**<br>[`RequiredBoxTypesBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.RequiredBoxTypesBox.html)<br>read + write · in no MP4RA table<br><sub>Apple stereo video signalling: the video extended usage (no clause cited)</sub> | `flags()`: `u32`<br>`required()`:<br>&emsp;`impl Iterator<`[`Item`](https://docs.rs/isobmff/latest/isobmff/item_reader/struct.Item.html)` = [u8; BOX_TYPE_SIZE]> + '_`<br>`required_box_types()`: `&[[u8; BOX_TYPE_SIZE]]`<br>`trailing()`: `&[u8]`<br>`version()`: `u8` |
| `prji` | **Projection Information Box**<br>[`ProjectionInformationBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.ProjectionInformationBox.html)<br>read + write · in no MP4RA table<br><sub>Apple stereo video signalling: the video extended usage (no clause cited)</sub> | `flags()`: `u32`<br>`projection_kind()`: [`ProjectionKind`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/enum.ProjectionKind.html)<br>`trailing()`: `&[u8]`<br>`version()`: `u8` |
| `rect` | **Rectilinear Projection Box**<br>[`RectilinearProjectionBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/stereo_video/struct.RectilinearProjectionBox.html)<br>read + write · in no MP4RA table<br><sub>Apple stereo video signalling: the video extended usage (no clause cited)</sub> | `flags()`: `u32`<br>`trailing()`: `&[u8]`<br>`version()`: `u8` |

## Quicktime atoms (5)

| Code | What it is, standard | Fields |
|---|---|---|
| `albm` | **Udta Text**<br>[`UdtaText`](https://docs.rs/isobmff/latest/isobmff/metadata/udta/struct.UdtaText.html)<br>write · bytes kept: `plain_tail`<br><sub>ISO/IEC 14496-12:2026 §8.10.1</sub> | `key`: `[u8; BOX_TYPE_SIZE]`<br>`translations`: `Vec<`[`UdtaTextTranslation`](https://docs.rs/isobmff/latest/isobmff/metadata/udta/struct.UdtaTextTranslation.html)`>`<br>`plain_tail`: `Vec<u8>` |
| `auth` | **Udta Text**<br>[`UdtaText`](https://docs.rs/isobmff/latest/isobmff/metadata/udta/struct.UdtaText.html)<br>write · bytes kept: `plain_tail`<br><sub>ISO/IEC 14496-12:2026 §8.10.1</sub> | `key`: `[u8; BOX_TYPE_SIZE]`<br>`translations`: `Vec<`[`UdtaTextTranslation`](https://docs.rs/isobmff/latest/isobmff/metadata/udta/struct.UdtaTextTranslation.html)`>`<br>`plain_tail`: `Vec<u8>` |
| `cprt` | **Copyright Box**<br>[`CopyrightBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.CopyrightBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.10.2.<br>also ISO/IEC 14496-12:2026 §12.3.3</sub> | `flags()`: `u32`<br>`is_null_terminated()`: `bool`<br>`language()`: `u16`<br>`notice()`: `&[u8]`<br>`notice_str()`: `Option<&str>`<br>`version()`: `u8` |
| `elng` | **Extended Language Box**<br>[`ExtendedLanguageBox`](https://docs.rs/isobmff/latest/isobmff/track_desc/struct.ExtendedLanguageBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.4.6.<br>also ISO/IEC 14496-12:2026 §8.4.6</sub> | `flags()`: `u32`<br>`language()`: `&[u8]`<br>`language_str()`: `Option<&str>` |
| `load` | **Preload Box**<br>[`PreloadBox`](https://docs.rs/isobmff/latest/isobmff/quicktime/preload/struct.PreloadBox.html)<br>read + write<br><sub>QuickTime File Format. `preload_duration` of `0xF (no clause cited)</sub> | `preload_duration()`: `u32`<br>`preload_flags()`: `u32`<br>`preload_start_time()`: `u32` |
<!-- END GENERATED: mp4-boxes-quicktime -->

[codec_config]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md
[encryption]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md
[fragments]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md
[hint_and_delivery]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md
[identifiers]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md
[index]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md
[metadata]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md
[metadata_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md
[movie_and_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md
[not_typed]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md
[other_boxes]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md
[quicktime]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md
[sample_entries]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md
[sample_groups]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md
[sample_tables]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md
[still_images]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md
