//! ISO Base Media File Format box syntax for Rust: `size`/`type` headers,
//! sample tables and fragments, CENC protection, DASH `emsg`, still images and
//! QuickTime atoms. `isobmff` sits below the muxing hub `transmux`: it depends
//! only on `broadcast-core` and `thiserror` (plus optional `serde`), knows box
//! syntax but never a media IR or codec bitstream, and is the box-only layer a
//! validator, probe or segmenter builds on.
//!
//! # Quickstart
//!
//! Build one `ftyp` box, write it with the workspace `Serialize` contract,
//! parse it back, and walk the top-level boxes:
//!
//! ```
//! use broadcast_core::Serialize;
//! use isobmff::{BoxIter, Error};
//! use isobmff::segments::FileTypeBox;
//!
//! let ftyp = FileTypeBox {
//!     major_brand: *b"iso5",
//!     minor_version: 0,
//!     compatible_brands: vec![*b"iso5", *b"iso6"],
//! };
//! let mut bytes = vec![0u8; ftyp.serialized_len()];
//! ftyp.serialize_into(&mut bytes)?;
//! assert_eq!(FileTypeBox::parse_box(&bytes)?, ftyp);
//! for item in BoxIter::new(&bytes) {
//!     assert!(item?.header.box_type.is(b"ftyp"));
//! }
//! # Ok::<(), Error>(())
//! ```
//!
//! # How do I...
//!
//! - Walk top-level boxes: [`BoxIter`]; `examples/parse_boxes.rs`.
//! - List tracks and sample counts in a file: [`driver::FileReader`]; `examples/list_samples.rs`.
//! - Read one sample descriptor at a time without I/O: [`reader::Reader`]; no example yet.
//! - Build a whole index before reading media bytes: [`plan::SamplePlan`]; no example yet. Build a plan from sample descriptors: [`plan::PlanBuilder`]; `examples/write_progressive.rs`.
//! - Write an init segment and fragmented media: [`writer::Writer::fragmented`]; `examples/write_fragmented.rs`.
//! - Write a progressive MP4 from a plan: [`writer::Writer::progressive`]; `examples/write_progressive.rs`.
//! - Read or write a DASH Event Message Box: [`emsg::EmsgBox`]; `examples/parse_emsg.rs` and `examples/build_emsg.rs`.
//! - Read still-image items from HEIF/AVIF: [`item_reader::ItemReader`]; `examples/heif_info.rs`.
//! - Build a still-image file: [`item_writer::ItemWriter`]; `examples/build_avif.rs`.
//! - Read metadata items and tags: [`metadata::Metadata`]; `examples/read_tags.rs`.
//! - Register a private box type without forking this crate: [`registry::BoxRegistry`]; no example yet.
//!
//! # Modules
//!
//! **Framing and shared infrastructure**.
//! - [`box_types`] — box headers, the size-driven walker and header writers.
//! - [`box_support`] — flat-table parsing, opaque children and container-child order.
//! - [`codes`] — shared typed code values.
//! - [`registered`] — the typed identifier enums for brands, handlers, groups and schemes.
//! - [`coverage`] — the typed-box registry table and MP4RA partitions.
//! - [`cmaf_brands`] — the CMAF brand roles the registry lists.
//! - [`dece`] — the `dece` sample-entry helpers.
//! - [`limits`] — caller-supplied bounds for hostile input.
//! - [`error`] — typed parse, serialize and validation errors.
//! - [`damage`] — best-effort structural findings carried with usable media.
//! - [`registry`] — third-party box and sample-entry registration.
//!
//! **Top-level boxes and movie structure**.
//! - [`segments`] — `ftyp`, `styp`, `mdat`, `imda`, `tyco`, `etyp`, `otyp`.
//! - [`init_segment`] — `moov`, its track and media tree, `stsd`, sample tables and audio entries.
//! - [`sample_entries`] — visual sample entries and `btrt`.
//! - [`subtitle_entries`] — `stpp` and `wvtt` subtitle entries.
//! - [`track_reference`] — `tref` track-reference entries.
//! - [`track_select`] — one track taken out of a multiplexed fragmented movie.
//! - [`movie_fragment`] — `moof`, `mfhd`, `traf`, `tfhd`, `tfdt`, `trun`, `rsot`.
//! - [`timing`] — `stts`, `ctts`, `cslg`, `elst`, `sidx`, `tfra`, `mfra`, `mfro`.
//! - [`visual_ext`] — `pasp`, `clap`, `colr`, `amve`, `cclv`.
//! - [`audio_boxes`] — `chnl`, `dmix`, `ludt` and `labl`.
//! - [`track_desc`] — track-description boxes such as `elng`, `kind` and `tsel`.
//! - [`index_boxes`] — `ssix`, `leva`, `pdin`, `trep` and `assp`.
//! - [`sample_tables_extra`] — `stdp`, `padb`, `stsg` and `stsh`.
//! - [`sample_groups`] — sample-group description and assignment boxes.
//! - [`edit_timeline`] — edit-timeline helpers over the sample tables.
//!
//! **Codec configuration and sample entries**.
//! - [`avc_config`] — `avcC`.
//! - [`hevc_config`] — `hvcC`.
//! - [`v3c_config`] — `v3cC`, spec-only.
//! - [`vvc_config`] — `vvcC`.
//! - [`nalu_types`] — typed parameter-set and NAL-unit newtypes.
//! - [`nalu_config_ext`] — configuration records built from in-band parameter sets.
//! - [`nalu_sample_entry`] — NAL-unit sample-entry helpers.
//! - [`nalu_scalable`] — SVC, MVC and L-HEVC configuration layers.
//! - [`nalu_substream`] — substream and operating-point structures.
//! - [`avc_parameter_set`] — the `avcp` parameter-set sample entry.
//! - [`mp4esds`] — the `esds` descriptor chain.
//! - [`ac3`] — `dac3` and `dec3`.
//! - [`ac4`] — `dac4`.
//! - [`dts`] — `ddts` and DTS sample entries.
//! - [`dts_uhd`] — `udts`, `dtsx` and `dtsy`.
//! - [`flac`] — `dfLa` and `fLaC`.
//! - [`opus`] — `dOps` and `Opus`.
//! - [`alac`] — `alac` and its magic cookie.
//! - [`mpegh`] — `mhaC` and MPEG-H sample entries.
//! - [`vp9`] — `vpcC` and `vp09`.
//! - [`vp_codec`] — `vp08`, `SmDm` and `CoLL`.
//! - [`av1`] — `av1C` and `av01`.
//! - [`avs2`] — AVS2 configuration and sample entries.
//! - [`avs3`] — AVS3 configuration, sample entries and groups.
//! - [`avs3_audio`] — `dca3` and `av3a`.
//! - [`dovi`] — `dvcC` and `dvvC`.
//! - [`hdr_boxes`] — `mdcv` and `clli`.
//! - [`vc1`] — `dvc1` and `vc-1`.
//! - [`truehd`] — `dmlp` and `mlpa`.
//! - [`pcm`] — `pcmC`, `ipcm` and `fpcm`.
//! - [`ffv1`] — FFV1 entry and `glbl`.
//! - [`iamf`] — `iacb` and `iamf`.
//! - [`event_track`] — ISO/IEC 23001-18 event-track boxes.
//! - [`timed_text`] — 3GPP timed-text boxes and the `TextSample` view.
//! - [`dims`] — 3GPP DIMS boxes.
//! - [`threegpp`] — 3GPP media boxes.
//! - [`threegpp2`] — 3GPP2 speech boxes.
//! - [`uncv`] — uncoded video profiles and sample entries.
//! - [`multiview`] — multiview video boxes.
//! - [`spherical`] — spherical-video boxes.
//! - [`audio_elements`] — `ardi`, `aelm` and audio-element boxes.
//! - [`operating_points`] — operating-point structures.
//! - [`codec_entry`] — the shared codec-entry representation.
//! - [`compressed`] — compressed-audio sample-entry helpers.
//! - [`jp2`] — JPEG 2000 boxes.
//! - [`jxl`] — JPEG XL container boxes.
//! - [`camm`] — the Camera Motion Metadata (CAMM) track.
//! - [`j2k`] — JPEG 2000 in HEIF and ISOBMFF (ITU-T T.815).
//!
//! **Protection and streaming signalling**.
//! - [`cenc`] — CENC encryption boxes, sample encryption and key rotation.
//! - [`scheme`] — restricted, incomplete and scrambled stream schemes.
//! - [`piff`] — PIFF 1.1 `uuid` protection boxes.
//! - [`isma`] — ISMACryp protection boxes.
//! - [`oma_drm`] — OMA DRM protection boxes.
//! - [`adobe`] — Adobe F4V DRM and HTTP streaming boxes.
//! - [`smooth`] — MS-SSTR `tfxd` and `tfrf` boxes.
//! - [`emsg`] — the MPEG-DASH Event Message Box.
//! - [`hint`] — hint-track boxes, entries and the RTP sample format.
//! - [`file_delivery`] — FLUTE file-delivery boxes and sample formats.
//! - [`dvb_file`] — DVB sample-group description and grouping boxes.
//! - [`transform`] — matrix transformation helpers.
//!
//! **Metadata and still images**.
//! - [`metadata`] — `udta`/`meta` metadata, iTunes items and location atoms.
//! - [`gpmf`] — GoPro GPMF telemetry.
//! - [`meta_track`] — timed-metadata and text-track sample entries.
//! - [`item`] — ISO/IEC 14496-12:2026 item boxes.
//! - [`image`] — HEIF image properties and derived-image bodies.
//! - [`image_props`] — clause 6.5 image properties.
//! - [`image_derived`] — `tmap` and `cfen` derived-image bodies.
//! - [`image_groups`] — typed entity-group bodies.
//! - [`image_brands`] — clause 10 brands and findings.
//! - [`image_sequence`] — image-sequence boxes and sample groups.
//! - [`region`] — clause 11 regions and region tracks.
//! - [`integrity`] — `md5i` and `mint` integrity boxes.
//! - [`item_reader`] — sans-IO still-image reader.
//! - [`item_writer`] — still-image file writer.
//!
//! **Sans-IO reading, planning and writing**.
//! - [`reader`] — the structure-demand reader for progressive and fragmented files.
//! - [`plan`] — `SamplePlan`, `OwnedPlan` and `PlanBuilder`.
//! - [`sample_table`] — the lazy per-track `TrackCursor`.
//! - [`frag_offsets`] — fragment sample-offset resolution.
//! - [`frag_layout`] — recorded fragment field choices and child order.
//! - [`writer`] — fragmented and progressive box writers.
//! - [`driver`] — blocking drivers over the reader.
//! - [`framed`] — framed byte-range helpers.
//!
//! **QuickTime compatibility**.
//! - [`quicktime`] — QuickTime atoms, sound descriptions and brand choices.
//!
//! # Choosing limits
//!
//! No limit struct here has a `Default`. Each one offers
//! `for_profile(broadcast_core::Profile)`, a complete preset whose every
//! number is a documented constant, and a typed `with_*` setter per field:
//!
//! | Profile | Sized for |
//! |---|---|
//! | `Embedded` | one program, a few hundred MB of memory, 32-bit or wasm32, few elementary streams (values checked against the 256 MiB budget where exercised, #4834) |
//! | `Device` | single-service playback on a phone, tablet, TV or desktop, about 30 s of read-ahead |
//! | `Server` | a live origin or HLS server carrying several programs |
//! | `Headend` | a whole multiplex with full SI/EPG, up to 2048 PIDs |
//!
//! The presets: [`Limits`] and [`gpmf::GpmfLimits`]. Every preset is finite:
//! a cap that was unlimited in an application is a large number here.
//!
//! # Feature flags
//!
//! | Feature | Default | Description |
//! |---------|---------|-------------|
//! | `std`   | yes     | `std` glue; without it the crate is `no_std` + `alloc` |
//! | `serde` | no      | `serde::Serialize` on the box types |
//!
//! # Spec citations
//!
//! - **Box / FullBox**: ISO/IEC 14496-12:2026 §4.2.
//! - **Box order**: ISO/IEC 14496-12:2026 §7.3.4.
//! - **Skip-unknown rule**: ISO/IEC 14496-12:2026 §4.2 — unknown type → ignore + skip via `size`.
//! - **CENC boxes**: Common Encryption (de facto); ISO/IEC 23001-7:2016/Amd 1:2019 for multi-key `senc`.
//! - **`emsg`**: ISO/IEC 23009-1 §5.10.3.3; DASH-IF IOP Part 10 §6.1.
//! - **Item layer**: ISO/IEC 14496-12:2026 §8.11, §8.15; ISO/IEC
//!   23008-12:2025 clauses 6, 7, 8, 10 and 11, with Amendment 1 applied; AVIF
//!   v1.2.0.
//!
//! # Reference pages
//!
//! Every typed box, sample entry, item property, sample group and codec
//! configuration record, with its Rust type, fields and standard, is listed in
//! [`pages::index`], by area in [`pages::movie_and_tracks`],
//! [`pages::sample_tables`], [`pages::fragments`],
//! [`pages::encryption`], [`pages::metadata`],
//! [`pages::metadata_tracks`], [`pages::still_images`],
//! [`pages::quicktime`], [`pages::hint_and_delivery`],
//! [`pages::other_boxes`], [`pages::sample_entries`],
//! [`pages::codec_config`], [`pages::sample_groups`],
//! [`pages::identifiers`] and [`pages::not_typed`]. The same pages are
//! in the repository under `isobmff/docs/`, generated from the source.
//!
//! # Coverage evidence
//!
//! The typed-box registry, MP4RA partitions and per-box fixture evidence live
//! in [`COVERAGE.md`](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/COVERAGE.md),
//! linked from the crate README.

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(doctest, doc = include_str!("../README.md"))]
#![cfg_attr(docsrs, feature(doc_cfg))]
extern crate alloc;

