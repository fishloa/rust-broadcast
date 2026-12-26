# Sample groups

[isobmff on docs.rs](https://docs.rs/isobmff) · [README](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md) · [Index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md) · [Movie, tracks and media information](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md) · [Sample tables and sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md) · [Movie fragments and event messages](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md) · [Protection and encryption](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md) · [Metadata and user data](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md) · [Metadata tracks and timed events](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md) · [Still images and items](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md) · [QuickTime](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md) · [Hint tracks, file delivery and streaming formats](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md) · [Other boxes](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md) · [Sample entries](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md) · [Codec configuration records and sample-entry children](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md) · [Sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md) · [Identifiers typed as enums](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md) · [What is held but not typed](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md)

`grouping_type` values of `sbgp`/`sgpd`. Generated: see the [index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-sample-groups (tools/gen-mp4-boxes-doc.py) -->
## Grouping types (60)

Identified by [`SampleGroupType`](https://docs.rs/isobmff/latest/isobmff/registered/enum.SampleGroupType.html); a group's entry is typed where a type is named below.

| Code | Meaning and standard, entry type, typed fields |
|---|---|
| `3gag` | 3GPP PSS Annex G video buffer parameters (ETSI TS 126 244)<br>identifier; the entry is read through the group-description box |
| `aebr` | Auto exposure bracketing sample group (ISO/IEC 23008-12:2025 6.8.6.2)<br>[`AutoExposureProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.AutoExposureProperty.html), read + write<br>Fields: accessors: `exposure_numerator`, `exposure_step` |
| `afbr` | Flash exposure bracketing sample group (ISO/IEC 23008-12:2025 6.8.6.5)<br>[`FlashExposureProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.FlashExposureProperty.html), read + write<br>Fields: accessors: `flash_exposure_denominator`, `flash_exposure_numerator` |
| `alst` | Alternative startup sequence sample group (ISO/IEC 14496-12:2026 10.6)<br>identifier; the entry is read through the group-description box |
| `aud` | Access unit delimiter sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `av1M` | AV1 metadata sample group (AV1 ISOBMFF binding)<br>identifier; the entry is read through the group-description box |
| `av1f` | AV1 forward key frame sample group (AV1 ISOBMFF binding)<br>identifier; the entry is read through the group-description box |
| `av1m` | AV1 multi-frame sample group (AV1 ISOBMFF binding)<br>identifier; the entry is read through the group-description box |
| `av1s` | AV1 switch frame sample group (AV1 ISOBMFF binding)<br>identifier; the entry is read through the group-description box |
| `avcb` | AVC HRD parameters (ETSI TS 126 244)<br>identifier; the entry is read through the group-description box |
| `avll` | AVC layer sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `avss` | AVC sub-sequence sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `casg` | Clean aperture sample group (ISO/IEC 14496-12:2026 10.4)<br>identifier; the entry is read through the group-description box |
| `dcfi` | VVC decoding capability information sample group (named by the MPEG FileFormatConformance suite; body not typed)<br>identifier; the entry is read through the group-description box |
| `dobr` | Depth of field bracketing sample group (ISO/IEC 23008-12:2025 6.8.6.6)<br>[`DepthOfFieldProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.DepthOfFieldProperty.html), read + write<br>Fields: accessors: `f_stop_denominator`, `f_stop_numerator` |
| `drap` | Dependent random access point sample group (ISO/IEC 14496-12:2026 10.5)<br>identifier; the entry is read through the group-description box |
| `dtrt` | Decode re-timing sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `edrp` | EDRAP sample group (ISO/IEC 14496-12:2026 10.5)<br>identifier; the entry is read through the group-description box |
| `eob` | End of bitstream sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `eos` | End of sequence sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `eqiv` | Visual equivalence sample group (ISO/IEC 23008-12:2025 6.8.1.2)<br>identifier; the entry is read through the group-description box |
| `esgh` | Essential descriptions hierarchy sample group (ISO/IEC 14496-12:2026 10.8)<br>identifier; the entry is read through the group-description box |
| `fobr` | Focus bracketing sample group (ISO/IEC 23008-12:2025 6.8.6.4)<br>[`FocusProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.FocusProperty.html), read + write<br>Fields: accessors: `focus_distance_denominator`, `focus_distance_numerator` |
| `it35` | T.35 sample group (ISO/IEC 14496-12:2026 10.9)<br>identifier; the entry is read through the group-description box |
| `lbli` | L-HEVC external base layer sample group (ISO/IEC 14496-15:2017 9.6.1)<br>identifier; the entry is read through the group-description box |
| `linf` | Layer information sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `minp` | VVC mixed NAL unit type pictures sample group (named by the MPEG FileFormatConformance suite; body not typed)<br>identifier; the entry is read through the group-description box |
| `mvif` | Multiview information sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `nalm` | NAL unit map sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `oinf` | Operating points information sample group (ISO/IEC 14496-15:2017 9.6.2)<br>[`OperatingPointsInformationProperty`](https://docs.rs/isobmff/latest/isobmff/operating_points/struct.OperatingPointsInformationProperty.html), read + write<br>Fields: accessors: `record`, `trailing` |
| `opth` | Operating point decode time hint sample group (named by the MPEG FileFormatConformance suite; body not typed)<br>identifier; the entry is read through the group-description box |
| `pano` | Panorama sample group (ISO/IEC 23008-12:2025 6.8.8)<br>[`PanoramaProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.PanoramaProperty.html), read + write<br>Fields: accessors: `columns_minus_one`, `direction`, `rows_minus_one` |
| `pase` | Parameter set sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `pasr` | Pixel aspect ratio sample group (ISO/IEC 14496-12:2026 10.3)<br>identifier; the entry is read through the group-description box |
| `prol` | Audio pre-roll sample group (ISO/IEC 14496-12:2026 10.2)<br>identifier; the entry is read through the group-description box |
| `pss1` | In-band parameter set indication sample group (named by the MPEG FileFormatConformance suite; body not typed)<br>identifier; the entry is read through the group-description box |
| `rap` | Random access point sample group (ISO/IEC 14496-12:2026 10.4)<br>identifier; the entry is read through the group-description box |
| `rash` | Rate share sample group (ISO/IEC 14496-12:2026 10.10)<br>identifier; the entry is read through the group-description box |
| `refs` | Direct reference samples list (ISO/IEC 23008-12:2025 7.4.1)<br>[`DirectReferenceSamplesList`](https://docs.rs/isobmff/latest/isobmff/image_sequence/struct.DirectReferenceSamplesList.html), read + write<br>Fields: accessors: `direct_reference_sample_ids`, `sample_id` |
| `regm` | Region annotation map sample group (ISO/IEC 23008-12:2025 11.4.3.1)<br>[`RegionAnnotationMap`](https://docs.rs/isobmff/latest/isobmff/region/struct.RegionAnnotationMap.html), read + write<br>Fields: accessors: `body_len`, `entries` |
| `roll` | Pre/post roll sample group (ISO/IEC 14496-12:2026 10.1)<br>[`SgpdEntry`](https://docs.rs/isobmff/latest/isobmff/sample_groups/enum.SgpdEntry.html),  + write<br>Fields: variants: `Roll`, `whose`, `Eqiv`, `Aebr`, `Wbbr`, `Fobr`, `Afbr`, `Dobr`, `Pano`, `Refs`, `Regm`, `Udes`, `Trif`, `Oinf`, `Unknown` |
| `rror` | Rectangular region order sample group (named by the MPEG FileFormatConformance suite; body not typed)<br>identifier; the entry is read through the group-description box |
| `sap` | Stream access point sample group (ISO/IEC 14496-12:2026 10.7)<br>identifier; the entry is read through the group-description box |
| `scif` | Scalable information sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `scnm` | Scalable NAL unit map sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `spid` | VVC subpicture ID sample group (named by the MPEG FileFormatConformance suite; body not typed)<br>identifier; the entry is read through the group-description box |
| `spli` | VVC subpicture level information sample group (named by the MPEG FileFormatConformance suite; body not typed)<br>identifier; the entry is read through the group-description box |
| `spor` | VVC subpicture order sample group (named by the MPEG FileFormatConformance suite; body not typed)<br>identifier; the entry is read through the group-description box |
| `stmi` | Sample-to-metadata-item sample group (ISO/IEC 14496-12:2026)<br>identifier; the entry is read through the group-description box |
| `stsa` | Step-wise temporal layer sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `sulm` | VVC subpicture layout map sample group (named by the MPEG FileFormatConformance suite; body not typed)<br>identifier; the entry is read through the group-description box |
| `sync` | Sync sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `tele` | Temporal level sample group (ISO/IEC 14496-12:2026 10.5)<br>identifier; the entry is read through the group-description box |
| `trif` | Tile region sample group (ISO/IEC 14496-15:2017 10.3)<br>[`TileRegionGroupEntry`](https://docs.rs/isobmff/latest/isobmff/nalu_config_ext/struct.TileRegionGroupEntry.html), read + write<br>Fields: accessors: `body_len`, `group_id`, `region`, `region_height`, `region_width`, `reserved` |
| `tsas` | Temporal sub-layer access sample group (ISO/IEC 14496-15:2017 8.4.6)<br>identifier; the entry is read through the group-description box |
| `tscl` | Temporal layer sample group (ISO/IEC 14496-15:2017)<br>identifier; the entry is read through the group-description box |
| `udes` | User description sample group (ISO/IEC 23008-12:2025 11.4.3.2)<br>[`UserDescriptionProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.UserDescriptionProperty.html), read + write<br>Fields: accessors: `description`, `lang`, `name_bytes`, `tags` |
| `vipr` | View priority sample group (ISO/IEC 14496-15:2017)<br>[`ViewPriorityBox`](https://docs.rs/isobmff/latest/isobmff/nalu_scalable/struct.ViewPriorityBox.html), read + write<br>Fields: accessors: `trailing`, `views` |
| `vopi` | VVC operating points information sample group (named by the MPEG FileFormatConformance suite; body not typed)<br>identifier; the entry is read through the group-description box |
| `wbbr` | White balance bracketing sample group (ISO/IEC 23008-12:2025 6.8.6.3)<br>[`WhiteBalanceProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.WhiteBalanceProperty.html), read + write<br>Fields: accessors: `blue_amber`, `green_magenta` |
<!-- END GENERATED: mp4-boxes-sample-groups -->
