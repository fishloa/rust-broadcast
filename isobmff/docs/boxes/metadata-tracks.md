# Metadata tracks and timed events

[isobmff on docs.rs](https://docs.rs/isobmff) · [README][crate-readme] · [Index][index] · [Movie, tracks and media information][movie_and_tracks] · [Sample tables and sample groups][sample_tables] · [Movie fragments and event messages][fragments] · [Protection and encryption][encryption] · [Metadata and user data][metadata] · [Metadata tracks and timed events][metadata_tracks] · [Still images and items][still_images] · [QuickTime][quicktime] · [Hint tracks, file delivery and streaming formats][hint_and_delivery] · [Other boxes][other_boxes] · [Sample entries][sample_entries] · [Codec configuration records and sample-entry children][codec_config] · [Sample groups][sample_groups] · [Identifiers typed as enums][identifiers] · [What is held but not typed][not_typed]

Boxes of metadata and event tracks. Generated: see the [index][index].
<!-- BEGIN GENERATED: mp4-boxes-metadata-tracks (tools/gen-mp4-boxes-doc.py) -->
13 boxes.

| Code | What it is, standard | Fields |
|---|---|---|
| `bxml` | **Binary XML Box**<br>[`BinaryXmlBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.BinaryXmlBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.11.2.<br>also ISO/IEC 14496-12:2026 §12.3.3</sub> | `data()`: `&[u8]`<br>`flags()`: `u32`<br>`version()`: `u8` |
| `cprt` | **Copyright Box**<br>[`CopyrightBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.CopyrightBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.10.2.<br>also ISO/IEC 14496-12:2026 §12.3.3</sub> | `flags()`: `u32`<br>`is_null_terminated()`: `bool`<br>`language()`: `u16`<br>`notice()`: `&[u8]`<br>`notice_str()`: `Option<&str>`<br>`version()`: `u8` |
| `cstb` | **Correct Start Time Box**<br>[`CorrectStartTimeBox`](https://docs.rs/isobmff/latest/isobmff/onvif_export/struct.CorrectStartTimeBox.html)<br>read + write · typed from the specification only, no real file<br><sub>ISO/IEC 14496-12:2026 (no clause cited)</sub> | `entries()`: `&[`[`CorrectStartTimeEntry`](https://docs.rs/isobmff/latest/isobmff/onvif_export/struct.CorrectStartTimeEntry.html)`]` |
| `emeb` | **Event Message Empty Box**<br>[`EventMessageEmptyBox`](https://docs.rs/isobmff/latest/isobmff/event_track/struct.EventMessageEmptyBox.html)<br>read + write · in no MP4RA table<br><sub>ISO/IEC 14496-12:2026 §12.3.3</sub> | `trailing()`: `&[u8]` |
| `emib` | **Event Message Instance Box**<br>[`EventMessageInstanceBox`](https://docs.rs/isobmff/latest/isobmff/event_track/struct.EventMessageInstanceBox.html)<br>read + write · in no MP4RA table<br><sub>ISO/IEC 14496-12:2026 §12.3.3</sub> | `event_duration()`: `u32`<br>`flags()`: `u32`<br>`id()`: `u32`<br>`message_data()`: `&[u8]`<br>`presentation_time_delta()`: `i64`<br>`reserved()`: `u32`<br>`scheme_id_uri()`: `&`[`EventString`](https://docs.rs/isobmff/latest/isobmff/event_track/struct.EventString.html)<br>`value()`: `&`[`EventString`](https://docs.rs/isobmff/latest/isobmff/event_track/struct.EventString.html)<br>`version()`: `u8` |
| `evti` | **Event Information Box**<br>[`EventInformationBox`](https://docs.rs/isobmff/latest/isobmff/atsc_event/struct.EventInformationBox.html)<br>read + write · typed from the specification only, no real file<br><sub>ISOBMFF NUL-terminated strings: A/337 does not restate their t (no clause cited)</sub> | `duration()`: `u32`<br>`event_data()`: `&[u8]`<br>`event_id()`: `u32`<br>`flags()`: `u32`<br>`presentation_time_delta()`: `u32`<br>`scheme_id_uri()`: `&[u8]`<br>`timescale()`: `u32`<br>`value()`: `&[u8]`<br>`version()`: `u8` |
| `keyd` | **Metadata Key Declaration Box**<br>[`MetadataKeyDeclarationBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.MetadataKeyDeclarationBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §12.8.4.4.<br>also ISO/IEC 14496-12:2026 §12.3.3</sub> | `key_namespace()`: `u32`<br>`key_value()`: `&[u8]`<br>`key_value_str()`: `Option<&str>` |
| `loca` | **Metadata Locale Box**<br>[`MetadataLocaleBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.MetadataLocaleBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §12.8.4.5.<br>also ISO/IEC 14496-12:2026 §12.3.3</sub> | `locale_str()`: `Option<&str>`<br>`locale_string()`: `&[u8]` |
| `setu` | **Metadata Setup Box**<br>[`MetadataSetupBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.MetadataSetupBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §12.8.4.6.<br>also ISO/IEC 14496-12:2026 §12.3.3</sub> | `data()`: `&[u8]` |
| `suep` | **Surveillance Export Box**<br>[`SurveillanceExportBox`](https://docs.rs/isobmff/latest/isobmff/onvif_export/struct.SurveillanceExportBox.html)<br>read + write · typed from the specification only, no real file<br><sub>ISO/IEC 14496-12:2026 (no clause cited)</sub> | `entries()`: `&[`[`SurveillanceExportEntry`](https://docs.rs/isobmff/latest/isobmff/onvif_export/struct.SurveillanceExportEntry.html)`]`<br>`export_operator()`: `&[u8]`<br>`export_unit_mac()`: `&[u8]`<br>`export_unit_name()`: `&[u8]`<br>`export_unit_time()`: `u64`<br>`export_unit_url()`: `&[u8]`<br>`flags()`: `u32`<br>`version()`: `u8` |
| `uri` | **URI Box**<br>[`UriBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.UriBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §12.3.3.<br>also ISO/IEC 14496-12:2026 §12.3.3</sub> | `flags()`: `u32`<br>`uri()`: `&[u8]`<br>`uri_str()`: `Option<&str>`<br>`version()`: `u8` |
| `uriI` | **URI Initialization Box**<br>[`UriInitBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.UriInitBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §12.3.3.<br>also ISO/IEC 14496-12:2026 §12.3.3</sub> | `data()`: `&[u8]`<br>`flags()`: `u32`<br>`version()`: `u8` |
| `xml` | **XML Box**<br>[`XmlBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.XmlBox.html)<br>read + write<br><sub>ISO/IEC 14496-12:2026 §8.11.2.<br>also ISO/IEC 14496-12:2026 §12.3.3</sub> | `flags()`: `u32`<br>`is_null_terminated()`: `bool`<br>`version()`: `u8`<br>`xml()`: `&[u8]`<br>`xml_str()`: `Option<&str>` |
<!-- END GENERATED: mp4-boxes-metadata-tracks -->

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
