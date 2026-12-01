//! AVC parameter set stream — ISO/IEC 14496-15:2017 §5.4.3.
//!
//! A parameter set stream carries the SPS/PPS of a video track in a track of
//! its own: the `avcp` sample entry (§5.4.3.1), whose `avcC` record holds no
//! parameter sets, the parameter set sample (§5.4.3.2), and the `avcp` track
//! reference from the video track (§5.4.3.3, see [`crate::track_reference`]).
//!
//! These types parse and serialize the wire structures losslessly; the media
//! IR above this crate has no track kind for a parameter set stream, so its
//! demuxer reports the track as an unsupported sample entry.
//!
//! Spec input: `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2017-avc-hevc-config.md`.

use crate::error::{Error, Result};
use crate::nalu_types::{AvcNalUnit, VALID_LENGTH_SIZES};
use crate::sample_entries::AVCSampleEntry;
use alloc::vec::Vec;
use broadcast_core::Serialize;
use broadcast_core::error::{BufferTooShort, InvalidValue};
use broadcast_core::len::{fit_bits, need_in, need_out};

/// Sample entry four-CC of an AVC parameter set stream (§5.4.3.1).
pub const AVCP_SAMPLE_ENTRY: [u8; 4] = *b"avcp";

/// `AVCParameterSampleEntry` (`avcp`) — ISO/IEC 14496-15:2017 §5.4.3.1: a
/// `VisualSampleEntry` and an `AVCConfigurationBox` whose record shall declare
/// no SPS and no PPS.
///
/// Parsing accepts a record that does carry parameter sets, like every other
/// config record here; [`Self::declares_no_parameter_sets`] reports whether the
/// rule holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct AVCParameterSampleEntry {
    /// The sample entry: `codec_type` is [`AVCP_SAMPLE_ENTRY`].
    pub entry: AVCSampleEntry,
}

impl AVCParameterSampleEntry {
    /// Parse an `avcp` sample entry from its whole box bytes (header included).
    pub fn bare_parse(bytes: &[u8]) -> Result<Self> {
        let entry = AVCSampleEntry::bare_parse(bytes)?;
        if entry.codec_type != AVCP_SAMPLE_ENTRY {
            return Err(Error::InvalidValue(InvalidValue {
                field: "sample entry type",
                value: u64::from(u32::from_be_bytes(entry.codec_type)),
                reason: "an AVCParameterSampleEntry is an 'avcp' entry (ISO/IEC 14496-15:2017 §5.4.3.1)",
            }));
        }
        Ok(Self { entry })
    }

    /// Whether the record holds no SPS and no PPS, as §5.4.3.1 requires.
    pub fn declares_no_parameter_sets(&self) -> bool {
        let record = &self.entry.config.config;
        record.sps.is_empty() && record.pps.is_empty()
    }
}

impl Serialize for AVCParameterSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.entry.serialized_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.entry.serialize_into(buf)
    }
}

/// `AVCParameterSample` — ISO/IEC 14496-15:2017 §5.4.3.2: the NAL units of one
/// parameter set sample, each behind a `NALUnitLength` field of
/// `lengthSizeMinusOne + 1` bytes.
///
/// The length size comes from the track's `AVCDecoderConfigurationRecord`, so
/// parsing takes it as an argument ([`Self::parse_with`]); serializing uses the
/// value the sample was parsed with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct AVCParameterSample {
    /// `AVCDecoderConfigurationRecord.lengthSizeMinusOne` (0, 1 or 3).
    pub length_size_minus_one: u8,
    /// The NAL units (parameter sets, or declarative SEI), in sample order.
    pub nal_units: Vec<AvcNalUnit>,
}

impl AVCParameterSample {
    /// Parse a sample of `sample_size` bytes (the whole slice) whose NAL
    /// length fields are `length_size_minus_one + 1` bytes wide.
    pub fn parse_with(bytes: &[u8], length_size_minus_one: u8) -> Result<Self> {
        if !VALID_LENGTH_SIZES.contains(&length_size_minus_one) {
            return Err(Error::InvalidValue(InvalidValue {
                field: "lengthSizeMinusOne",
                value: u64::from(length_size_minus_one),
                reason: "must be 0, 1, or 3 (ISO/IEC 14496-15:2017 §5.3.3.1.3)",
            }));
        }
        let width = usize::from(length_size_minus_one) + 1;
        let mut nal_units = Vec::new();
        let mut off = 0usize;
        while off < bytes.len() {
            let prefix_end = off + width;
            need_in(bytes, prefix_end, "NAL length prefix")?;
            let mut len = 0usize;
            for &byte in &bytes[off..prefix_end] {
                len = (len << u8::BITS as usize) | usize::from(byte);
            }
            let end = prefix_end
                .checked_add(len)
                .ok_or(Error::BufferTooShort(BufferTooShort {
                    need: usize::MAX,
                    have: bytes.len(),
                    what: "NAL length prefix overflows the buffer offset",
                }))?;
            need_in(bytes, end, "NAL payload")?;
            nal_units.push(AvcNalUnit(bytes[prefix_end..end].to_vec()));
            off = end;
        }
        Ok(Self {
            length_size_minus_one,
            nal_units,
        })
    }

    fn length_field_len(&self) -> usize {
        usize::from(self.length_size_minus_one) + 1
    }
}

impl Serialize for AVCParameterSample {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.nal_units
            .iter()
            .map(|n| self.length_field_len() + n.0.len())
            .sum()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        if !VALID_LENGTH_SIZES.contains(&self.length_size_minus_one) {
            return Err(Error::InvalidValue(InvalidValue {
                field: "lengthSizeMinusOne",
                value: u64::from(self.length_size_minus_one),
                reason: "must be 0, 1, or 3 (ISO/IEC 14496-15:2017 §5.3.3.1.3)",
            }));
        }
        let need = self.serialized_len();
        need_out(buf, need, "AVCParameterSample")?;
        let width = self.length_field_len();
        let bits = u8::BITS * (u32::from(self.length_size_minus_one) + 1);
        let mut cursor = 0usize;
        for nal in &self.nal_units {
            let len = fit_bits(nal.0.len() as u64, bits, "NALUnitLength")?;
            buf[cursor..cursor + width]
                .copy_from_slice(&len.to_be_bytes()[core::mem::size_of::<u64>() - width..]);
            cursor += width;
            buf[cursor..cursor + nal.0.len()].copy_from_slice(&nal.0);
            cursor += nal.0.len();
        }
        Ok(cursor)
    }
}