pub mod ac3;
pub mod ac4;
pub mod adobe;
pub mod alac;
pub mod atsc_event;
pub mod audio_boxes;
pub mod audio_elements;
pub mod av1;
pub mod avc_config;
pub mod avc_parameter_set;
pub mod avs2;
pub mod avs3;
pub mod avs3_audio;
pub mod box_support;
pub mod box_types;
pub mod camm;
pub mod cenc;
pub mod cmaf_ari;
pub mod cmaf_brands;
pub mod codec_entry;
pub mod codes;
pub mod compressed;
pub mod coverage;
pub mod damage;
pub mod dece;
pub mod dims;
pub mod dovi;
#[cfg(feature = "std")]
pub mod driver;
pub mod dts;
pub mod dts_uhd;
pub mod dvb_file;
pub mod edit_timeline;
pub mod emsg;
pub mod error;
pub mod event_track;
pub mod ffv1;
pub mod file_delivery;
pub mod flac;
pub mod frag_layout;
pub mod frag_offsets;
pub mod framed;
pub mod g719;
pub mod gpmf;
pub mod hdr_boxes;
pub mod hdr_vivid;
pub mod hevc_config;
pub mod hint;
pub mod iamf;
pub mod image;
pub mod image_brands;
pub mod image_derived;
pub mod image_groups;
pub mod image_props;
pub mod image_sequence;
pub mod index_boxes;
pub mod init_segment;
pub mod integrity;
pub mod isma;
pub mod item;
pub mod item_reader;
pub mod item_writer;
pub mod j2k;
pub mod jp2;
pub mod jxl;
pub mod limits;
pub mod meta_track;
pub mod metadata;
pub mod movie_fragment;
pub mod mp4esds;
pub mod mpegh;
pub mod multiview;
pub mod nalu_config_ext;
pub mod nalu_sample_entry;
pub mod nalu_scalable;
pub mod nalu_substream;
pub mod nalu_types;
pub mod oma_drm;
pub mod onvif_export;
pub mod operating_points;
pub mod opus;
#[cfg(doc)]
pub mod pages;
pub mod pcm;
pub mod piff;
pub mod plan;
pub mod quicktime;
pub mod reader;
pub mod region;
pub mod registered;
pub mod registry;
pub mod sample_entries;
pub mod sample_groups;
pub mod sample_table;
pub mod sample_tables_extra;
pub mod scheme;
pub mod segments;
pub(crate) mod seig;
pub mod smooth;
pub mod spherical;
pub mod subtitle_entries;
pub mod threegpp;
pub mod threegpp2;
pub mod timed_text;
pub mod timing;
pub mod track_desc;
pub mod track_reference;
pub mod track_select;
pub mod transform;
pub mod truehd;
pub mod uncv;
pub mod v3c_config;
pub mod vc1;
pub mod visual_ext;
pub mod vp9;
pub mod vp_codec;
pub mod vvc_config;
pub mod watermark;
pub mod writer;

