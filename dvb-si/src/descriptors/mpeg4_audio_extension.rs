//! MPEG-4 audio extension descriptor — Rec. ITU-T H.222.0 (08/2023) |
//! ISO/IEC 13818-1:2023 §2.6.72–2.6.73, Table 2-97 (tag 0x2E); syntax in
//! `private/specs-verified/dvb/dvb-si/descriptors/iso_13818_1/2d-2e-mpeg-4-text-and-audio-extension-descriptors.md`.
//!
//! ```text
//! ASC_flag(1) reserved(3) num_of_loops(4) { audioProfileLevelIndication(8) }*
//! [ ASC_size(8) audioSpecificConfig() ]      -- iff ASC_flag
//! ```
//!
//! `audioSpecificConfig()` is ISO/IEC 14496-3:2009 §1.6.2.1, parsed and written
//! by `broadcast-bitstream`;
//! [`Mpeg4AudioExtensionDescriptor::typed_audio_specific_config`] reads it. No
//! broadcast capture carries the descriptor; it is checked against one encoded
//! by TSDuck.

use crate::bit_io::{BITS_PER_BYTE, BitReader, BitWriter, impl_h222_descriptor};
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_bitstream::Error as BitstreamError;
use broadcast_bitstream::aac_asc::AudioSpecificConfig;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag of `MPEG-4_audio_extension_descriptor` (Table 2-45: 46).
pub const TAG: u8 = 0x2E;
/// Width of the `reserved` field after `ASC_flag` (3 bits).
pub const RESERVED_BITS: u32 = 3;
/// Width of `reserved` in reader units.
const RESERVED_READ_BITS: usize = RESERVED_BITS as usize;
/// Width of `num_of_loops` (4 bits).
const NUM_OF_LOOPS_BITS: usize = 4;
/// Default of the 3-bit `reserved` (H.222.0 clause 2.1: all ones).
pub const RESERVED_DEFAULT: ReservedOnes<RESERVED_BITS> = ReservedOnes::<RESERVED_BITS>::FILL;

/// The `audioSpecificConfig()` of a [`Mpeg4AudioExtensionDescriptor`], typed.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum AudioConfig<'a> {
    /// `ASC_flag` is clear, or `ASC_size` is 0.
    Absent,
    /// The configuration.
    Typed(AudioSpecificConfig),
    /// The bytes are not an `audioSpecificConfig()`.
    Unparsed {
        /// The bytes as carried.
        bytes: &'a [u8],
        /// Why they are not typed.
        #[cfg_attr(
            feature = "serde",
            serde(serialize_with = "crate::descriptors::serialize_display")
        )]
        error: BitstreamError,
    },
}

/// Fields of the JSON form of [`Mpeg4AudioExtensionDescriptor`].
#[cfg(feature = "serde")]
const JSON_FIELDS: usize = 4;

/// `MPEG-4_audio_extension_descriptor()` — Table 2-97.
///
/// ```
/// use broadcast_bitstream::aac_asc::AudioSpecificConfig;
/// use broadcast_core::{Parse, Serialize};
/// use dvb_si::descriptors::mpeg4_audio_extension::{
///     AudioConfig, Mpeg4AudioExtensionDescriptor,
/// };
///
/// let asc = AudioSpecificConfig::parse(&[0x12, 0x10]).unwrap();
/// let d = Mpeg4AudioExtensionDescriptor::with_audio_specific_config(vec![0x29], &asc).unwrap();
/// let bytes = d.try_to_bytes().unwrap();
/// let read = Mpeg4AudioExtensionDescriptor::parse(&bytes).unwrap();
/// assert_eq!(read.typed_audio_specific_config(), AudioConfig::Typed(asc));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct Mpeg4AudioExtensionDescriptor {
    /// `reserved(3)` after `ASC_flag`; re-emitted verbatim, default 7.
    pub reserved: ReservedOnes<RESERVED_BITS>,
    /// `audioProfileLevelIndication` values (`num_of_loops` is 4 bits: at most
    /// 15); coded per ISO/IEC 14496-3:2009 §1.5.2.4 (external code).
    pub audio_profile_level_indications: Vec<u8>,
    /// `audioSpecificConfig()` (`ASC_size` bytes), present iff `ASC_flag == '1'`.
    ///
    /// **Deprecated:** read it through [`Self::typed_audio_specific_config`]
    /// ([`AudioConfig::Unparsed`] carries bytes that do not parse) and build
    /// with [`Self::with_audio_specific_config`]. The field is removed in the
    /// next breaking version (#5270).
    #[deprecated(
        since = "17.5.0",
        note = "read through `typed_audio_specific_config`, build with `with_audio_specific_config`; the field is removed in the next breaking version (#5270)"
    )]
    pub audio_specific_config: Option<Vec<u8>>,
    /// Bytes after the syntax, preserved verbatim.
    pub trailing: Vec<u8>,
}

