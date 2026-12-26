# Sample groups

[isobmff on docs.rs](https://docs.rs/isobmff) · [README](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md) · [Index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md) · [Movie, tracks and media information](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md) · [Sample tables and sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md) · [Movie fragments and event messages](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md) · [Protection and encryption](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md) · [Metadata and user data](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md) · [Metadata tracks and timed events](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md) · [Still images and items](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md) · [QuickTime](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md) · [Hint tracks, file delivery and streaming formats](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md) · [Other boxes](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md) · [Sample entries](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md) · [Codec configuration records and sample-entry children](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md) · [Sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md) · [Identifiers typed as enums](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md) · [What is held but not typed](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md)

`grouping_type` values of `sbgp`/`sgpd`. Generated: see the [index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-sample-groups (tools/gen-mp4-boxes-doc.py) -->
## Grouping types (60)

Identified by [`SampleGroupType`](https://docs.rs/isobmff/latest/isobmff/registered/enum.SampleGroupType.html); a group's entry is typed where a type is named below.

| Code | What it is | Fields | Standard |
|---|---|---|---|
| `3gag` | **3GPP PSS Annex G video buffer parameters**<br>identifier | the entry is read through the group-description box | ETSI TS 126 244 |
| `aebr` | **Auto exposure bracketing sample group**<br>[`AutoExposureProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.AutoExposureProperty.html)<br>read + write | `exposure_numerator()`: `i8`<br>`exposure_step()`: `i8` | ISO/IEC 23008-12:2025 6.8.6.2 |
| `afbr` | **Flash exposure bracketing sample group**<br>[`FlashExposureProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.FlashExposureProperty.html)<br>read + write | `flash_exposure_denominator()`: `i8`<br>`flash_exposure_numerator()`: `i8` | ISO/IEC 23008-12:2025 6.8.6.5 |
| `alst` | **Alternative startup sequence sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 10.6 |
| `aud` | **Access unit delimiter sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `av1M` | **AV1 metadata sample group**<br>identifier | the entry is read through the group-description box | AV1 ISOBMFF binding |
| `av1f` | **AV1 forward key frame sample group**<br>identifier | the entry is read through the group-description box | AV1 ISOBMFF binding |
| `av1m` | **AV1 multi-frame sample group**<br>identifier | the entry is read through the group-description box | AV1 ISOBMFF binding |
| `av1s` | **AV1 switch frame sample group**<br>identifier | the entry is read through the group-description box | AV1 ISOBMFF binding |
| `avcb` | **AVC HRD parameters**<br>identifier | the entry is read through the group-description box | ETSI TS 126 244 |
| `avll` | **AVC layer sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `avss` | **AVC sub-sequence sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `casg` | **Clean aperture sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 10.4 |
| `dcfi` | **VVC decoding capability information sample group**<br>identifier | the entry is read through the group-description box | named by the MPEG FileFormatConformance suite; body not typed |
| `dobr` | **Depth of field bracketing sample group**<br>[`DepthOfFieldProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.DepthOfFieldProperty.html)<br>read + write | `f_stop_denominator()`: `i8`<br>`f_stop_numerator()`: `i8` | ISO/IEC 23008-12:2025 6.8.6.6 |
| `drap` | **Dependent random access point sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 10.5 |
| `dtrt` | **Decode re-timing sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `edrp` | **EDRAP sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 10.5 |
| `eob` | **End of bitstream sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `eos` | **End of sequence sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `eqiv` | **Visual equivalence sample group**<br>value `EntityGroupType::Eqiv` of [`EntityGroupType`](https://docs.rs/isobmff/latest/isobmff/item/enum.EntityGroupType.html)<br>identifier | selects the layout of the entry | ISO/IEC 23008-12:2025 6.8.1.2 |
| `esgh` | **Essential descriptions hierarchy sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 10.8 |
| `fobr` | **Focus bracketing sample group**<br>[`FocusProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.FocusProperty.html)<br>read + write | `focus_distance_denominator()`: `u16`<br>`focus_distance_numerator()`: `u16` | ISO/IEC 23008-12:2025 6.8.6.4 |
| `it35` | **T.35 sample group**<br>value `ItemType::It35` of [`ItemType`](https://docs.rs/isobmff/latest/isobmff/item/enum.ItemType.html)<br>identifier | selects the layout of the entry | ISO/IEC 14496-12:2026 10.9 |
| `lbli` | **L-HEVC external base layer sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 9.6.1 |
| `linf` | **Layer information sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `minp` | **VVC mixed NAL unit type pictures sample group**<br>identifier | the entry is read through the group-description box | named by the MPEG FileFormatConformance suite; body not typed |
| `mvif` | **Multiview information sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `nalm` | **NAL unit map sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `oinf` | **Operating points information sample group**<br>[`OperatingPointsInformationProperty`](https://docs.rs/isobmff/latest/isobmff/operating_points/struct.OperatingPointsInformationProperty.html)<br>read + write | `record()`: `&`[`OperatingPointsRecord`](https://docs.rs/isobmff/latest/isobmff/operating_points/struct.OperatingPointsRecord.html)<br>`trailing()`: `&[u8]` | ISO/IEC 14496-15:2017 9.6.2 |
| `opth` | **Operating point decode time hint sample group**<br>identifier | the entry is read through the group-description box | named by the MPEG FileFormatConformance suite; body not typed |
| `pano` | **Panorama sample group**<br>[`PanoramaProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.PanoramaProperty.html)<br>read + write | `columns_minus_one()`: `Option<u8>`<br>`direction()`: [`PanoramaDirection`](https://docs.rs/isobmff/latest/isobmff/image_props/enum.PanoramaDirection.html)<br>`rows_minus_one()`: `Option<u8>` | ISO/IEC 23008-12:2025 6.8.8 |
| `pase` | **Parameter set sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `pasr` | **Pixel aspect ratio sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 10.3 |
| `prol` | **Audio pre-roll sample group**<br>value `SgpdEntry::Prol` of [`SgpdEntry`](https://docs.rs/isobmff/latest/isobmff/sample_groups/enum.SgpdEntry.html)<br>identifier | selects the layout of the entry | ISO/IEC 14496-12:2026 10.2 |
| `pss1` | **In-band parameter set indication sample group**<br>identifier | the entry is read through the group-description box | named by the MPEG FileFormatConformance suite; body not typed |
| `rap` | **Random access point sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 10.4 |
| `rash` | **Rate share sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 10.10 |
| `refs` | **Direct reference samples list**<br>[`DirectReferenceSamplesList`](https://docs.rs/isobmff/latest/isobmff/image_sequence/struct.DirectReferenceSamplesList.html)<br>read + write | `direct_reference_sample_ids()`: `&[u32]`<br>`sample_id()`: `u32` | ISO/IEC 23008-12:2025 7.4.1 |
| `regm` | **Region annotation map sample group**<br>[`RegionAnnotationMap`](https://docs.rs/isobmff/latest/isobmff/region/struct.RegionAnnotationMap.html)<br>read + write | `body_len()`: `usize`<br>`entries()`: `&[`[`RegionAnnotation`](https://docs.rs/isobmff/latest/isobmff/region/struct.RegionAnnotation.html)`]` | ISO/IEC 23008-12:2025 11.4.3.1 |
| `roll` | **Pre/post roll sample group**<br>[`SgpdEntry`](https://docs.rs/isobmff/latest/isobmff/sample_groups/enum.SgpdEntry.html)<br>write | variants: `Roll`, `Prol`, `Eqiv`, `Aebr`, `Wbbr`, `Fobr`, `Afbr`, `Dobr`, `Pano`, `Refs`, `Regm`, `Udes`, `Trif`, `Oinf` and 1 more | ISO/IEC 14496-12:2026 10.1 |
| `rror` | **Rectangular region order sample group**<br>identifier | the entry is read through the group-description box | named by the MPEG FileFormatConformance suite; body not typed |
| `sap` | **Stream access point sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 10.7 |
| `scif` | **Scalable information sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `scnm` | **Scalable NAL unit map sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `spid` | **VVC subpicture ID sample group**<br>identifier | the entry is read through the group-description box | named by the MPEG FileFormatConformance suite; body not typed |
| `spli` | **VVC subpicture level information sample group**<br>identifier | the entry is read through the group-description box | named by the MPEG FileFormatConformance suite; body not typed |
| `spor` | **VVC subpicture order sample group**<br>identifier | the entry is read through the group-description box | named by the MPEG FileFormatConformance suite; body not typed |
| `stmi` | **Sample-to-metadata-item sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 |
| `stsa` | **Step-wise temporal layer sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `sulm` | **VVC subpicture layout map sample group**<br>identifier | the entry is read through the group-description box | named by the MPEG FileFormatConformance suite; body not typed |
| `sync` | **Sync sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `tele` | **Temporal level sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-12:2026 10.5 |
| `trif` | **Tile region sample group**<br>[`TileRegionGroupEntry`](https://docs.rs/isobmff/latest/isobmff/nalu_config_ext/struct.TileRegionGroupEntry.html)<br>read + write | `body_len()`: `usize`<br>`group_id()`: `u16`<br>`region()`: `Option<&`[`TileRegion`](https://docs.rs/isobmff/latest/isobmff/nalu_config_ext/struct.TileRegion.html)`>`<br>`region_height()`: `u16`<br>`region_width()`: `u16`<br>`reserved()`: `u8` | ISO/IEC 14496-15:2017 10.3 |
| `tsas` | **Temporal sub-layer access sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 8.4.6 |
| `tscl` | **Temporal layer sample group**<br>identifier | the entry is read through the group-description box | ISO/IEC 14496-15:2017 |
| `udes` | **User description sample group**<br>[`UserDescriptionProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.UserDescriptionProperty.html)<br>read + write | `description()`: `&[u8]`<br>`lang()`: `&[u8]`<br>`name_bytes()`: `&[u8]`<br>`tags()`: `&[u8]` | ISO/IEC 23008-12:2025 11.4.3.2 |
| `vipr` | **View priority sample group**<br>[`ViewPriorityBox`](https://docs.rs/isobmff/latest/isobmff/nalu_scalable/struct.ViewPriorityBox.html)<br>read + write | `trailing()`: `&[u8]`<br>`views()`: `&[`[`ViewPriority`](https://docs.rs/isobmff/latest/isobmff/nalu_scalable/struct.ViewPriority.html)`]` | ISO/IEC 14496-15:2017 |
| `vopi` | **VVC operating points information sample group**<br>identifier | the entry is read through the group-description box | named by the MPEG FileFormatConformance suite; body not typed |
| `wbbr` | **White balance bracketing sample group**<br>[`WhiteBalanceProperty`](https://docs.rs/isobmff/latest/isobmff/image_props/struct.WhiteBalanceProperty.html)<br>read + write | `blue_amber()`: `u16`<br>`green_magenta()`: `i8` | ISO/IEC 23008-12:2025 6.8.6.3 |
<!-- END GENERATED: mp4-boxes-sample-groups -->
