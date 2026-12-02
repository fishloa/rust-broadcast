//! The four-CCs a muxer spells when it builds a sample description:
//! visual and audio sample-entry types, the codec configuration boxes they
//! carry, and the media-header boxes of a track.
//!
//! ISO/IEC 14496-12:2026 §8.5.2 (sample entries), §8.4.5 (media headers),
//! ISO/IEC 14496-15:2017 (`avcC`/`hvcC`), the VVC entries (`vvc1`, evidence-grounded, see `vvc_config`),
//! ISO/IEC 14496-14 (`mp4a`/`esds`),
//! ETSI TS 102 366 (`dac3`/`dec3`), the Opus-in-ISOBMFF and FLAC-in-ISOBMFF
//! encapsulations (`dOps`/`dfLa`) and AV1-in-ISOBMFF (`av01`). Handler types
//! and brands are the typed enums of [`crate::registered`].

use crate::box_types::BOX_TYPE_SIZE;

/// AVC sample entry with in-band-free parameter sets.
pub const AVC1: [u8; BOX_TYPE_SIZE] = *b"avc1";
/// AVC sample entry allowing in-band parameter sets.
pub const AVC3: [u8; BOX_TYPE_SIZE] = *b"avc3";
/// AVC sample entry allowing in-band parameter sets, with a different tag.
pub const AVC4: [u8; BOX_TYPE_SIZE] = *b"avc4";
/// HEVC sample entry with parameter sets in the configuration only.
pub const HVC1: [u8; BOX_TYPE_SIZE] = *b"hvc1";
/// HEVC sample entry allowing in-band parameter sets.
pub const HEV1: [u8; BOX_TYPE_SIZE] = *b"hev1";
/// VVC sample entry.
pub const VVC1: [u8; BOX_TYPE_SIZE] = *b"vvc1";
/// MPEG-4 audio sample entry.
pub const MP4A: [u8; BOX_TYPE_SIZE] = *b"mp4a";
/// AV1 sample entry.
pub const AV01: [u8; BOX_TYPE_SIZE] = *b"av01";

/// AVC decoder configuration box.
pub const AVCC: [u8; BOX_TYPE_SIZE] = *b"avcC";
/// HEVC decoder configuration box.
pub const HVCC: [u8; BOX_TYPE_SIZE] = *b"hvcC";
/// Elementary stream descriptor box.
pub const ESDS: [u8; BOX_TYPE_SIZE] = *b"esds";
/// AC-3 specific box.
pub const DAC3: [u8; BOX_TYPE_SIZE] = *b"dac3";
/// E-AC-3 specific box.
pub const DEC3: [u8; BOX_TYPE_SIZE] = *b"dec3";
/// Opus specific box.
pub const DOPS: [u8; BOX_TYPE_SIZE] = *b"dOps";
/// FLAC specific box.
pub const DFLA: [u8; BOX_TYPE_SIZE] = *b"dfLa";
/// Pixel aspect ratio box.
pub const PASP: [u8; BOX_TYPE_SIZE] = *b"pasp";
/// Colour information box.
pub const COLR: [u8; BOX_TYPE_SIZE] = *b"colr";
/// Clean aperture box.
pub const CLAP: [u8; BOX_TYPE_SIZE] = *b"clap";

/// Null media header box.
pub const NMHD: [u8; BOX_TYPE_SIZE] = *b"nmhd";
/// Subtitle media header box.
pub const STHD: [u8; BOX_TYPE_SIZE] = *b"sthd";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_four_distinct_printable_bytes() {
        let all = [
            AVC1, AVC3, AVC4, HVC1, HEV1, VVC1, MP4A, AV01, AVCC, HVCC, ESDS, DAC3, DEC3, DOPS,
            DFLA, PASP, COLR, CLAP, NMHD, STHD,
        ];
        for (i, code) in all.iter().enumerate() {
            assert!(code.iter().all(u8::is_ascii_alphanumeric), "{code:?}");
            assert!(!all[..i].contains(code), "{code:?} repeats");
        }
    }

    #[test]
    fn the_typed_registry_knows_the_boxes_these_codes_name() {
        for code in [PASP, CLAP, NMHD, COLR] {
            assert!(
                crate::coverage::TYPED_BOXES
                    .iter()
                    .any(|typed| typed.fourcc == code),
                "{code:?}"
            );
        }
    }
}