pub use ac3::{Ac3SpecificBox, Ec3SpecificBox, Ec3Substream, acmod_channels};
pub use ac4::{AC4_FOURCC, Ac4SpecificBox, DAC4_FOURCC};
pub use alac::{
    ALAC, AlacChannelLayoutInfo, AlacChannelLayoutTag, AlacChild, AlacCookieCarriage,
    AlacSampleEntry, AlacSpecificBox, AlacSpecificConfig, AlacWave,
};
pub use audio_boxes::{
    ALOU, AlbumLoudnessInfo, CHNL, ChannelLayoutBox, DMIX, DownMixInstruction,
    DownMixInstructionsBox, FormatOrdering, LABL, LUDT, LabelBox, LoudnessBaseBox, LoudnessBox,
    LoudnessEntry, LoudnessKind, LoudnessMeasurement, SpeakerPosition, TLOU, TrackLoudnessInfo,
};
pub use audio_elements::{
    AEDB, AELM, AEPP, AEPR, AESB, AESD, ARDI, AudioElementBox, AudioElementChild,
    AudioElementDescriptionBox, AudioElementPosInteractivityPolarBox,
    AudioElementProminenceInteractivityBox, AudioElementSelectionBox,
    AudioElementSelectionDescriptionBox, AudioRenderingIndication, AudioRenderingIndicationBox,
};
pub use av1::{AV01_FOURCC, AV1C_FOURCC, Av1ConfigurationBox, Av1SampleEntry};
pub use avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord, AvcCReserved};
pub use avc_parameter_set::{AVCP_SAMPLE_ENTRY, AVCParameterSample, AVCParameterSampleEntry};
pub use avs2::{AV2C_FOURCC, AVST_FOURCC, Avs2ConfigurationBox, LA2C_FOURCC, LAV2_FOURCC};
pub use avs3::{
    A3LG_FOURCC, AV3C_FOURCC, AVS3_FOURCC, Avs3ConfigurationBox, AvsFrameRateCode, AvsVideoConfig,
    AvsVideoEntryKind, AvsVideoSampleEntry, LAV3_FOURCC, LAVC_FOURCC, LAvsConfigurationBox,
    LRAP_FOURCC, LibraryDependencyIdc, LibrarySampleGroupEntry, LibrarySampleRef, TELG_FOURCC,
    TemporalLayerEntry, TemporalLayerInfo, VisualLrapEntry,
};
pub use avs3_audio::{AV3A_FOURCC, Avs3AudioContent, Ca3Config, Ca3SpecificBox, DCA3_FOURCC};
pub use box_types::{BoxHeader, BoxItem, BoxIter, BoxType, FullBoxHeader, parse_box};
pub use compressed::CompressedBox;
pub use dovi::{
    AVC_PROFILE, DOVI_RECORD_LEN, DOVI_RESERVED_LEN, DOVI_RESERVED_ZERO, DVA1_FOURCC, DVCC_FOURCC,
    DVH1_FOURCC, DVHE_FOURCC, DVVC_FOURCC, DoviBlSignalCompatibilityId,
    DoviDecoderConfigurationRecord, DoviSampleEntryKind, MAX_DVCC_PROFILE,
};
#[cfg(feature = "std")]
pub use driver::{Advance, DriverError, DriverStep, FileReader, ForwardReader, advance};
pub use dts::{
    DDTS_BODY_LEN, DDTS_FOURCC, DTSC_FOURCC, DTSE_FOURCC, DTSH_FOURCC, DTSL_FOURCC, DtsSpecificBox,
};
pub use error::{Error, Result};
pub use flac::{
    BLOCK_TYPE_STREAMINFO, DFLA_FOURCC, FLAC_FOURCC, FlacMetadataBlock, FlacSpecificBox,
};
pub use framed::{Framed, HeaderForm};
pub use hdr_boxes::{
    CLLI_FOURCC, ChromaticityXy, ContentLightLevel, MDCV_FOURCC, MasteringDisplayColourVolume,
};
pub use hevc_config::{HEVCConfigurationBox, HEVCDecoderConfigurationRecord, HvcCReserved};
pub use image::{
    AuxiliaryTypeProperty, Av1LayeredImageIndexingProperty, DerivedImage, GainMapChannel,
    GainMapField, GainMapMetadata, IdentityDerivation, ImageGrid, ImageMirror, ImageMirrorAxis,
    ImageOverlay, ImageRotation, ImageSpatialExtentsProperty, ItemProperty, LayerSelectorProperty,
    OperatingPointSelectorProperty, PixelInformationProperty, RelativeLocationProperty,
    SignedRational, UnsignedRational,
};
pub use index_boxes::{
    ASSP, AlternativeStartupEntry, AlternativeStartupSequencePropertiesBox, LEVA,
    LevelAssignmentBox, LevelAssignmentEntry, LevelAssignmentType, PDIN, ProgressiveDownloadEntry,
    ProgressiveDownloadInfoBox, SSIX, SubsegmentIndexBox, SubsegmentIndexEntry, SubsegmentRange,
    TREP, TrackExtensionPropertiesBox,
};
pub use init_segment::{
    Ac3SampleEntry, Ac4SampleEntry, AudioSampleEntryV1, ChunkLargeOffsetBox, ChunkOffsetBox,
    CompactSampleSizeBox, DataEntry, DataEntryAliasBox, DataEntryImdaBox, DataEntrySeqNumImdaBox,
    DataEntryUrlBox, DataEntryUrnBox, DataInformationBox, DataReferenceBox, DtsSampleEntry,
    Ec3SampleEntry, EditBox, FlacSampleEntry, HandlerBox, MediaBox, MediaHeaderBox,
    MediaInformationBox, MhaSampleEntry, MovieBox, MovieExtendsBox, MovieHeaderBox,
    Mp4aSampleEntry, OpusSampleEntry, PartialSyncSampleBox, SampleDependencyTypeBox,
    SampleDescriptionBox, SampleEntryVariant, SampleSizeBox, SampleTableBox, SampleToChunkBox,
    SamplingRateBox, SoundMediaHeaderBox, StblChild, StscEntry, SyncSampleBox, TrackBox,
    TrackExtendsBox, TrackHeaderBox, VideoMediaHeaderBox,
};
pub use init_segment::{
    HMHD, HintMediaHeaderBox, MediaInformationHeader, MovieExtendsHeaderBox, NMHD,
    NullMediaHeaderBox, VVHD, VolumetricVisualMediaHeaderBox,
};
pub use item::{
    BrandProperty, ConstructionMethod, EntityGroupType, EntityToGroupBox, GroupId, GroupsListBox,
    HandlerProperty, ItemDataBox, ItemExtent, ItemId, ItemInfoBox, ItemInfoEntry, ItemLocationBox,
    ItemLocationEntry, ItemPropertiesBox, ItemPropertyAssociationBox, ItemPropertyContainerBox,
    ItemProtectionBox, ItemReferenceBox, ItemType, PrimaryItemBox, PropertyAssociation,
    PropertyIndex, ReferenceType, SingleItemTypeReferenceBox,
};
pub use item_reader::{
    AssociatedProperty, Item, ItemReader, ItemReaderConfig, ItemReferenceIn, ItemReferenceOut,
    ItemStep, MetaChild, MetaRecord, ReemitOp, StillImage, ToneMapInputs, TopLevelBox,
};
pub use item_writer::ItemWriter;
pub use limits::Limits;
pub use meta_track::{
    BXML, BinaryXmlBox, BoxedMetaDataSampleEntry, CPRT, CopyrightBox, KEYD, KEYS, LOCA, MEBX, METT,
    METX, MIME, MetadataKeyBox, MetadataKeyChild, MetadataKeyDeclarationBox, MetadataKeyTableBox,
    MetadataLocaleBox, MetadataSetupBox, MimeBox, SETU, STXT, TXTC, TextConfigBox,
    TextMetaDataSampleEntry, URI, URI_INIT, URIM, UriBox, UriInitBox, UriMetaDataSampleEntry, XML,
    XmlBox, XmlMetaDataSampleEntry,
};
pub use mp4esds::{
    DecoderConfigDescriptor, DecoderSpecificInfo, Descriptor, DescriptorTag, ESDescriptor, EsIdInc,
    EsdsBox, InitialObjectDescriptor, Mp4AudioEnhancementSampleEntry, Mp4sSampleEntry,
    Mpeg4ExtensionDescriptorsBox, OTI_MPEG1_AUDIO, OTI_MPEG2_AUDIO, OTI_MPEG4_AUDIO,
    ObjectDescriptor, ObjectDescriptorBox, ObjectDescriptorMember, ObjectTypeIndication,
    ProfileLevelIndications, SLConfigDescriptor, STREAM_TYPE_AUDIO, StreamType, UnknownDescriptor,
};
pub use mpegh::{
    MHA1_FOURCC, MHA2_FOURCC, MHAC_CONFIGURATION_VERSION, MHAC_FOURCC, MHAC_RECORD_FIXED_LEN,
    MHADecoderConfigurationRecord, MHM1_FOURCC, MHM2_FOURCC,
};
pub use nalu_types::{
    AvcNalUnit, AvcPps, AvcSps, AvcSpsExt, HEVC_PPS_NUT, HEVC_PREFIX_SEI_NUT, HEVC_SPS_NUT,
    HEVC_SUFFIX_SEI_NUT, HEVC_VPS_NUT, HevcNalArray, HevcNalUnit, VALID_LENGTH_SIZES,
};
pub use opus::{ChannelMappingTable, DOPS_FOURCC, DOPS_VERSION, OPUS_FOURCC, OpusSpecificBox};
pub use plan::{
    DEFAULT_DESCRIPTION_INDEX, DescriptionRun, OwnedPlan, PlanBuilder, PlanSample, PlannedTrack,
    SamplePlan, SampleSizes, SampleTables, SourceChunks,
};
pub use reader::FragmentInfo;
pub use reader::{
    Mode, Reader, ReaderConfig, SampleEntryInfo, SampleOrder, Source, Step, TrackInfo,
};
pub use registered::{
    Brand, HandlerType, KeyNamespace, RestrictedSchemeType, SampleGroupType, TrackGroupType,
    TrackReferenceType, TrackSelectionType,
};
pub use sample_entries::{
    AVCSampleEntry, BitRateBox, HEVCSampleEntry, Mp4vSampleEntry, SampleEntryChild, VVCSampleEntry,
    VisualSampleEntryFields,
};
pub use sample_table::{
    CursorState, SampleRef, TrackCursor, build_ctts, build_stsc, build_stss, build_stts,
};
pub use sample_tables_extra::{
    DegradationPriorityBox, PADB, PaddingBitsBox, STDP, STSG, STSH, ShadowSyncEntry,
    ShadowSyncSampleBox, SubTrackSampleGroupBox,
};
pub use scheme::{
    CINF, CSCH, CompatibleSchemeTypeBox, CompleteTrackInfoBox, RINF, RestrictedSchemeInfoBox, SCRB,
    SPKI, SamplePackingInformationBox, ScrambleSchemeInfoBox,
};
pub use segments::{
    ETYP, ExtendedTypeBox, IMDA, IdentifiedMediaDataBox, OTYP, OriginalFileTypeBox, TTYP, TYCO,
    TrackTypeBox, TypeCombinationBox,
};
pub use subtitle_entries::{
    CueIdBox, CuePayloadBox, CueSettingsBox, VttAdditionalTextBox, VttCueBox, VttEmptyCueBox,
    WebVttConfigurationBox, WvttSampleBox, WvttSampleEntry, XmlSubtitleSampleEntry,
    parse_wvtt_sample,
};
pub use track_desc::{
    ELNG, ExtendedLanguageBox, KIND, KindBox, STRD, STRI, STRK, STVI, StereoVideoBox, SubTrackBox,
    SubTrackDefinitionBox, SubTrackInformationBox, TRACK_GROUP_MSRC, TRACK_GROUP_STER, TRGR, TSEL,
    TrackGroupBox, TrackGroupTypeBox, TrackSelectionBox,
};
pub use track_reference::{AVCP_REFERENCE_TYPE, TrackReferenceBox, TrackReferenceTypeBox};
pub use visual_ext::{
    AMVE, AmbientViewingEnvironmentBox, CCLV, ContentColourVolumeBox, FieldHandlingBox, FieldOrder,
};
pub use vp9::{VP09_FOURCC, VPCC_FOURCC, Vp9ConfigurationBox, Vp9SampleEntry};
pub use vvc_config::{
    VvcCReserved, VvcConfigurationBox, VvcDecoderConfigurationRecord, VvcNalArray, VvcNalUnitType,
    VvcPtlRecord,
};

/// Serialize a header's wire timescale as the plain ticks-per-second integer
/// the box carries, 0 for a zero timescale, so a serde-JSON consumer sees the
/// number on the wire (not a `NonZeroU32` newtype object).
#[cfg(feature = "serde")]
pub fn ser_timescale<S: serde::Serializer>(
    timescale: &Option<broadcast_core::timescale::Timescale>,
    serializer: S,
) -> core::result::Result<S::Ok, S::Error> {
    serializer.serialize_u32(timescale.map_or(0, broadcast_core::timescale::Timescale::get))
}