impl Mpeg4AudioExtensionDescriptor {
    /// Build with the spec `reserved` fill and no trailing bytes.
    /// [`Self::with_audio_specific_config`] takes the configuration typed.
    #[must_use]
    #[expect(deprecated)]
    pub fn new(
        audio_profile_level_indications: Vec<u8>,
        audio_specific_config: Option<Vec<u8>>,
    ) -> Self {
        Self {
            reserved: RESERVED_DEFAULT,
            audio_profile_level_indications,
            audio_specific_config,
            trailing: Vec::new(),
        }
    }

    /// Build a descriptor that carries `config`, with the spec `reserved` fill
    /// and no trailing bytes.
    ///
    /// # Errors
    /// [`Error::ValueOutOfRange`] when `config` holds a value its own syntax
    /// cannot carry.
    pub fn with_audio_specific_config(
        audio_profile_level_indications: Vec<u8>,
        config: &AudioSpecificConfig,
    ) -> Result<Self> {
        let bytes = config.try_to_bytes().map_err(|_| Error::ValueOutOfRange {
            field: "audioSpecificConfig",
            reason: "holds a value its syntax cannot carry",
        })?;
        Ok(Self::new(audio_profile_level_indications, Some(bytes)))
    }

    /// The `audioSpecificConfig()`, typed. Bytes that do not parse are
    /// [`AudioConfig::Unparsed`] and never fail the descriptor.
    #[must_use]
    pub fn typed_audio_specific_config(&self) -> AudioConfig<'_> {
        let Some(bytes) = self.config_bytes().filter(|b| !b.is_empty()) else {
            return AudioConfig::Absent;
        };
        match AudioSpecificConfig::parse(bytes) {
            Ok(config) => AudioConfig::Typed(config),
            Err(error) => AudioConfig::Unparsed { bytes, error },
        }
    }

    #[expect(deprecated)]
    fn config_bytes(&self) -> Option<&[u8]> {
        self.audio_specific_config.as_deref()
    }

    fn parse_body(body: &[u8]) -> Result<Self> {
        let mut r = BitReader::new(body, "Mpeg4AudioExtensionDescriptor");
        let asc_flag = r.flag()?;
        let reserved = ReservedOnes::from_bits(u64::from(r.u8(RESERVED_READ_BITS)?));
        let n = r.bits(NUM_OF_LOOPS_BITS)?;
        let mut indications = Vec::new();
        for _ in 0..n {
            indications.push(r.u8(BITS_PER_BYTE)?);
        }
        let audio_specific_config = if asc_flag {
            let size = usize::from(r.u8(BITS_PER_BYTE)?);
            Some(r.bytes(size)?.to_vec())
        } else {
            None
        };
        let mut d = Self::new(indications, audio_specific_config);
        d.reserved = reserved;
        d.trailing = r.rest()?.to_vec();
        Ok(d)
    }

    fn write_body(&self) -> Result<Vec<u8>> {
        let mut w = BitWriter::new();
        w.flag(self.config_bytes().is_some(), "ASC_flag")?;
        w.put(self.reserved.get(), RESERVED_READ_BITS, "reserved")?;
        w.put(
            self.audio_profile_level_indications.len() as u64,
            NUM_OF_LOOPS_BITS,
            "num_of_loops",
        )?;
        w.bytes(&self.audio_profile_level_indications)?;
        if let Some(asc) = self.config_bytes() {
            w.put(asc.len() as u64, BITS_PER_BYTE, "ASC_size")?;
            w.bytes(asc)?;
        }
        w.bytes(&self.trailing)?;
        Ok(w.into_vec())
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Mpeg4AudioExtensionDescriptor {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = serializer.serialize_struct("Mpeg4AudioExtensionDescriptor", JSON_FIELDS)?;
        st.serialize_field(
            "audio_profile_level_indications",
            &self.audio_profile_level_indications,
        )?;
        st.serialize_field("audio_specific_config", &self.config_bytes())?;
        match self.typed_audio_specific_config() {
            AudioConfig::Absent => st.skip_field("typed_audio_specific_config")?,
            typed => st.serialize_field("typed_audio_specific_config", &typed)?,
        }
        st.serialize_field("trailing", &self.trailing)?;
        st.end()
    }
}

