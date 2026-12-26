# Sample entries

[isobmff on docs.rs](https://docs.rs/isobmff) · [README](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md) · [Index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md) · [Movie, tracks and media information](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md) · [Sample tables and sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md) · [Movie fragments and event messages](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md) · [Protection and encryption](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md) · [Metadata and user data](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md) · [Metadata tracks and timed events](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md) · [Still images and items](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md) · [QuickTime](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md) · [Hint tracks, file delivery and streaming formats](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md) · [Other boxes](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md) · [Sample entries](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md) · [Codec configuration records and sample-entry children](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md) · [Sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md) · [Identifiers typed as enums](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md) · [What is held but not typed](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md)

The `stsd` entries: one per codec or timed-data format. Generated: see the [index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-sample-entries (tools/gen-mp4-boxes-doc.py) -->
190 sample entries.

| Code | Name | Rust type | Typed fields | Standard and clause | Read/write | Notes |
|---|---|---|---|---|---|---|
| `3glo` | A 3GPP metadata sample entry that adds no field to the SampleEntry … | [`ThreeGppSimpleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppSimpleEntry.html) | accessors: `children`, `codec_type`, `data_reference_index` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.12 | read + write |  |
| `3gor` | A 3GPP metadata sample entry that adds no field to the SampleEntry … | [`ThreeGppSimpleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppSimpleEntry.html) | accessors: `children`, `codec_type`, `data_reference_index` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.12 | read + write |  |
| `3gvo` | The CVO sample entry | [`CvoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.CvoSampleEntry.html) | accessors: `data_reference_index`, `granularity` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.11 | read + write |  |
| `a3d1` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `a3d2` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `a3d3` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `a3d4` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `ac-3` | AC-3 audio sample entry | [`Ac3SampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.Ac3SampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate` | §F.3 | read + write |  |
| `ac-4` | AC-4 audio sample entry | [`Ac4SampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.Ac4SampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate` | §E.4 | read + write |  |
| `agsm` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `alac` | An Apple Lossless sample entry | [`AlacSampleEntry`](https://docs.rs/isobmff/latest/isobmff/alac/struct.AlacSampleEntry.html) | accessors: `carriage`, `channelcount`, `children`, `compression_id_and_packet_size`, `config`, `data_reference_index`, `entry_version`, `quicktime`, `reserved`, `reserved_1`, `samplerate`, `samplesize`, `specific_box`, `trailing` | Apple Lossless §12.2.3 | read + write |  |
| `alaw` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `ap4h` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `ap4x` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `apch` | - | - | - | - | - | named in module `init_segment`, `quicktime`; no type of its own |
| `apcn` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `apco` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `apcs` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `aprh` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `aprn` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `av01` | AV1 sample entry | [`Av1SampleEntry`](https://docs.rs/isobmff/latest/isobmff/av1/struct.Av1SampleEntry.html) | `codec_type`, `visual`, `config` | <https://aomediacodec.github.io/av1-isobmff/>, §2.3 AV1CodecConfigurationBox | read + write |  |
| `av3a` | av3a, the AVS3 Audio Vivid sample entry (T/AI 109.7-2024 5.1.3.2) | [`Av3aSampleEntry`](https://docs.rs/isobmff/latest/isobmff/avs3_audio/struct.Av3aSampleEntry.html) | accessors: `channelcount`, `compression_id_and_packet_size`, `config_boxes`, `data_reference_index`, `entry_version`, `reserved`, `reserved_1`, `samplerate`, `samplesize`, `specific_box`, `trailing` | ISOBMFF — GY/T 420-2025 Annex A.4: the `dca (no clause cited) | read + write | typed from the specification only, no real file |
| `avc1` | H.264/AVC sample entry | [`AVCSampleEntry`](https://docs.rs/isobmff/latest/isobmff/sample_entries/struct.AVCSampleEntry.html) / [`QuickTimeVideoEntry`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.QuickTimeVideoEntry.html) | `codec_type`, `visual`, `config`, `extra_boxes`, `config_position` | ISO/IEC 14496-15:2017 §5.4.2.1 |  + write |  |
| `avc2` | The MPEG-4 extension descriptors box | [`Mpeg4ExtensionDescriptorsBox`](https://docs.rs/isobmff/latest/isobmff/mp4esds/struct.Mpeg4ExtensionDescriptorsBox.html) | accessors: `descriptors` | §5.4.2.1.3 | read + write |  |
| `avc3` | H.264/AVC sample entry | [`AVCSampleEntry`](https://docs.rs/isobmff/latest/isobmff/sample_entries/struct.AVCSampleEntry.html) | `codec_type`, `visual`, `config`, `extra_boxes`, `config_position` | ISO/IEC 14496-15:2017 §5.4.2.1 |  + write |  |
| `avc4` | The MPEG-4 extension descriptors box | [`Mpeg4ExtensionDescriptorsBox`](https://docs.rs/isobmff/latest/isobmff/mp4esds/struct.Mpeg4ExtensionDescriptorsBox.html) | accessors: `descriptors` | §5.4.2.1.3 | read + write |  |
| `avcp` | AVCParameterSampleEntry | [`AVCParameterSampleEntry`](https://docs.rs/isobmff/latest/isobmff/avc_parameter_set/struct.AVCParameterSampleEntry.html) | `entry` | ISO/IEC 14496-15:2017 §5.4.3.1 |  + write |  |
| `avs3` | An AVS2/AVS3 video sample entry | [`AvsVideoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/avs3/struct.AvsVideoSampleEntry.html) | `kind`, `visual`, `config`, `children` | ISOBMFF — GY/T 420-2025 Annex A.3.2 and A.3 (no clause cited) | read + write |  |
| `avst` | An AVS2/AVS3 video sample entry | [`AvsVideoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/avs3/struct.AvsVideoSampleEntry.html) | `kind`, `visual`, `config`, `children` | ISOBMFF — GY/T 420-2025 Annex A.3.2 and A.3 (no clause cited) | read + write | typed from the specification only, no real file |
| `c608` | QuickTime closed-caption sample entry | [`ClosedCaptionSampleEntry`](https://docs.rs/isobmff/latest/isobmff/subtitle_entries/struct.ClosedCaptionSampleEntry.html) | accessors: `codec_type`, `config_boxes`, `data_reference_index`, `reserved`, `trailing` | 6 reserved bytes + u16, ISO/IEC 14496-12:2026 §8.5.2 | read + write |  |
| `c708` | - | - | - | - | - | named in module `init_segment`, `subtitle_entries`; no type of its own |
| `camm` | The camm sample entry | [`CameraMotionMetadataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/camm/struct.CameraMotionMetadataSampleEntry.html) | accessors: `children`, `data_reference_index`, `reserved`, `trailing` | not cited | read + write |  |
| `civd` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `dav1` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `dims` | The DIMS sample entry | [`DimsSampleEntry`](https://docs.rs/isobmff/latest/isobmff/dims/struct.DimsSampleEntry.html) | accessors: `bit_rate`, `children`, `config`, `data_reference_index`, `reserved`, `scripts`, `trailing` | ISO file format — 3GPP TS 26.142 V19.0.0 §7.2.5 | read + write | not in any MP4RA table |
| `dtsc` | DTS audio sample entry | [`DtsSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.DtsSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate`, `quicktime` | §E.2 | read + write |  |
| `dtse` | DTS audio sample entry | [`DtsSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.DtsSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate`, `quicktime` | §E.2 | read + write |  |
| `dtsh` | DTS audio sample entry | [`DtsSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.DtsSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate`, `quicktime` | §E.2 | read + write |  |
| `dtsl` | DTS audio sample entry | [`DtsSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.DtsSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate`, `quicktime` | §E.2 | read + write |  |
| `dtsx` | One child of a dtsx/dtsy entry | [`DtsUhdChild`](https://docs.rs/isobmff/latest/isobmff/dts_uhd/enum.DtsUhdChild.html) | variants: `Specific`, `kept` | ISO/IEC 14496-12:2026 §12.2.3 | via parent |  |
| `dtsy` | One child of a dtsx/dtsy entry | [`DtsUhdChild`](https://docs.rs/isobmff/latest/isobmff/dts_uhd/enum.DtsUhdChild.html) | variants: `Specific`, `kept` | ISO/IEC 14496-12:2026 §12.2.3 | via parent |  |
| `dva1` | - | - | - | - | - | named in module `dovi`, `init_segment`; no type of its own |
| `dvav` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `dvh1` | - | - | - | - | - | named in module `dovi`, `init_segment`; no type of its own |
| `dvh5` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `dvh6` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `dvhe` | - | - | - | - | - | named in module `dovi`, `init_segment`; no type of its own |
| `dvhp` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `dvi` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `ec-3` | E-AC-3 audio sample entry | [`Ec3SampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.Ec3SampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate` | §F.5 | read + write |  |
| `enc3` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `enca` | - | - | - | - | - | named in module `cenc`, `init_segment`; no type of its own |
| `encf` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `encm` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `encp` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `encs` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `enct` | - | - | - | - | - | named in module `init_segment`, `meta_track`; no type of its own |
| `encu` | - | - | - | - | - | named in module `init_segment`, `subtitle_entries`; no type of its own |
| `encv` | - | - | - | - | - | named in module `cenc`, `init_segment`; no type of its own |
| `evc1` | - | - | - | - | - | named in module `init_segment`, `item`, `nalu_sample_entry`; no type of its own |
| `evm1` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `evs1` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `evs2` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `evte` | One child of an evte entry | [`EventTrackChild`](https://docs.rs/isobmff/latest/isobmff/event_track/enum.EventTrackChild.html) | variants: `SchemeList`, `kept` | ISO/IEC 14496-12:2026 §12.3.3 | via parent |  |
| `fdp` | The FD hint sample entry | [`FdHintSampleEntry`](https://docs.rs/isobmff/latest/isobmff/hint/struct.FdHintSampleEntry.html) | accessors: `children`, `data_reference_index`, `fec_overhead`, `format`, `highest_compatible_version`, `hint_track_version`, `partition_entry_id`, `timescale` | §9.2.3 | read + write |  |
| `FFV1` | One child of an FFV1 entry | [`Ffv1Child`](https://docs.rs/isobmff/latest/isobmff/ffv1/enum.Ffv1Child.html) | variants: `Config`, `kept` | ISO/IEC 14496-12:2026 §12.1.3 | via parent |  |
| `fl32` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `fl64` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `fLaC` | FLAC audio sample entry | [`FlacSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.FlacSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate` | QuickTime's `revision_level` + `vendor`, ISO/IEC (no clause cited) | read + write |  |
| `flic` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `fpcm` | One child of an ipcm/fpcm entry | [`PcmChild`](https://docs.rs/isobmff/latest/isobmff/pcm/enum.PcmChild.html) | variants: `Config`, `kept` | ISO/IEC 14496-12:2026 §12.2.3 | via parent |  |
| `g719` | - | - | - | - | - | named in module `g719`, `init_segment`; no type of its own; typed from the specification only, no real file |
| `gif` | - | - | - | - | - | named in module `init_segment`, `quicktime`; no type of its own |
| `h261` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `h263` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `hev1` | - | - | - | - | - | named in module `init_segment`, `sample_entries`; no type of its own |
| `hev2` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `hev3` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `hvc1` | - | - | - | - | - | named in module `init_segment`, `item`, `sample_entries`; no type of its own |
| `hvc2` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `hvc3` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `hvt1` | - | - | - | - | - | named in module `init_segment`, `item`, `nalu_sample_entry`; no type of its own |
| `hvt2` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `hvt3` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `iamf` | One child of an iamf entry | [`IamfChild`](https://docs.rs/isobmff/latest/isobmff/iamf/enum.IamfChild.html) | variants: `Config`, `kept` | ISO BMFF structure and is carried verbatim. The size is a LEB128 integer (no clause cited) | via parent |  |
| `icp3` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `icpa` | The incomplete audio sample entry | [`IncompleteAudioSampleEntry`](https://docs.rs/isobmff/latest/isobmff/transform/struct.IncompleteAudioSampleEntry.html) | accessors: `channelcount`, `children`, `complete_track_info` | ISO/IEC 14496-12:2026 §13.6.2 | read + write |  |
| `icph` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `icpm` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `icpp` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `icps` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `icpt` | - | - | - | - | - | named in module `init_segment`, `meta_track`; no type of its own |
| `icpv` | - | - | - | - | - | named in module `init_segment`, `transform`; no type of its own |
| `ima4` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `in24` | A QuickTime sound sample entry this crate has no ISO typed form for | [`SoundEntry`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.SoundEntry.html) | `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, accessors: `esds`, `sample_rate_hz`, `wave` | QuickTime sound sample descriptions, versions 0 §12.2.3 | read + write |  |
| `in32` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `ipcm` | One child of an ipcm/fpcm entry | [`PcmChild`](https://docs.rs/isobmff/latest/isobmff/pcm/enum.PcmChild.html) | variants: `Config`, `kept` | ISO/IEC 14496-12:2026 §12.2.3 | via parent |  |
| `ixse` | DVBTrackLevelIndexSampleEntry | [`DvbIndexSampleEntry`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.DvbIndexSampleEntry.html) | accessors: `data_reference_index`, `index_configuration`, `level`, `reserved`, `sample_number_offset` | ETSI TS 102 833 V1.2.1 (no clause cited) | read + write |  |
| `j2ki` | j2ki, the JPEG 2000 visual sample entry (7.3.1) | [`J2kSampleEntry`](https://docs.rs/isobmff/latest/isobmff/j2k/struct.J2kSampleEntry.html) | accessors: `children`, `header`, `prefix`, `visual` | ISOBMFF — Rec. ITU-T T.815 (no clause cited) | read + write |  |
| `jpeg` | - | - | - | - | - | named in module `init_segment`, `item`, `quicktime`; no type of its own |
| `lav3` | An AVS2/AVS3 video sample entry | [`AvsVideoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/avs3/struct.AvsVideoSampleEntry.html) | `kind`, `visual`, `config`, `children` | ISOBMFF — GY/T 420-2025 Annex A.3.2 and A.3 (no clause cited) | read + write | not in any MP4RA table |
| `lhe1` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `lht1` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `lhv1` | - | - | - | - | - | named in module `init_segment`, `item`, `nalu_sample_entry`; no type of its own |
| `lpcm` | A QuickTime sound sample entry this crate has no ISO typed form for | [`SoundEntry`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.SoundEntry.html) | `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, accessors: `esds`, `sample_rate_hz`, `wave` | QuickTime sound sample descriptions, versions 0 §12.2.3 | read + write |  |
| `m4ae` | An MPEG-4 audio sample entry | [`Mp4AudioEnhancementSampleEntry`](https://docs.rs/isobmff/latest/isobmff/mp4esds/struct.Mp4AudioEnhancementSampleEntry.html) | accessors: `channelcount`, `config_boxes`, `esds`, `samplerate` | ISO/IEC 14496-14:2020 §6.7, read from the published edition | read + write |  |
| `mebx` | Boxed Metadata Sample Entry | [`BoxedMetaDataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.BoxedMetaDataSampleEntry.html) | accessors: `data_reference_index`, `key_table`, `other_boxes` | ISO/IEC 14496-12:2026 §12.8.4.1 | read + write |  |
| `mett` | Text Metadata Sample Entry | [`TextMetaDataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.TextMetaDataSampleEntry.html) | accessors: `codec_type`, `content_encoding`, `data_reference_index`, `mime_format`, `other_boxes`, `text_config` | ISO/IEC 14496-12:2026 §12.3.3 | read + write |  |
| `metx` | XML Metadata Sample Entry | [`XmlMetaDataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.XmlMetaDataSampleEntry.html) | accessors: `content_encoding`, `data_reference_index`, `namespace`, `schema_location`, `trailing` | ISO/IEC 14496-12:2026 §12.3.3 | read + write |  |
| `mha1` | MPEG-H 3D Audio sample entry | [`MhaSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.MhaSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate`, `quicktime` | ISO/IEC 14496-12:2026 §20 | read + write |  |
| `mha2` | MPEG-H 3D Audio sample entry | [`MhaSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.MhaSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate`, `quicktime` | ISO/IEC 14496-12:2026 §20 | read + write |  |
| `mhm1` | MPEG-H 3D Audio sample entry | [`MhaSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.MhaSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate`, `quicktime` | ISO/IEC 14496-12:2026 §20 | read + write |  |
| `mhm2` | MPEG-H 3D Audio sample entry | [`MhaSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.MhaSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate`, `quicktime` | ISO/IEC 14496-12:2026 §20 | read + write |  |
| `mjpa` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `mjpb` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `mjpg` | The JPEG image sequence sample entry | [`MjpegSampleEntry`](https://docs.rs/isobmff/latest/isobmff/image_sequence/struct.MjpegSampleEntry.html) | accessors: `children`, `jpeg_configuration`, `visual` | ISO/IEC 23008-12:2025 H.3.3. A `Visual (no clause cited) | read + write |  |
| `mlix` | DVBTrackLevelIndexSampleEntry | [`DvbIndexSampleEntry`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.DvbIndexSampleEntry.html) | accessors: `data_reference_index`, `index_configuration`, `level`, `reserved`, `sample_number_offset` | ETSI TS 102 833 V1.2.1 (no clause cited) | read + write |  |
| `mlpa` | One child of an mlpa entry | [`MlpChild`](https://docs.rs/isobmff/latest/isobmff/truehd/enum.MlpChild.html) | variants: `Specific`, `kept` | not cited | via parent |  |
| `mp4a` | AAC audio sample entry | [`Mp4aSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.Mp4aSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate`, accessors: `esds`, `wave` | ISO/IEC 14496-12:2026 §12.2.3 | read + write |  |
| `mp4s` | The MPEG-4 generic sample entry | [`Mp4sSampleEntry`](https://docs.rs/isobmff/latest/isobmff/mp4esds/struct.Mp4sSampleEntry.html) | accessors: `children`, `data_reference_index`, `esds` | §5.6 | read + write |  |
| `mp4v` | MPEG visual sample entry | [`Mp4vSampleEntry`](https://docs.rs/isobmff/latest/isobmff/sample_entries/struct.Mp4vSampleEntry.html) | `visual`, `config_boxes` | ISO/IEC 14496-1 §7.2.6.6 |  + write |  |
| `mvc1` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvc2` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvc3` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvc4` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvd1` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvd2` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvd3` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvd4` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `NONE` | - | - | - | - | - | named in module `init_segment`; no type of its own; not in any MP4RA table |
| `Opus` | Opus audio sample entry | [`OpusSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.OpusSampleEntry.html) | `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `samplerate` | ISO/IEC 14496-12:2026 §4.3.2 | read + write |  |
| `pm2t` | An MPEG-2 TS hint sample entry | [`Mpeg2TsHintSampleEntry`](https://docs.rs/isobmff/latest/isobmff/hint/struct.Mpeg2TsHintSampleEntry.html) | accessors: `children`, `data_reference_index`, `format`, `highest_compatible_version`, `hint_track_version`, `initial_sample_time`, `pat`, `pmts`, `preceding_bytes_len`, `precomputed_only_flag`, `reserved_bits`, `trailing_bytes_len`, `ts_timing` | or §9.3.3, §9.3.5 | read + write |  |
| `png` | - | - | - | - | - | named in module `init_segment`, `quicktime`; no type of its own |
| `PNTG` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `prtp` | - | - | - | - | - | named in module `hint`, `init_segment`; no type of its own |
| `Qclp` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `QDM2` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `QDMC` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `raw` | - | - | - | - | - | named in module `init_segment`, `spherical`; no type of its own |
| `resa` | The restricted audio sample entry | [`RestrictedAudioSampleEntry`](https://docs.rs/isobmff/latest/isobmff/scheme/struct.RestrictedAudioSampleEntry.html) | accessors: `channelcount`, `children`, `restricted_scheme` | ISO/IEC 14496-12:2026 §13.5.2 | read + write |  |
| `resv` | The restricted video sample entry | [`RestrictedVideoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/scheme/struct.RestrictedVideoSampleEntry.html) | accessors: `children`, `restricted_scheme`, `visual` | ISO/IEC 14496-12:2026 §13.5.2 | read + write |  |
| `rgan` | The region-track sample entry | [`RegionSampleEntry`](https://docs.rs/isobmff/latest/isobmff/region/struct.RegionSampleEntry.html) | accessors: `config`, `data_reference_index`, `other_boxes`, `trailing` | ISO/IEC 14496-12:2026 §8.5.2.2 | read + write |  |
| `rle` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `rm2t` | An MPEG-2 TS hint sample entry | [`Mpeg2TsHintSampleEntry`](https://docs.rs/isobmff/latest/isobmff/hint/struct.Mpeg2TsHintSampleEntry.html) | accessors: `children`, `data_reference_index`, `format`, `highest_compatible_version`, `hint_track_version`, `initial_sample_time`, `pat`, `pmts`, `preceding_bytes_len`, `precomputed_only_flag`, `reserved_bits`, `trailing_bytes_len`, `ts_timing` | or §9.3.3, §9.3.5 | read + write |  |
| `rpza` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `rrtp` | - | - | - | - | - | named in module `hint`, `init_segment`; no type of its own |
| `rsrp` | ccid, the ReceivedCryptoContextIdBox (ISO/IEC 14496-12:2026 … | [`ReceivedCryptoContextIdBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.ReceivedCryptoContextIdBox.html) | accessors: `dest_ip`, `dest_port`, `ip_version` | ISO/IEC 14496-12:2026 §9.4.3.2.2 | read + write |  |
| `rtcp` | - | - | - | - | - | named in module `hint`, `init_segment`; no type of its own |
| `rtp` | The movie-level RTP hint information box | [`RtpHintInformation`](https://docs.rs/isobmff/latest/isobmff/hint/struct.RtpHintInformation.html) | accessors: `description_format`, `sdp_text` | §9.1.4.2 | read + write |  |
| `s263` | The H.263 video sample entry | [`H263SampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.H263SampleEntry.html) | accessors: `children`, `decoder_specific`, `visual` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.6 | read + write |  |
| `samr` | An AMR/AMR-WB/AMR-WB+/EVS audio sample entry | [`ThreeGppAudioEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppAudioEntry.html) | accessors: `amr`, `amrwb_plus`, `channelcount`, `codec_type`, `config_boxes`, `samplerate`, `samplesize` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.5 | read + write |  |
| `sawb` | An AMR/AMR-WB/AMR-WB+/EVS audio sample entry | [`ThreeGppAudioEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppAudioEntry.html) | accessors: `amr`, `amrwb_plus`, `channelcount`, `codec_type`, `config_boxes`, `samplerate`, `samplesize` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.5 | read + write |  |
| `sawp` | An AMR/AMR-WB/AMR-WB+/EVS audio sample entry | [`ThreeGppAudioEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppAudioEntry.html) | accessors: `amr`, `amrwb_plus`, `channelcount`, `codec_type`, `config_boxes`, `samplerate`, `samplesize` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.5 | read + write |  |
| `sbtt` | The text subtitle sample entry | [`TextSubtitleSampleEntry`](https://docs.rs/isobmff/latest/isobmff/subtitle_entries/struct.TextSubtitleSampleEntry.html) | accessors: `config_boxes`, `content_encoding`, `mime_format` | 6 reserved bytes + u16, ISO/IEC 14496-12:2026 §8.5.2 | read + write |  |
| `secb` | A 3GPP2 speech sample entry | [`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html) | accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing` | 3GPP2 C.S0050-B v1.0 §8.4.3 | read + write | not in any MP4RA table |
| `secw` | A 3GPP2 speech sample entry | [`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html) | accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing` | 3GPP2 C.S0050-B v1.0 §8.4.3 | read + write | not in any MP4RA table |
| `sevc` | A 3GPP2 speech sample entry | [`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html) | accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing` | 3GPP2 C.S0050-B v1.0 §8.4.3 | read + write |  |
| `sevs` | An AMR/AMR-WB/AMR-WB+/EVS audio sample entry | [`ThreeGppAudioEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppAudioEntry.html) | accessors: `amr`, `amrwb_plus`, `channelcount`, `codec_type`, `config_boxes`, `samplerate`, `samplesize` | 3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.5 | read + write |  |
| `sm2t` | An MPEG-2 TS hint sample entry | [`Mpeg2TsHintSampleEntry`](https://docs.rs/isobmff/latest/isobmff/hint/struct.Mpeg2TsHintSampleEntry.html) | accessors: `children`, `data_reference_index`, `format`, `highest_compatible_version`, `hint_track_version`, `initial_sample_time`, `pat`, `pmts`, `preceding_bytes_len`, `precomputed_only_flag`, `reserved_bits`, `trailing_bytes_len`, `ts_timing` | or §9.3.3, §9.3.5 | read + write |  |
| `sowt` | A QuickTime sound sample entry this crate has no ISO typed form for | [`SoundEntry`](https://docs.rs/isobmff/latest/isobmff/quicktime/struct.SoundEntry.html) | `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, accessors: `esds`, `sample_rate_hz`, `wave` | QuickTime sound sample descriptions, versions 0 §12.2.3 | read + write | not in any MP4RA table |
| `sqcp` | A 3GPP2 speech sample entry | [`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html) | accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing` | 3GPP2 C.S0050-B v1.0 §8.4.3 | read + write |  |
| `srtp` | - | - | - | - | - | named in module `hint`, `init_segment`; no type of its own |
| `ssmv` | A 3GPP2 speech sample entry | [`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html) | accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing` | 3GPP2 C.S0050-B v1.0 §8.4.3 | read + write |  |
| `stcp` | - | - | - | - | - | named in module `hint`, `init_segment`; no type of its own |
| `stpp` | XML subtitle sample entry | [`XmlSubtitleSampleEntry`](https://docs.rs/isobmff/latest/isobmff/subtitle_entries/struct.XmlSubtitleSampleEntry.html) | `data_reference_index`, `namespace`, `extra_boxes` | 6 reserved bytes + u16, ISO/IEC 14496-12:2026 §8.5.2 | read + write |  |
| `stxt` | Text Metadata Sample Entry | [`TextMetaDataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.TextMetaDataSampleEntry.html) | accessors: `codec_type`, `content_encoding`, `data_reference_index`, `mime_format`, `other_boxes`, `text_config` | ISO/IEC 14496-12:2026 §12.3.3 | read + write |  |
| `svc1` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `svc2` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `svcM` | - | - | - | - | - | named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `svmr` | A 3GPP2 speech sample entry | [`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html) | accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing` | 3GPP2 C.S0050-B v1.0 §8.4.3 | read + write | not in any MP4RA table |
| `SVQ1` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `SVQ3` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `tga` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `tiff` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `tmcd` | - | - | - | - | - | named in module `init_segment`, `quicktime`; no type of its own |
| `twos` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `tx3g` | The 3GPP text sample entry | [`TextSampleEntry`](https://docs.rs/isobmff/latest/isobmff/timed_text/struct.TextSampleEntry.html) | accessors: `background_color_rgba`, `children`, `continuous_karaoke`, `data_reference_index`, `default_disparity`, `default_style`, `default_text_box`, `display_flags`, `fill_text_region`, `font_table`, `horizontal_justification`, `scroll_direction`, `scroll_in`, `scroll_out`, `trailing`, `vertical_justification` | 3GPP TS 26.245 V19.0.0 §5.15 | read + write |  |
| `ulaw` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `uncv` | uncv, the uncompressed video sample entry (23001-17:2024 4.2; layout … | [`UncompressedVideoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/uncv/struct.UncompressedVideoSampleEntry.html) | accessors: `children`, `component_definition`, `frame_config`, `visual` | ISO/IEC 23001-17:2024 (no clause cited) | read + write |  |
| `urim` | URI Metadata Sample Entry | [`UriMetaDataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.UriMetaDataSampleEntry.html) | accessors: `data_reference_index`, `other_boxes`, `uri`, `uri_init` | ISO/IEC 14496-12:2026 §12.3.3 | read + write |  |
| `vc-1` | One child of a vc-1 entry | [`Vc1Child`](https://docs.rs/isobmff/latest/isobmff/vc1/enum.Vc1Child.html) | variants: `Specific`, `kept` | SMPTE RP 2025-2007: section 6 VC1Sampl §12.1.3 | via parent |  |
| `vdva` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `vp08` | vp08, the VP8 sample entry | [`Vp8SampleEntry`](https://docs.rs/isobmff/latest/isobmff/vp_codec/struct.Vp8SampleEntry.html) | accessors: `children`, `config`, `content_light_level`, `mastering_display`, `rfc6381`, `visual` | SMPTE-2086 Mastering Display Metada (no clause cited) | read + write |  |
| `vp09` | VP9 sample entry | [`Vp9SampleEntry`](https://docs.rs/isobmff/latest/isobmff/vp9/struct.Vp9SampleEntry.html) | `visual`, `config`, accessors: `content_light_level`, `mastering_display` | ISOBMFF — the `vpcC` record and the `vp09` entry. WebM Project "VP (no clause cited) | read + write |  |
| `vvc1` | H.266/VVC sample entry | [`VVCSampleEntry`](https://docs.rs/isobmff/latest/isobmff/sample_entries/struct.VVCSampleEntry.html) | `codec_type`, `visual`, `config`, `extra_boxes`, `config_position` | ISO/IEC 14496-15:2017 §5.4.2.1 |  + write |  |
| `vvcN` | vvnC | [`VvcNaluConfigBox`](https://docs.rs/isobmff/latest/isobmff/nalu_config_ext/struct.VvcNaluConfigBox.html) | accessors: `flags`, `length_size_minus_one`, `reserved`, `trailing`, `version` | ISO/IEC 14496-15:2010 (no clause cited) | via parent |  |
| `vvi1` | H.266/VVC sample entry | [`VVCSampleEntry`](https://docs.rs/isobmff/latest/isobmff/sample_entries/struct.VVCSampleEntry.html) | `codec_type`, `visual`, `config`, `extra_boxes`, `config_position` | ISO/IEC 14496-15:2017 §5.4.2.1 |  + write |  |
| `vvs1` | vvnC | [`VvcNaluConfigBox`](https://docs.rs/isobmff/latest/isobmff/nalu_config_ext/struct.VvcNaluConfigBox.html) | accessors: `flags`, `length_size_minus_one`, `reserved`, `trailing`, `version` | ISO/IEC 14496-15:2010 (no clause cited) | via parent |  |
| `WRLE` | - | - | - | - | - | named in module `init_segment`; no type of its own |
| `wvtt` | WebVTT sample entry | [`WvttSampleEntry`](https://docs.rs/isobmff/latest/isobmff/subtitle_entries/struct.WvttSampleEntry.html) | `data_reference_index` | 6 reserved bytes + u16, ISO/IEC 14496-12:2026 §8.5.2 | read + write |  |
<!-- END GENERATED: mp4-boxes-sample-entries -->
