# Metadata and user data

`udta`, `meta`, iTunes-style atoms, GoPro and camera metadata. Generated: see the [index](../MP4-BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-metadata (tools/gen-mp4-boxes-doc.py) -->
## Boxes (8)

| Code | Name | Rust type | Typed fields | Standard and clause | Read/write | Notes |
|---|---|---|---|---|---|---|
| `3gau` | The 3GPP application data unit info box | [`ApplicationDataUnitInfoBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ApplicationDataUnitInfoBox.html) | accessors: `entries` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §11.2 | read + write |  |
| `ID32` | ID32, the ID3v2 box (3GPP TS 26.244 Table 8.13) | [`Id3v2Box`](https://docs.rs/isobmff/latest/isobmff/?search=Id3v2Box) | accessors: `data`, `flags`, `language`, `language_code`, `pad`, `version` | 3GPP TS 26.244 Table 8.13 (no clause cited) | read + write | typed from the specification only, no real file |
| `keys` | The metadata item keys atom | [`Keys`](https://docs.rs/isobmff/latest/isobmff/?search=Keys) | `version`, `flags`, `entries` | QuickTime metadata item keys atom (no clause cited) | read + write |  |
| `meta` | The metadata box | [`Meta`](https://docs.rs/isobmff/latest/isobmff/?search=Meta) | `flavor`, `version`, `flags`, accessors: `correct_start_time`, `fd_item_information`, `handler`, `ilst`, `keys`, `surveillance_export` | ISO/IEC 14496-12:2026 defines `meta` a §8.11.1 | read + write |  |
| `spdb` | The Service Protection Description box | [`ServiceProtectionDescriptionBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ServiceProtectionDescriptionBox.html) | accessors: `flags`, `security_description`, `version` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §12.2.2 | read + write |  |
| `tfad` | The track fragment adjustment box | [`TrackFragmentAdjustmentBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.TrackFragmentAdjustmentBox.html) | no fields | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §13.3 | read + write |  |
| `tfma` | The track fragment media adjustment box | [`TrackFragmentMediaAdjustmentBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.TrackFragmentMediaAdjustmentBox.html) | accessors: `entries`, `flags`, `version` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §13.3 | read + write |  |
| `udta` | The user data box | [`Udta`](https://docs.rs/isobmff/latest/isobmff/?search=Udta) | private fields, no accessors | ISO/IEC 14496-12:2026 §8.10.1 | read + write |  |

## User-data atoms (24)

| Code | Name | Rust type | Typed fields | Standard and clause | Read/write | Notes |
|---|---|---|---|---|---|---|
| `albm` | - | - | - | - | - | named in module `metadata`; no type of its own |
| `alou` | Shared body of tlou/alou (a LoudnessBaseBox, §12.2.7.2) | [`LoudnessBaseBox`](https://docs.rs/isobmff/latest/isobmff/audio_boxes/struct.LoudnessBaseBox.html) | accessors: `entries`, `flags`, `kind`, `loudness_info_type`, `mae_group_id`, `mae_group_preset_id`, `version` | a §12.2.7.2 | read |  |
| `auth` | - | - | - | - | - | named in module `metadata`; no type of its own |
| `clsf` | The media classification box | [`MediaClassificationBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.MediaClassificationBox.html) | accessors: `classification_entity`, `classification_info`, `classification_table`, `language`, `terminator_and_padding` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §8.2 | read + write |  |
| `coll` | The collection name box | [`CollectionNameBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.CollectionNameBox.html) | accessors: `collection_name`, `language`, `terminator_and_padding` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §8.2 | read + write |  |
| `cprt` | Copyright Box | [`CopyrightBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.CopyrightBox.html) | accessors: `flags`, `is_null_terminated`, `language`, `notice`, `notice_str`, `version` | one bit then three 5-bit letters, §8.10.2.2 | read + write |  |
| `dscp` | - | - | - | - | - | named in module `metadata`; no type of its own |
| `gnre` | - | - | - | - | - | named in module `metadata`; no type of its own |
| `hinf` | The Hint Statistics Box | [`HintStatisticsBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.HintStatisticsBox.html) | accessors: `bytes_sent`, `children`, `largest_packet`, `packets_sent` | §9.1.5 | read + write |  |
| `hnti` | The Hint Information Box | [`HintInformationBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.HintInformationBox.html) | accessors: `children`, `rtp`, `sdp` | §9.1.4 | read + write |  |
| `kind` | Track Kind Box | [`KindBox`](https://docs.rs/isobmff/latest/isobmff/track_desc/struct.KindBox.html) | accessors: `flags`, `scheme_uri`, `scheme_uri_str`, `value`, `value_str` | ISO/IEC 14496-12:2026 §8.10.4 | read + write |  |
| `kywd` | The media keywords box | [`KeywordsBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.KeywordsBox.html) | accessors: `keywords`, `language`, `terminators_and_padding` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §8.2 | read + write |  |
| `loci` | The 3GPP Location Information box | [`Loci`](https://docs.rs/isobmff/latest/isobmff/?search=Loci) | `version`, `flags`, `language`, `role`, `longitude`, `latitude`, accessors: `additional_notes`, `altitude_metres`, `astronomical_body`, `latitude_degrees`, `longitude_degrees` | QuickTime `©xyz` ISO 6709 string and the 3GPP `loc (no clause cited) | read + write |  |
| `ludt` | Audio Stream Loudness Box | [`LoudnessBox`](https://docs.rs/isobmff/latest/isobmff/audio_boxes/struct.LoudnessBox.html) | accessors: `album`, `track` | ISO/IEC 14496-12:2026 §12.2.7 | read + write |  |
| `orie` | The orientation information box | [`OrientationInformationBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.OrientationInformationBox.html) | accessors: `digital_zoom`, `optical_zoom`, `pan`, `pan_indication`, `rotation`, `tilt` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §8.2 | read + write |  |
| `perf` | - | - | - | - | - | named in module `metadata`; no type of its own |
| `rtng` | The media rating box | [`MediaRatingBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.MediaRatingBox.html) | accessors: `language`, `rating_criteria`, `rating_entity`, `rating_info`, `terminator_and_padding` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §8.2 | read + write |  |
| `strk` | Sub Track Box | [`SubTrackBox`](https://docs.rs/isobmff/latest/isobmff/track_desc/struct.SubTrackBox.html) | accessors: `definition`, `information`, `other_boxes` | ISO/IEC 14496-12:2026 §8.13.3 | read + write |  |
| `thmb` | The thumbnail box | [`ThumbnailBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThumbnailBox.html) | accessors: `data`, `format` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §8.2 | read + write |  |
| `titl` | - | - | - | - | - | named in module `metadata`, `oma_drm`; no type of its own |
| `tlou` | Shared body of tlou/alou (a LoudnessBaseBox, §12.2.7.2) | [`LoudnessBaseBox`](https://docs.rs/isobmff/latest/isobmff/audio_boxes/struct.LoudnessBaseBox.html) | accessors: `entries`, `flags`, `kind`, `loudness_info_type`, `mae_group_id`, `mae_group_preset_id`, `version` | a §12.2.7.2 | read |  |
| `tsel` | Track Selection Box | [`TrackSelectionBox`](https://docs.rs/isobmff/latest/isobmff/track_desc/struct.TrackSelectionBox.html) | accessors: `attribute_types`, `attributes`, `flags`, `switch_group` | ISO/IEC 14496-12:2026 §8.10.3 | read + write |  |
| `urat` | The user-rating box | [`UserRatingBox`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.UserRatingBox.html) | accessors: `star_rating` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §8.2 | read + write |  |
| `yrrc` | - | - | - | - | - | named in module `metadata`; no type of its own |
<!-- END GENERATED: mp4-boxes-metadata -->