impl_h222_descriptor!(
    Mpeg4AudioExtensionDescriptor,
    TAG,
    "Mpeg4AudioExtensionDescriptor",
    "MPEG4_AUDIO_EXTENSION"
);

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn rt(b: &[u8]) -> Mpeg4AudioExtensionDescriptor {
        let d = Mpeg4AudioExtensionDescriptor::parse(b).unwrap();
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out, b);
        d
    }

    #[test]
    fn with_and_without_asc() {
        // ASC_flag=1 reserved=111 loops=2, indications 0x2F 0x30, ASC_size=2 + bytes
        let d = rt(&[TAG, 6, 0b1111_0010, 0x2F, 0x30, 2, 0x12, 0x10]);
        assert_eq!(d.audio_profile_level_indications, [0x2F, 0x30]);
        assert_eq!(d.config_bytes(), Some(&[0x12, 0x10][..]));
        // ASC_flag=0, zero loops, non-default reserved + trailing byte
        let d = rt(&[TAG, 2, 0b0000_0000, 0x55]);
        assert_eq!(d.reserved, ReservedOnes::from_bits(0));
        assert_eq!(d.trailing, [0x55]);
    }

    #[test]
    fn rejects_truncation_and_overflow() {
        assert!(matches!(
            &(Mpeg4AudioExtensionDescriptor::parse(&[TAG, 3, 0b1111_0001, 0x2F, 5])),
            Err(crate::error::Error::BufferTooShort(..))
        ));
        let d = Mpeg4AudioExtensionDescriptor::new(vec![0; 16], None);
        assert!(matches!(
            d.serialize_into(&mut [0u8; 64]),
            Err(crate::Error::FieldOverflow(..))
        ));
        let d = Mpeg4AudioExtensionDescriptor::new(vec![], Some(vec![0; 256]));
        assert!(matches!(
            &(d.serialize_into(&mut [0u8; 300])),
            Err(crate::error::Error::FieldOverflow(_))
        ));
    }

    /// The field is 3 bits wide, so a wider value is unrepresentable and
    /// cannot spill into the `num_of_loops` nibble below it.
    #[test]
    fn reserved_cannot_hold_more_than_three_bits() {
        let mut d = Mpeg4AudioExtensionDescriptor::new(vec![], None);
        d.reserved = ReservedOnes::from_bits(0xFF);
        assert_eq!(d.reserved.get(), 0x07);
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out, [TAG, 1, 0b0111_0000]);
    }

    #[test]
    fn typed_config_round_trips_and_a_bad_one_keeps_its_bytes() {
        let bytes = [TAG, 5, 0b1111_0001, 0x29, 2, 0x12, 0x10];
        let d = rt(&bytes);
        let AudioConfig::Typed(asc) = d.typed_audio_specific_config() else {
            panic!("typed")
        };
        assert_eq!(asc.effective_sampling_frequency(), Some(44_100));
        let built =
            Mpeg4AudioExtensionDescriptor::with_audio_specific_config(vec![0x29], &asc).unwrap();
        assert_eq!(built.try_to_bytes().unwrap(), bytes);
        let other = AudioSpecificConfig::parse(&[0x11, 0x90]).unwrap();
        let built =
            Mpeg4AudioExtensionDescriptor::with_audio_specific_config(vec![0x29], &other).unwrap();
        assert_ne!(built.try_to_bytes().unwrap(), bytes);

        let cut = rt(&[TAG, 3, 0b1111_0000, 1, 0x12]);
        assert!(matches!(
            cut.typed_audio_specific_config(),
            AudioConfig::Unparsed { bytes: [0x12], .. }
        ));
        let empty = rt(&[TAG, 2, 0b1111_0000, 0]);
        assert_eq!(empty.typed_audio_specific_config(), AudioConfig::Absent);
        let none = rt(&[TAG, 1, 0b0111_0000]);
        assert_eq!(none.typed_audio_specific_config(), AudioConfig::Absent);
    }

    /// Every two- and three-byte configuration that types writes its own bytes.
    #[test]
    fn a_typed_config_writes_the_bytes_it_was_read_from() {
        for head in 0..=u16::MAX {
            let [a, b] = head.to_be_bytes();
            for bytes in [&[a, b][..], &[a, b, 0xA5]] {
                let d = Mpeg4AudioExtensionDescriptor::new(vec![], Some(bytes.to_vec()));
                if let AudioConfig::Typed(asc) = d.typed_audio_specific_config() {
                    assert_eq!(asc.try_to_bytes().unwrap(), bytes);
                }
            }
        }
    }
}
