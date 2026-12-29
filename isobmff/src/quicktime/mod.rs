//! QuickTime atoms no ISO/IEC 14496-12:2026 file carries — read and written.
//!
//! A camera or editing `.mov` carries sound description versions 1 and 2, the
//! `wave` decompression container, the base media information header `gmhd`,
//! timecode tracks (`tmcd`), track aperture dimensions (`tapt`), chapter
//! tracks, the uncompressed Y'CbCr video entries of Apple TN2162 and their
//! sample description extensions. These types parse and serialise, so a `.mov` reads and writes
//! completely; every `Serialize` is the exact inverse of its `Parse`
//! (streaming-first design §4.7, §4.9).
//!
//! Sources (private):
//! `private/specs-verified/apple/isobmff/quicktime-file-format-online.md`,
//! `private/specs-verified/apple/isobmff/quicktime-file-format-2001.md`,
//! `private/specs-verified/apple/isobmff/qtff-2026-aperture-gmhd-wave-rawvideo.md`
//! and `private/specs-verified/apple/isobmff/tn2162-uncompressed-ycbcr.md`.

pub mod aperture;
pub mod channel_bits;
pub mod channel_label;
pub mod channel_layout;
pub mod channel_tag;
pub mod chapter;
pub mod gmhd;
pub mod preload;
pub mod raw_video;
pub mod sound;
pub mod stereo_video;
pub mod timecode;
pub mod video;
pub mod video_ext;
pub mod wave;

pub use aperture::{ApertureDimensions, TrackApertureModeDimensionsBox};
pub use channel_bits::{ChannelBitmap, ChannelFlags};
pub use channel_label::ChannelLabel;
pub use channel_layout::{AudioChannelDescription, AudioChannelLayoutAtom};
pub use channel_tag::ChannelLayoutTag;
pub use chapter::chapter_title;
pub use gmhd::{GmhdAtom, GminAtom, TcmiAtom, TextMediaInformationAtom};
pub use preload::PreloadBox;
pub use raw_video::{UncompressedYCbCrFinding, UncompressedYCbCrFormat, YCbCrScheme};
pub use sound::{QuickTimeSound, SoundDescriptionV1, SoundDescriptionV2, SoundEntry};
pub use stereo_video::{
    HeroEye, HeroStereoEyeDescriptionBox, HorizontalFieldOfViewBox, ProjectionBox, ProjectionChild,
    ProjectionInformationBox, ProjectionKind, RectilinearProjectionBox, RequiredBoxTypesBox,
    StereoCameraSystemBaselineBox, StereoCameraSystemBox, StereoCameraSystemChild,
    StereoComfortBox, StereoComfortChild, StereoComfortDisparityAdjustmentBox, StereoViewBox,
    StereoViewChild, StereoViewInformationBox, VideoExtendedUsageBox, VideoExtendedUsageChild,
};
pub use timecode::{Timecode, TimecodeEntry, sample_from_timecode, timecode_from_sample};
pub use video::QuickTimeVideoEntry;
pub use video_ext::{ChromaBox, GammaLevelBox, SignificantBitsBox, VideoExtension};
pub use wave::WaveAtom;
