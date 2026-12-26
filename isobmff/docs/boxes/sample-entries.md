# Sample entries

[isobmff on docs.rs](https://docs.rs/isobmff) · [README](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md) · [Index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md) · [Movie, tracks and media information](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md) · [Sample tables and sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md) · [Movie fragments and event messages](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md) · [Protection and encryption](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md) · [Metadata and user data](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md) · [Metadata tracks and timed events](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md) · [Still images and items](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md) · [QuickTime](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md) · [Hint tracks, file delivery and streaming formats](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md) · [Other boxes](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md) · [Sample entries](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md) · [Codec configuration records and sample-entry children](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md) · [Sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md) · [Identifiers typed as enums](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md) · [What is held but not typed](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md)

The `stsd` entries: one per codec or timed-data format. Generated: see the [index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md).
<!-- BEGIN GENERATED: mp4-boxes-sample-entries (tools/gen-mp4-boxes-doc.py) -->
190 sample entries.

| Code | Name, Rust type, typed fields, standard and clause, read/write |
|---|---|
| `3glo` | **A 3GPP metadata sample entry that adds no field to the SampleEntry …**<br>[`ThreeGppSimpleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppSimpleEntry.html)<br>Fields: accessors: `children`, `codec_type`, `data_reference_index`<br>3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.12<br>read + write |
| `3gor` | **A 3GPP metadata sample entry that adds no field to the SampleEntry …**<br>[`ThreeGppSimpleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppSimpleEntry.html)<br>Fields: accessors: `children`, `codec_type`, `data_reference_index`<br>3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.12<br>read + write |
| `3gvo` | **The CVO sample entry**<br>[`CvoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.CvoSampleEntry.html)<br>Fields: accessors: `data_reference_index`, `granularity`<br>3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.11<br>read + write |
| `a3d1` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `a3d2` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `a3d3` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `a3d4` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `ac-3` | **AC-3 audio sample entry**<br>[`Ac3SampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.Ac3SampleEntry.html)<br>Fields: `reserved`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `ac-4` | **AC-4 audio sample entry**<br>[`Ac4SampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.Ac4SampleEntry.html)<br>Fields: `reserved`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `agsm` | -<br>named in module `init_segment`; no type of its own |
| `alac` | **An Apple Lossless sample entry**<br>[`AlacSampleEntry`](https://docs.rs/isobmff/latest/isobmff/alac/struct.AlacSampleEntry.html)<br>Fields: accessors: `carriage`, `channelcount`, `children`, `compression_id_and_packet_size`, `config`, `data_reference_index`, `entry_version`, `quicktime`, `reserved`, `reserved_1`, `samplerate`, `samplesize`, `specific_box`, `trailing`<br>Apple Lossless §12.2.3<br>read + write |
| `alaw` | -<br>named in module `init_segment`; no type of its own |
| `ap4h` | -<br>named in module `init_segment`; no type of its own |
| `ap4x` | -<br>named in module `init_segment`; no type of its own |
| `apch` | -<br>named in module `init_segment`, `quicktime`; no type of its own |
| `apcn` | -<br>named in module `init_segment`; no type of its own |
| `apco` | -<br>named in module `init_segment`; no type of its own |
| `apcs` | -<br>named in module `init_segment`; no type of its own |
| `aprh` | -<br>named in module `init_segment`; no type of its own |
| `aprn` | -<br>named in module `init_segment`; no type of its own |
| `av01` | **AV1 sample entry**<br>[`Av1SampleEntry`](https://docs.rs/isobmff/latest/isobmff/av1/struct.Av1SampleEntry.html)<br>Fields: `codec_type`, `visual`, `config`, `children`<br><https://aomediacodec.github.io/av1-isobmff/>, §2.3 AV1CodecConfigurationBox<br>read + write |
| `av3a` | **av3a, the AVS3 Audio Vivid sample entry (T/AI 109.7-2024 5.1.3.2)**<br>[`Av3aSampleEntry`](https://docs.rs/isobmff/latest/isobmff/avs3_audio/struct.Av3aSampleEntry.html)<br>Fields: accessors: `channelcount`, `compression_id_and_packet_size`, `config_boxes`, `data_reference_index`, `entry_version`, `reserved`, `reserved_1`, `samplerate`, `samplesize`, `specific_box`, `trailing`<br>ISOBMFF — GY/T 420-2025 Annex A.4: the `dca (no clause cited)<br>read + write; typed from the specification only, no real file |
| `avc1` | **H.264/AVC sample entry**<br>[`AVCSampleEntry`](https://docs.rs/isobmff/latest/isobmff/sample_entries/struct.AVCSampleEntry.html) / [`QuickTimeVideoEntry`](https://docs.rs/isobmff/latest/isobmff/quicktime/video/struct.QuickTimeVideoEntry.html)<br>Fields: `codec_type`, `visual`, `config`, `extra_boxes`, `config_position`<br>ISO/IEC 14496-15:2017 §5.4.2.1<br> + write |
| `avc2` | **The MPEG-4 extension descriptors box**<br>[`Mpeg4ExtensionDescriptorsBox`](https://docs.rs/isobmff/latest/isobmff/mp4esds/struct.Mpeg4ExtensionDescriptorsBox.html)<br>Fields: accessors: `descriptors`<br>§5.4.2.1.3<br>read + write |
| `avc3` | **H.264/AVC sample entry**<br>[`AVCSampleEntry`](https://docs.rs/isobmff/latest/isobmff/sample_entries/struct.AVCSampleEntry.html)<br>Fields: `codec_type`, `visual`, `config`, `extra_boxes`, `config_position`<br>ISO/IEC 14496-15:2017 §5.4.2.1<br> + write |
| `avc4` | **The MPEG-4 extension descriptors box**<br>[`Mpeg4ExtensionDescriptorsBox`](https://docs.rs/isobmff/latest/isobmff/mp4esds/struct.Mpeg4ExtensionDescriptorsBox.html)<br>Fields: accessors: `descriptors`<br>§5.4.2.1.3<br>read + write |
| `avcp` | **AVCParameterSampleEntry**<br>[`AVCParameterSampleEntry`](https://docs.rs/isobmff/latest/isobmff/avc_parameter_set/struct.AVCParameterSampleEntry.html)<br>Fields: `entry`<br>ISO/IEC 14496-15:2017 §5.4.3.1<br> + write |
| `avs3` | **An AVS2/AVS3 video sample entry**<br>[`AvsVideoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/avs3/struct.AvsVideoSampleEntry.html)<br>Fields: `kind`, `visual`, `config`, `children`<br>ISOBMFF — GY/T 420-2025 Annex A.3.2 and A.3 (no clause cited)<br>read + write |
| `avst` | **An AVS2/AVS3 video sample entry**<br>[`AvsVideoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/avs3/struct.AvsVideoSampleEntry.html)<br>Fields: `kind`, `visual`, `config`, `children`<br>ISOBMFF — GY/T 420-2025 Annex A.3.2 and A.3 (no clause cited)<br>read + write; typed from the specification only, no real file |
| `c608` | **QuickTime closed-caption sample entry**<br>[`ClosedCaptionSampleEntry`](https://docs.rs/isobmff/latest/isobmff/subtitle_entries/struct.ClosedCaptionSampleEntry.html)<br>Fields: accessors: `codec_type`, `config_boxes`, `data_reference_index`, `reserved`, `trailing`<br>6 reserved bytes + u16, ISO/IEC 14496-12:2026 §8.5.2<br>read + write |
| `c708` | -<br>named in module `init_segment`, `subtitle_entries`; no type of its own |
| `camm` | **The camm sample entry**<br>[`CameraMotionMetadataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/camm/struct.CameraMotionMetadataSampleEntry.html)<br>Fields: accessors: `children`, `data_reference_index`, `reserved`, `trailing`<br>not cited<br>read + write |
| `civd` | -<br>named in module `init_segment`; no type of its own |
| `dav1` | -<br>named in module `init_segment`; no type of its own |
| `dims` | **The DIMS sample entry**<br>[`DimsSampleEntry`](https://docs.rs/isobmff/latest/isobmff/dims/struct.DimsSampleEntry.html)<br>Fields: accessors: `bit_rate`, `children`, `config`, `data_reference_index`, `reserved`, `scripts`, `trailing`<br>ISO file format — 3GPP TS 26.142 V19.0.0 §7.2.5<br>read + write; not in any MP4RA table |
| `dtsc` | **DTS audio sample entry**<br>[`DtsSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.DtsSampleEntry.html)<br>Fields: `reserved`, `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `dtse` | **DTS audio sample entry**<br>[`DtsSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.DtsSampleEntry.html)<br>Fields: `reserved`, `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `dtsh` | **DTS audio sample entry**<br>[`DtsSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.DtsSampleEntry.html)<br>Fields: `reserved`, `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `dtsl` | **DTS audio sample entry**<br>[`DtsSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.DtsSampleEntry.html)<br>Fields: `reserved`, `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `dtsx` | **One child of a dtsx/dtsy entry**<br>[`DtsUhdChild`](https://docs.rs/isobmff/latest/isobmff/dts_uhd/enum.DtsUhdChild.html)<br>Fields: variants: `Specific`, `Other`<br>ISO/IEC 14496-12:2026 §12.2.3<br>via parent |
| `dtsy` | **One child of a dtsx/dtsy entry**<br>[`DtsUhdChild`](https://docs.rs/isobmff/latest/isobmff/dts_uhd/enum.DtsUhdChild.html)<br>Fields: variants: `Specific`, `Other`<br>ISO/IEC 14496-12:2026 §12.2.3<br>via parent |
| `dva1` | -<br>named in module `dovi`, `init_segment`; no type of its own |
| `dvav` | -<br>named in module `init_segment`; no type of its own |
| `dvh1` | -<br>named in module `dovi`, `init_segment`; no type of its own |
| `dvh5` | -<br>named in module `init_segment`; no type of its own |
| `dvh6` | -<br>named in module `init_segment`; no type of its own |
| `dvhe` | -<br>named in module `dovi`, `init_segment`; no type of its own |
| `dvhp` | -<br>named in module `init_segment`; no type of its own |
| `dvi` | -<br>named in module `init_segment`; no type of its own |
| `ec-3` | **E-AC-3 audio sample entry**<br>[`Ec3SampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.Ec3SampleEntry.html)<br>Fields: `reserved`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `enc3` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `enca` | -<br>named in module `cenc`, `init_segment`; no type of its own |
| `encf` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `encm` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `encp` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `encs` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `enct` | -<br>named in module `init_segment`, `meta_track`; no type of its own |
| `encu` | -<br>named in module `init_segment`, `subtitle_entries`; no type of its own |
| `encv` | -<br>named in module `cenc`, `init_segment`; no type of its own |
| `evc1` | -<br>named in module `init_segment`, `item`, `nalu_sample_entry`; no type of its own |
| `evm1` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `evs1` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `evs2` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `evte` | **One child of an evte entry**<br>[`EventTrackChild`](https://docs.rs/isobmff/latest/isobmff/event_track/enum.EventTrackChild.html)<br>Fields: variants: `SchemeList`, `Other`<br>ISO/IEC 14496-12:2026 §12.3.3<br>via parent |
| `fdp` | **The FD hint sample entry**<br>[`FdHintSampleEntry`](https://docs.rs/isobmff/latest/isobmff/hint/struct.FdHintSampleEntry.html)<br>Fields: accessors: `children`, `data_reference_index`, `fec_overhead`, `format`, `highest_compatible_version`, `hint_track_version`, `partition_entry_id`, `timescale`<br>§9.2.3<br>read + write |
| `FFV1` | **One child of an FFV1 entry**<br>[`Ffv1Child`](https://docs.rs/isobmff/latest/isobmff/ffv1/enum.Ffv1Child.html)<br>Fields: variants: `Config`, `Other`<br>ISO/IEC 14496-12:2026 §12.1.3<br>via parent |
| `fl32` | -<br>named in module `init_segment`; no type of its own |
| `fl64` | -<br>named in module `init_segment`; no type of its own |
| `fLaC` | **FLAC audio sample entry**<br>[`FlacSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.FlacSampleEntry.html)<br>Fields: `reserved`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `flic` | -<br>named in module `init_segment`; no type of its own |
| `fpcm` | **One child of an ipcm/fpcm entry**<br>[`PcmChild`](https://docs.rs/isobmff/latest/isobmff/pcm/enum.PcmChild.html)<br>Fields: variants: `Config`, `Other`<br>ISO/IEC 14496-12:2026 §12.2.3<br>via parent |
| `g719` | -<br>named in module `g719`, `init_segment`; no type of its own; typed from the specification only, no real file |
| `gif` | -<br>named in module `init_segment`, `quicktime`; no type of its own |
| `h261` | -<br>named in module `init_segment`; no type of its own |
| `h263` | -<br>named in module `init_segment`; no type of its own |
| `hev1` | -<br>named in module `init_segment`, `sample_entries`; no type of its own |
| `hev2` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `hev3` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `hvc1` | -<br>named in module `init_segment`, `item`, `sample_entries`; no type of its own |
| `hvc2` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `hvc3` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `hvt1` | -<br>named in module `init_segment`, `item`, `nalu_sample_entry`; no type of its own |
| `hvt2` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `hvt3` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `iamf` | **One child of an iamf entry**<br>[`IamfChild`](https://docs.rs/isobmff/latest/isobmff/iamf/enum.IamfChild.html)<br>Fields: variants: `Config`, `Other`<br>ISO BMFF structure and is carried verbatim. The size is a LEB128 integer (no clause cited)<br>via parent |
| `icp3` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `icpa` | **The incomplete audio sample entry**<br>[`IncompleteAudioSampleEntry`](https://docs.rs/isobmff/latest/isobmff/transform/struct.IncompleteAudioSampleEntry.html)<br>Fields: accessors: `channelcount`, `children`, `complete_track_info`<br>ISO/IEC 14496-12:2026 §13.6.2<br>read + write |
| `icph` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `icpm` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `icpp` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `icps` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `icpt` | -<br>named in module `init_segment`, `meta_track`; no type of its own |
| `icpv` | -<br>named in module `init_segment`, `transform`; no type of its own |
| `ima4` | -<br>named in module `init_segment`; no type of its own |
| `in24` | **A QuickTime sound sample entry this crate has no ISO typed form for**<br>[`SoundEntry`](https://docs.rs/isobmff/latest/isobmff/quicktime/sound/struct.SoundEntry.html)<br>Fields: `codec_type`, `reserved`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>QuickTime sound sample descriptions, versions 0 §12.2.3<br>read + write; bytes kept: `trailing` |
| `in32` | -<br>named in module `init_segment`; no type of its own |
| `ipcm` | **One child of an ipcm/fpcm entry**<br>[`PcmChild`](https://docs.rs/isobmff/latest/isobmff/pcm/enum.PcmChild.html)<br>Fields: variants: `Config`, `Other`<br>ISO/IEC 14496-12:2026 §12.2.3<br>via parent |
| `ixse` | **DVBTrackLevelIndexSampleEntry**<br>[`DvbIndexSampleEntry`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.DvbIndexSampleEntry.html)<br>Fields: accessors: `data_reference_index`, `index_configuration`, `level`, `reserved`, `sample_number_offset`<br>ETSI TS 102 833 V1.2.1 (no clause cited)<br>read + write |
| `j2ki` | **j2ki, the JPEG 2000 visual sample entry (7.3.1)**<br>[`J2kSampleEntry`](https://docs.rs/isobmff/latest/isobmff/j2k/struct.J2kSampleEntry.html)<br>Fields: accessors: `children`, `header`, `prefix`, `visual`<br>ISOBMFF — Rec. ITU-T T.815 (no clause cited)<br>read + write |
| `jpeg` | -<br>named in module `init_segment`, `item`, `quicktime`; no type of its own |
| `lav3` | **An AVS2/AVS3 video sample entry**<br>[`AvsVideoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/avs3/struct.AvsVideoSampleEntry.html)<br>Fields: `kind`, `visual`, `config`, `children`<br>ISOBMFF — GY/T 420-2025 Annex A.3.2 and A.3 (no clause cited)<br>read + write; not in any MP4RA table |
| `lhe1` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `lht1` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `lhv1` | -<br>named in module `init_segment`, `item`, `nalu_sample_entry`; no type of its own |
| `lpcm` | **A QuickTime sound sample entry this crate has no ISO typed form for**<br>[`SoundEntry`](https://docs.rs/isobmff/latest/isobmff/quicktime/sound/struct.SoundEntry.html)<br>Fields: `codec_type`, `reserved`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>QuickTime sound sample descriptions, versions 0 §12.2.3<br>read + write; bytes kept: `trailing` |
| `m4ae` | **An MPEG-4 audio sample entry**<br>[`Mp4AudioEnhancementSampleEntry`](https://docs.rs/isobmff/latest/isobmff/mp4esds/struct.Mp4AudioEnhancementSampleEntry.html)<br>Fields: accessors: `channelcount`, `config_boxes`, `esds`, `samplerate`<br>ISO/IEC 14496-14:2020 §6.7, read from the published edition<br>read + write |
| `mebx` | **Boxed Metadata Sample Entry**<br>[`BoxedMetaDataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.BoxedMetaDataSampleEntry.html)<br>Fields: accessors: `data_reference_index`, `key_table`, `other_boxes`<br>ISO/IEC 14496-12:2026 §12.8.4.1<br>read + write |
| `mett` | **Text Metadata Sample Entry**<br>[`TextMetaDataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.TextMetaDataSampleEntry.html)<br>Fields: accessors: `codec_type`, `content_encoding`, `data_reference_index`, `mime_format`, `other_boxes`, `text_config`<br>ISO/IEC 14496-12:2026 §12.3.3<br>read + write |
| `metx` | **XML Metadata Sample Entry**<br>[`XmlMetaDataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.XmlMetaDataSampleEntry.html)<br>Fields: accessors: `content_encoding`, `data_reference_index`, `namespace`, `schema_location`, `trailing`<br>ISO/IEC 14496-12:2026 §12.3.3<br>read + write |
| `mha1` | **MPEG-H 3D Audio sample entry**<br>[`MhaSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.MhaSampleEntry.html)<br>Fields: `reserved`, `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `mha2` | **MPEG-H 3D Audio sample entry**<br>[`MhaSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.MhaSampleEntry.html)<br>Fields: `reserved`, `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `mhm1` | **MPEG-H 3D Audio sample entry**<br>[`MhaSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.MhaSampleEntry.html)<br>Fields: `reserved`, `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `mhm2` | **MPEG-H 3D Audio sample entry**<br>[`MhaSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.MhaSampleEntry.html)<br>Fields: `reserved`, `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `mjpa` | -<br>named in module `init_segment`; no type of its own |
| `mjpb` | -<br>named in module `init_segment`; no type of its own |
| `mjpg` | **The JPEG image sequence sample entry**<br>[`MjpegSampleEntry`](https://docs.rs/isobmff/latest/isobmff/image_sequence/struct.MjpegSampleEntry.html)<br>Fields: accessors: `children`, `jpeg_configuration`, `visual`<br>ISO/IEC 23008-12:2025 H.3.3. A `Visual (no clause cited)<br>read + write |
| `mlix` | **DVBTrackLevelIndexSampleEntry**<br>[`DvbIndexSampleEntry`](https://docs.rs/isobmff/latest/isobmff/dvb_file/struct.DvbIndexSampleEntry.html)<br>Fields: accessors: `data_reference_index`, `index_configuration`, `level`, `reserved`, `sample_number_offset`<br>ETSI TS 102 833 V1.2.1 (no clause cited)<br>read + write |
| `mlpa` | **One child of an mlpa entry**<br>[`MlpChild`](https://docs.rs/isobmff/latest/isobmff/truehd/enum.MlpChild.html)<br>Fields: variants: `Specific`, `Other`<br>not cited<br>via parent |
| `mp4a` | **AAC audio sample entry**<br>[`Mp4aSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.Mp4aSampleEntry.html)<br>Fields: `reserved`, `codec_type`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `mp4s` | **The MPEG-4 generic sample entry**<br>[`Mp4sSampleEntry`](https://docs.rs/isobmff/latest/isobmff/mp4esds/struct.Mp4sSampleEntry.html)<br>Fields: accessors: `children`, `data_reference_index`, `esds`<br>§5.6<br>read + write |
| `mp4v` | **MPEG visual sample entry**<br>[`Mp4vSampleEntry`](https://docs.rs/isobmff/latest/isobmff/sample_entries/struct.Mp4vSampleEntry.html)<br>Fields: `visual`, `config_boxes`<br>ISO/IEC 14496-1 §7.2.6.6<br> + write |
| `mvc1` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvc2` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvc3` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvc4` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvd1` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvd2` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvd3` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `mvd4` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `NONE` | -<br>named in module `init_segment`; no type of its own; not in any MP4RA table |
| `Opus` | **Opus audio sample entry**<br>[`OpusSampleEntry`](https://docs.rs/isobmff/latest/isobmff/init_segment/struct.OpusSampleEntry.html)<br>Fields: `reserved`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>§8.5.2.2<br>read + write; bytes kept: `trailing` |
| `pm2t` | **An MPEG-2 TS hint sample entry**<br>[`Mpeg2TsHintSampleEntry`](https://docs.rs/isobmff/latest/isobmff/hint/struct.Mpeg2TsHintSampleEntry.html)<br>Fields: accessors: `children`, `data_reference_index`, `format`, `highest_compatible_version`, `hint_track_version`, `initial_sample_time`, `pat`, `pmts`, `preceding_bytes_len`, `precomputed_only_flag`, `reserved_bits`, `trailing_bytes_len`, `ts_timing`<br>or §9.3.3, §9.3.5<br>read + write |
| `png` | -<br>named in module `init_segment`, `quicktime`; no type of its own |
| `PNTG` | -<br>named in module `init_segment`; no type of its own |
| `prtp` | -<br>named in module `hint`, `init_segment`; no type of its own |
| `Qclp` | -<br>named in module `init_segment`; no type of its own |
| `QDM2` | -<br>named in module `init_segment`; no type of its own |
| `QDMC` | -<br>named in module `init_segment`; no type of its own |
| `raw` | -<br>named in module `init_segment`, `spherical`; no type of its own |
| `resa` | **The restricted audio sample entry**<br>[`RestrictedAudioSampleEntry`](https://docs.rs/isobmff/latest/isobmff/scheme/struct.RestrictedAudioSampleEntry.html)<br>Fields: accessors: `channelcount`, `children`, `restricted_scheme`<br>ISO/IEC 14496-12:2026 §13.5.2<br>read + write |
| `resv` | **The restricted video sample entry**<br>[`RestrictedVideoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/scheme/struct.RestrictedVideoSampleEntry.html)<br>Fields: accessors: `children`, `restricted_scheme`, `visual`<br>ISO/IEC 14496-12:2026 §13.5.2<br>read + write |
| `rgan` | **The region-track sample entry**<br>[`RegionSampleEntry`](https://docs.rs/isobmff/latest/isobmff/region/struct.RegionSampleEntry.html)<br>Fields: accessors: `config`, `data_reference_index`, `other_boxes`, `trailing`<br>ISO/IEC 14496-12:2026 §8.5.2.2<br>read + write |
| `rle` | -<br>named in module `init_segment`; no type of its own |
| `rm2t` | **An MPEG-2 TS hint sample entry**<br>[`Mpeg2TsHintSampleEntry`](https://docs.rs/isobmff/latest/isobmff/hint/struct.Mpeg2TsHintSampleEntry.html)<br>Fields: accessors: `children`, `data_reference_index`, `format`, `highest_compatible_version`, `hint_track_version`, `initial_sample_time`, `pat`, `pmts`, `preceding_bytes_len`, `precomputed_only_flag`, `reserved_bits`, `trailing_bytes_len`, `ts_timing`<br>or §9.3.3, §9.3.5<br>read + write |
| `rpza` | -<br>named in module `init_segment`; no type of its own |
| `rrtp` | -<br>named in module `hint`, `init_segment`; no type of its own |
| `rsrp` | **ccid, the ReceivedCryptoContextIdBox (ISO/IEC 14496-12:2026 …**<br>[`ReceivedCryptoContextIdBox`](https://docs.rs/isobmff/latest/isobmff/hint/struct.ReceivedCryptoContextIdBox.html)<br>Fields: accessors: `dest_ip`, `dest_port`, `ip_version`<br>ISO/IEC 14496-12:2026 §9.4.3.2.2<br>read + write |
| `rtcp` | -<br>named in module `hint`, `init_segment`; no type of its own |
| `rtp` | **The movie-level RTP hint information box**<br>[`RtpHintInformation`](https://docs.rs/isobmff/latest/isobmff/hint/struct.RtpHintInformation.html)<br>Fields: accessors: `description_format`, `sdp_text`<br>§9.1.4.2<br>read + write |
| `s263` | **The H.263 video sample entry**<br>[`H263SampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.H263SampleEntry.html)<br>Fields: accessors: `children`, `decoder_specific`, `visual`<br>3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.6<br>read + write |
| `samr` | **An AMR/AMR-WB/AMR-WB+/EVS audio sample entry**<br>[`ThreeGppAudioEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppAudioEntry.html)<br>Fields: accessors: `amr`, `amrwb_plus`, `channelcount`, `codec_type`, `config_boxes`, `samplerate`, `samplesize`<br>3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.5<br>read + write |
| `sawb` | **An AMR/AMR-WB/AMR-WB+/EVS audio sample entry**<br>[`ThreeGppAudioEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppAudioEntry.html)<br>Fields: accessors: `amr`, `amrwb_plus`, `channelcount`, `codec_type`, `config_boxes`, `samplerate`, `samplesize`<br>3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.5<br>read + write |
| `sawp` | **An AMR/AMR-WB/AMR-WB+/EVS audio sample entry**<br>[`ThreeGppAudioEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppAudioEntry.html)<br>Fields: accessors: `amr`, `amrwb_plus`, `channelcount`, `codec_type`, `config_boxes`, `samplerate`, `samplesize`<br>3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.5<br>read + write |
| `sbtt` | **The text subtitle sample entry**<br>[`TextSubtitleSampleEntry`](https://docs.rs/isobmff/latest/isobmff/subtitle_entries/struct.TextSubtitleSampleEntry.html)<br>Fields: accessors: `config_boxes`, `content_encoding`, `mime_format`<br>6 reserved bytes + u16, ISO/IEC 14496-12:2026 §8.5.2<br>read + write |
| `secb` | **A 3GPP2 speech sample entry**<br>[`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html)<br>Fields: accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing`<br>3GPP2 C.S0050-B v1.0 §8.4.3<br>read + write; not in any MP4RA table |
| `secw` | **A 3GPP2 speech sample entry**<br>[`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html)<br>Fields: accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing`<br>3GPP2 C.S0050-B v1.0 §8.4.3<br>read + write; not in any MP4RA table |
| `sevc` | **A 3GPP2 speech sample entry**<br>[`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html)<br>Fields: accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing`<br>3GPP2 C.S0050-B v1.0 §8.4.3<br>read + write |
| `sevs` | **An AMR/AMR-WB/AMR-WB+/EVS audio sample entry**<br>[`ThreeGppAudioEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp/struct.ThreeGppAudioEntry.html)<br>Fields: accessors: `amr`, `amrwb_plus`, `channelcount`, `codec_type`, `config_boxes`, `samplerate`, `samplesize`<br>3GPP file-format code points — 3GPP TS 26.244 V19.01.00 §6.5<br>read + write |
| `sm2t` | **An MPEG-2 TS hint sample entry**<br>[`Mpeg2TsHintSampleEntry`](https://docs.rs/isobmff/latest/isobmff/hint/struct.Mpeg2TsHintSampleEntry.html)<br>Fields: accessors: `children`, `data_reference_index`, `format`, `highest_compatible_version`, `hint_track_version`, `initial_sample_time`, `pat`, `pmts`, `preceding_bytes_len`, `precomputed_only_flag`, `reserved_bits`, `trailing_bytes_len`, `ts_timing`<br>or §9.3.3, §9.3.5<br>read + write |
| `sowt` | **A QuickTime sound sample entry this crate has no ISO typed form for**<br>[`SoundEntry`](https://docs.rs/isobmff/latest/isobmff/quicktime/sound/struct.SoundEntry.html)<br>Fields: `codec_type`, `reserved`, `entry_version`, `reserved_1`, `data_reference_index`, `channelcount`, `samplesize`, `compression_id_and_packet_size`, `samplerate`, `quicktime`, `config_boxes`, `trailing` (bytes)<br>QuickTime sound sample descriptions, versions 0 §12.2.3<br>read + write; not in any MP4RA table; bytes kept: `trailing` |
| `sqcp` | **A 3GPP2 speech sample entry**<br>[`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html)<br>Fields: accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing`<br>3GPP2 C.S0050-B v1.0 §8.4.3<br>read + write |
| `srtp` | -<br>named in module `hint`, `init_segment`; no type of its own |
| `ssmv` | **A 3GPP2 speech sample entry**<br>[`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html)<br>Fields: accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing`<br>3GPP2 C.S0050-B v1.0 §8.4.3<br>read + write |
| `stcp` | -<br>named in module `hint`, `init_segment`; no type of its own |
| `stpp` | **XML subtitle sample entry**<br>[`XmlSubtitleSampleEntry`](https://docs.rs/isobmff/latest/isobmff/subtitle_entries/struct.XmlSubtitleSampleEntry.html)<br>Fields: `reserved`, `data_reference_index`, `namespace`, `schema_location`, `auxiliary_mime_types`, `codec_type`, `extra_boxes`, `trailing` (bytes)<br>6 reserved bytes + u16, ISO/IEC 14496-12:2026 §8.5.2<br>read + write; bytes kept: `trailing` |
| `stxt` | **Text Metadata Sample Entry**<br>[`TextMetaDataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.TextMetaDataSampleEntry.html)<br>Fields: accessors: `codec_type`, `content_encoding`, `data_reference_index`, `mime_format`, `other_boxes`, `text_config`<br>ISO/IEC 14496-12:2026 §12.3.3<br>read + write |
| `svc1` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `svc2` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `svcM` | -<br>named in module `init_segment`, `nalu_sample_entry`; no type of its own |
| `svmr` | **A 3GPP2 speech sample entry**<br>[`SpeechSampleEntry`](https://docs.rs/isobmff/latest/isobmff/threegpp2/struct.SpeechSampleEntry.html)<br>Fields: accessors: `channelcount`, `children`, `codec`, `data_reference_index`, `reserved_after_time_scale`, `samplesize`, `specific_box`, `time_scale`, `trailing`<br>3GPP2 C.S0050-B v1.0 §8.4.3<br>read + write; not in any MP4RA table |
| `SVQ1` | -<br>named in module `init_segment`; no type of its own |
| `SVQ3` | -<br>named in module `init_segment`; no type of its own |
| `tga` | -<br>named in module `init_segment`; no type of its own |
| `tiff` | -<br>named in module `init_segment`; no type of its own |
| `tmcd` | -<br>named in module `init_segment`, `quicktime`; no type of its own |
| `twos` | -<br>named in module `init_segment`; no type of its own |
| `tx3g` | **The 3GPP text sample entry**<br>[`TextSampleEntry`](https://docs.rs/isobmff/latest/isobmff/timed_text/struct.TextSampleEntry.html)<br>Fields: accessors: `background_color_rgba`, `children`, `continuous_karaoke`, `data_reference_index`, `default_disparity`, `default_style`, `default_text_box`, `display_flags`, `fill_text_region`, `font_table`, `horizontal_justification`, `scroll_direction`, `scroll_in`, `scroll_out`, `trailing`, `vertical_justification`<br>3GPP TS 26.245 V19.0.0 §5.15<br>read + write |
| `ulaw` | -<br>named in module `init_segment`; no type of its own |
| `uncv` | **uncv, the uncompressed video sample entry (23001-17:2024 4.2; layout …**<br>[`UncompressedVideoSampleEntry`](https://docs.rs/isobmff/latest/isobmff/uncv/struct.UncompressedVideoSampleEntry.html)<br>Fields: accessors: `children`, `component_definition`, `frame_config`, `visual`<br>ISO/IEC 23001-17:2024 (no clause cited)<br>read + write |
| `urim` | **URI Metadata Sample Entry**<br>[`UriMetaDataSampleEntry`](https://docs.rs/isobmff/latest/isobmff/meta_track/struct.UriMetaDataSampleEntry.html)<br>Fields: accessors: `data_reference_index`, `other_boxes`, `uri`, `uri_init`<br>ISO/IEC 14496-12:2026 §12.3.3<br>read + write |
| `vc-1` | **One child of a vc-1 entry**<br>[`Vc1Child`](https://docs.rs/isobmff/latest/isobmff/vc1/enum.Vc1Child.html)<br>Fields: variants: `Specific`, `Other`<br>SMPTE RP 2025-2007: section 6 VC1Sampl §12.1.3<br>via parent |
| `vdva` | -<br>named in module `init_segment`; no type of its own |
| `vp08` | **vp08, the VP8 sample entry**<br>[`Vp8SampleEntry`](https://docs.rs/isobmff/latest/isobmff/vp_codec/struct.Vp8SampleEntry.html)<br>Fields: accessors: `children`, `config`, `content_light_level`, `mastering_display`, `rfc6381`, `visual`<br>SMPTE-2086 Mastering Display Metada (no clause cited)<br>read + write |
| `vp09` | **VP9 sample entry**<br>[`Vp9SampleEntry`](https://docs.rs/isobmff/latest/isobmff/vp9/struct.Vp9SampleEntry.html)<br>Fields: `visual`, `config`, `children`<br>ISOBMFF — the `vpcC` record and the `vp09` entry. WebM Project "VP (no clause cited)<br>read + write |
| `vvc1` | **H.266/VVC sample entry**<br>[`VVCSampleEntry`](https://docs.rs/isobmff/latest/isobmff/sample_entries/struct.VVCSampleEntry.html)<br>Fields: `codec_type`, `visual`, `config`, `extra_boxes`, `config_position`<br>ISO/IEC 14496-15:2017 §5.4.2.1<br> + write |
| `vvcN` | **vvnC**<br>[`VvcNaluConfigBox`](https://docs.rs/isobmff/latest/isobmff/nalu_config_ext/struct.VvcNaluConfigBox.html)<br>Fields: accessors: `flags`, `length_size_minus_one`, `reserved`, `trailing`, `version`<br>ISO/IEC 14496-15:2010 (no clause cited)<br>via parent |
| `vvi1` | **H.266/VVC sample entry**<br>[`VVCSampleEntry`](https://docs.rs/isobmff/latest/isobmff/sample_entries/struct.VVCSampleEntry.html)<br>Fields: `codec_type`, `visual`, `config`, `extra_boxes`, `config_position`<br>ISO/IEC 14496-15:2017 §5.4.2.1<br> + write |
| `vvs1` | **vvnC**<br>[`VvcNaluConfigBox`](https://docs.rs/isobmff/latest/isobmff/nalu_config_ext/struct.VvcNaluConfigBox.html)<br>Fields: accessors: `flags`, `length_size_minus_one`, `reserved`, `trailing`, `version`<br>ISO/IEC 14496-15:2010 (no clause cited)<br>via parent |
| `WRLE` | -<br>named in module `init_segment`; no type of its own |
| `wvtt` | **WebVTT sample entry**<br>[`WvttSampleEntry`](https://docs.rs/isobmff/latest/isobmff/subtitle_entries/struct.WvttSampleEntry.html)<br>Fields: `reserved`, `data_reference_index`, `config`, `extra_boxes`<br>6 reserved bytes + u16, ISO/IEC 14496-12:2026 §8.5.2<br>read + write |
<!-- END GENERATED: mp4-boxes-sample-entries -->
