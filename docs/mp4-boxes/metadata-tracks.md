# Metadata tracks and timed events

Boxes of metadata and event tracks. Generated: see the [index](../MP4-BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-metadata-tracks (tools/gen-mp4-boxes-doc.py) -->
13 boxes.

| Code | Name | Rust type | Typed fields | Standard and clause | Read/write | Notes |
|---|---|---|---|---|---|---|
| `bxml` | Binary XML Box | [`BinaryXmlBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.BinaryXmlBox.html) | accessors: `data`, `flags`, `version` | ISO/IEC 14496-12:2026 §8.11.2 | read + write |  |
| `cprt` | Copyright Box | [`CopyrightBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.CopyrightBox.html) | accessors: `flags`, `is_null_terminated`, `language`, `notice`, `notice_str`, `version` | one bit then three 5-bit letters, §8.10.2.2 | read + write |  |
| `cstb` | cstb, the CorrectStartTimeBox (clause 5.3) | [`CorrectStartTimeBox`](https://docs.rs/isobmff/latest/isobmff/onvif_export/struct.CorrectStartTimeBox.html) | accessors: `entries` | ISO/IEC 14496-12:2026 (no clause cited) | read + write | typed from the specification only, no real file |
| `emeb` | emeb, the event message empty box | [`EventMessageEmptyBox`](https://docs.rs/isobmff/latest/isobmff/event_track/struct.EventMessageEmptyBox.html) | accessors: `trailing` | ISO/IEC 14496-12:2026 §12.3.3 | read + write | not in any MP4RA table |
| `emib` | emib, the event message instance box | [`EventMessageInstanceBox`](https://docs.rs/isobmff/latest/isobmff/event_track/struct.EventMessageInstanceBox.html) | accessors: `event_duration`, `flags`, `id`, `message_data`, `presentation_time_delta`, `reserved`, `scheme_id_uri`, `value`, `version` | ISO/IEC 14496-12:2026 §12.3.3 | read + write | not in any MP4RA table |
| `evti` | EventInformationBox | [`EventInformationBox`](https://docs.rs/isobmff/latest/isobmff/atsc_event/struct.EventInformationBox.html) | accessors: `duration`, `event_data`, `event_id`, `flags`, `presentation_time_delta`, `scheme_id_uri`, `timescale`, `value`, `version` | ISOBMFF NUL-terminated strings: A/337 does not restate their t (no clause cited) | read + write | typed from the specification only, no real file |
| `keyd` | Metadata Key Declaration Box | [`MetadataKeyDeclarationBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.MetadataKeyDeclarationBox.html) | accessors: `key_namespace`, `key_value`, `key_value_str` | ISO/IEC 14496-12:2026 §12.8.4.4 | read + write |  |
| `loca` | Metadata Locale Box | [`MetadataLocaleBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.MetadataLocaleBox.html) | accessors: `locale_str`, `locale_string` | ISO/IEC 14496-12:2026 §12.8.4.5 | read + write |  |
| `setu` | Metadata Setup Box | [`MetadataSetupBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.MetadataSetupBox.html) | accessors: `data` | ISO/IEC 14496-12:2026 §12.8.4.6 | read + write |  |
| `suep` | suep, the file-level SurveillanceExportBox (clause 5.2) | [`SurveillanceExportBox`](https://docs.rs/isobmff/latest/isobmff/onvif_export/struct.SurveillanceExportBox.html) | accessors: `entries`, `export_operator`, `export_unit_mac`, `export_unit_name`, `export_unit_time`, `export_unit_url`, `flags`, `version` | ISO/IEC 14496-12:2026 (no clause cited) | read + write | typed from the specification only, no real file |
| `uri` | URI Box | [`UriBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.UriBox.html) | accessors: `flags`, `uri`, `uri_str`, `version` | ISO/IEC 14496-12:2026 §12.3.3 | read + write |  |
| `uriI` | URI Initialization Box | [`UriInitBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.UriInitBox.html) | accessors: `data`, `flags`, `version` | ISO/IEC 14496-12:2026 §12.3.3 | read + write |  |
| `xml` | XML Box | [`XmlBox`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.XmlBox.html) | accessors: `flags`, `is_null_terminated`, `version`, `xml`, `xml_str` | ISO/IEC 14496-12:2026 §4.2.1 | read + write |  |
<!-- END GENERATED: mp4-boxes-metadata-tracks -->
