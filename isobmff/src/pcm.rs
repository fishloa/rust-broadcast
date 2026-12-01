//! Uncompressed PCM audio in ISO BMFF: the `ipcm` and `fpcm` sample entries
//! and their `pcmC` configuration box.
//!
//! Source: `private/specs-verified/mpeg/isobmff/iso-23003-5-pcmc.md`
//! (ISO/IEC 23003-5:2020 clause 5.1, PCMConfig). The entries are plain
//! `AudioSampleEntry`s (ISO/IEC 14496-12:2026 §12.2.3) named by the `pcmC`
//! definition: `ipcm` for two's-complement integer samples, `fpcm` for IEEE 754
//! floating-point samples.

use alloc::vec::Vec;

use broadcast_core::len::need_out;
use broadcast_core::wire::read_u8;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, full_box_body, put};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, write_full_box_header,
};
use crate::codec_entry::{AudioCodecEntry, codec_entry_parse, entry_child_impls};
use crate::error::{Error, Result};

/// `ipcm`, the integer PCM sample entry.
pub const IPCM: [u8; BOX_TYPE_SIZE] = *b"ipcm";
/// `fpcm`, the floating-point PCM sample entry.
pub const FPCM: [u8; BOX_TYPE_SIZE] = *b"fpcm";
/// `pcmC`, the PCM configuration box.
pub const PCMC: [u8; BOX_TYPE_SIZE] = *b"pcmC";
/// The `format_flags` bit marking little-endian samples.
pub const FORMAT_FLAG_LITTLE_ENDIAN: u8 = 0x01;
/// `format_flags` and `PCM_sample_size`.
const PCMC_FIELDS_LEN: usize = 2;

/// `pcmC`, the PCM configuration box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PcmConfigBox {
    version: u8,
    flags: u32,
    format_flags: u8,
    pcm_sample_size: u8,
    trailing: Vec<u8>,
}

impl PcmConfigBox {
    /// A version 0 box with `format_flags` and `PCM_sample_size` in bits.
    #[must_use]
    pub fn new(format_flags: u8, pcm_sample_size: u8) -> Self {
        Self {
            version: 0,
            flags: 0,
            format_flags,
            pcm_sample_size,
            trailing: Vec::new(),
        }
    }

    /// The full box `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The full box `flags`.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `format_flags`, reserved bits included.
    #[must_use]
    pub const fn format_flags(&self) -> u8 {
        self.format_flags
    }

    /// Whether the samples are little-endian (big-endian otherwise).
    #[must_use]
    pub const fn is_little_endian(&self) -> bool {
        self.format_flags & FORMAT_FLAG_LITTLE_ENDIAN != 0
    }

    /// `PCM_sample_size`, in bits.
    #[must_use]
    pub const fn pcm_sample_size(&self) -> u8 {
        self.pcm_sample_size
    }

    /// Bytes after `PCM_sample_size`, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for PcmConfigBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &PCMC, "pcmC")?;
        let mut c = 0usize;
        Ok(Self {
            version,
            flags,
            format_flags: read_u8(body, &mut c, "pcmC")?,
            pcm_sample_size: read_u8(body, &mut c, "pcmC")?,
            trailing: body[c..].to_vec(),
        })
    }
}

impl Serialize for PcmConfigBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + PCMC_FIELDS_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "PcmConfigBox")?;
        let mut c = write_full_box_header(buf, &PCMC, need, self.version, self.flags, false)?;
        put(buf, &mut c, &[self.format_flags, self.pcm_sample_size]);
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// One child of an `ipcm`/`fpcm` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PcmChild {
    /// `pcmC`.
    Config(PcmConfigBox),
    /// Any other child (`chnl`, `btrt`, ...), kept as read.
    Other(OpaqueBox),
}

entry_child_impls!(PcmChild {
    Config(PcmConfigBox) = PCMC, "pcmC";
});
broadcast_core::impl_spec_display!(PcmChild);

/// An `ipcm` or `fpcm` sample entry.
pub type PcmSampleEntry = AudioCodecEntry<PcmChild>;

codec_entry_parse!(AudioCodecEntry, PcmChild, [IPCM, FPCM], "ipcm/fpcm");

impl AudioCodecEntry<PcmChild> {
    /// The `pcmC` child.
    #[must_use]
    pub fn config(&self) -> Option<&PcmConfigBox> {
        self.children().iter().find_map(|c| match c {
            PcmChild::Config(b) => Some(b),
            PcmChild::Other(_) => None,
        })
    }

    /// Whether the entry is `fpcm` (floating point) rather than `ipcm`.
    #[must_use]
    pub fn is_floating_point(&self) -> bool {
        self.fourcc() == FPCM
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_built_entry_round_trips() {
        let entry = PcmSampleEntry::new(
            IPCM,
            2,
            16,
            48_000 << 16,
            alloc::vec![PcmChild::Config(PcmConfigBox::new(
                FORMAT_FLAG_LITTLE_ENDIAN,
                16
            ))],
        );
        let bytes = entry.try_to_bytes().unwrap();
        assert_eq!(&bytes[40..44], b"pcmC");
        let parsed = PcmSampleEntry::parse(&bytes).unwrap();
        assert_eq!(parsed, entry);
        assert!(parsed.config().unwrap().is_little_endian());
        assert!(!parsed.is_floating_point());
    }
}
