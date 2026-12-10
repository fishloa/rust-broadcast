//! The AV1 sequence header's coded size — AV1 Bitstream & Decoding Process
//! Specification 1.0.0 with Errata 1, §5.3 (OBU header), §5.5 (sequence
//! header OBU), §5.5.3 to §5.5.5 (timing, decoder model and operating
//! parameters info) and §4.10.3 (`uvlc`), transcribed in
//! `private/specs-verified/aomedia/av1/av1-02-descriptors-and-obu-syntax.md`.
//!
//! [`av1_max_frame_size`] reads `max_frame_width_minus_1` and
//! `max_frame_height_minus_1` from the first sequence header OBU of a run of
//! OBUs (an `av1C`'s `configOBUs`, or a temporal unit), so a container that
//! states no picture size can still describe the track.

use broadcast_core::bits::{BitError, BitReader};

use crate::error::{Error, Result};

/// `OBU_SEQUENCE_HEADER` (§6.2.2, Table "obu_type").
const OBU_SEQUENCE_HEADER: u64 = 1;
/// Width of `obu_type`.
const OBU_TYPE_BITS: u32 = 4;
/// Width of `seq_profile`.
const SEQ_PROFILE_BITS: u32 = 3;
/// Width of `seq_level_idx`.
const SEQ_LEVEL_IDX_BITS: u32 = 5;
/// `seq_level_idx` above which a `seq_tier` bit follows.
const SEQ_LEVEL_WITH_TIER: u64 = 7;
/// Width of `num_units_in_display_tick` / `time_scale` /
/// `num_units_in_decoding_tick`.
const U32_BITS: u32 = 32;
/// Width of `buffer_delay_length_minus_1` and the two other length fields of
/// `decoder_model_info`.
const DELAY_LENGTH_BITS: u32 = 5;
/// Width of `operating_points_cnt_minus_1`.
const OPERATING_POINTS_BITS: u32 = 5;
/// Width of `operating_point_idc`.
const OPERATING_POINT_IDC_BITS: u32 = 12;
/// Width of `initial_display_delay_minus_1`.
const INITIAL_DISPLAY_DELAY_BITS: u32 = 4;
/// Width of `frame_width_bits_minus_1` / `frame_height_bits_minus_1`.
const FRAME_SIZE_BITS_BITS: u32 = 4;
/// `uvlc` leading zeros at which the value saturates (§4.10.3).
const UVLC_MAX_LEADING_ZEROS: u32 = 32;
/// Bits of an `leb128` byte that carry the value (§4.10.5).
const LEB128_VALUE_MASK: u8 = 0x7F;
/// The continuation bit of an `leb128` byte.
const LEB128_MORE: u8 = 0x80;
/// Most bytes an `leb128` takes (§4.10.5: `i < 8`).
const LEB128_MAX_BYTES: usize = 8;
/// Bits of value per `leb128` byte.
const LEB128_BITS_PER_BYTE: u32 = 7;
/// Bytes of an OBU header (§5.3.1) and of its extension (§5.3.3).
const OBU_HEADER_LEN: usize = 1;
/// Bytes of the OBU extension header.
const OBU_EXTENSION_LEN: usize = 1;
/// `obu_extension_flag` in the OBU header byte.
const OBU_EXTENSION_FLAG: u8 = 0x04;
/// `obu_has_size_field` in the OBU header byte.
const OBU_HAS_SIZE_FIELD: u8 = 0x02;
/// Shift of `obu_type` in the OBU header byte.
const OBU_TYPE_SHIFT: u32 = 3;

/// `max_frame_width_minus_1 + 1` and `max_frame_height_minus_1 + 1` of the
/// first sequence header OBU in `obus`, or `None` when the run holds none.
/// Every OBU before it must carry `obu_has_size_field` so the next can be
/// found.
///
/// # Errors
/// [`Error::BufferTooShort`] when a header or the sequence header is cut
/// short.
pub fn av1_max_frame_size(obus: &[u8]) -> Result<Option<(u32, u32)>> {
    let mut rest = obus;
    while let Some(&header) = rest.first() {
        let obu_type = u64::from(header >> OBU_TYPE_SHIFT) & ((1 << OBU_TYPE_BITS) - 1);
        let mut at = OBU_HEADER_LEN;
        if header & OBU_EXTENSION_FLAG != 0 {
            at += OBU_EXTENSION_LEN;
        }
        let payload_len = if header & OBU_HAS_SIZE_FIELD != 0 {
            let (size, used) = leb128(rest.get(at..).unwrap_or_default())?;
            at += used;
            Some(usize::try_from(size).unwrap_or(usize::MAX))
        } else {
            None
        };
        let payload = rest.get(at..).unwrap_or_default();
        let payload = match payload_len {
            Some(len) => payload.get(..len).ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(len, payload.len(), "AV1 OBU"),
            ))?,
            None => payload,
        };
        if obu_type == OBU_SEQUENCE_HEADER {
            return sequence_header_size(payload)
                .map(Some)
                .map_err(BitError::into_error);
        }
        let Some(len) = payload_len else {
            return Ok(None);
        };
        rest = rest.get(at + len..).unwrap_or_default();
    }
    Ok(None)
}

fn leb128(bytes: &[u8]) -> Result<(u64, usize)> {
    let mut value = 0u64;
    for (index, byte) in bytes.iter().take(LEB128_MAX_BYTES).enumerate() {
        value |= u64::from(byte & LEB128_VALUE_MASK) << (index as u32 * LEB128_BITS_PER_BYTE);
        if byte & LEB128_MORE == 0 {
            return Ok((value, index + 1));
        }
    }
    Err(Error::BufferTooShort(
        broadcast_core::error::BufferTooShort::new(bytes.len() + 1, bytes.len(), "AV1 leb128"),
    ))
}

fn uvlc(r: &mut BitReader<'_>) -> core::result::Result<u64, BitError> {
    let mut leading_zeros = 0u32;
    while !r.read_bool("uvlc")? {
        leading_zeros += 1;
    }
    if leading_zeros >= UVLC_MAX_LEADING_ZEROS {
        return Ok(u64::from(u32::MAX));
    }
    let value = r.read_bits(leading_zeros, "uvlc")?;
    Ok(value + (1u64 << leading_zeros) - 1)
}

/// §5.5.1 up to `max_frame_height_minus_1`.
fn sequence_header_size(payload: &[u8]) -> core::result::Result<(u32, u32), BitError> {
    let mut r = BitReader::new(payload);
    r.read_bits(SEQ_PROFILE_BITS, "seq_profile")?;
    r.read_bool("still_picture")?;
    let reduced = r.read_bool("reduced_still_picture_header")?;
    if reduced {
        r.read_bits(SEQ_LEVEL_IDX_BITS, "seq_level_idx")?;
    } else {
        let mut buffer_delay_length = 0u32;
        let mut decoder_model_info_present = false;
        if r.read_bool("timing_info_present_flag")? {
            r.read_bits(U32_BITS, "num_units_in_display_tick")?;
            r.read_bits(U32_BITS, "time_scale")?;
            if r.read_bool("equal_picture_interval")? {
                uvlc(&mut r)?;
            }
            decoder_model_info_present = r.read_bool("decoder_model_info_present_flag")?;
            if decoder_model_info_present {
                buffer_delay_length =
                    r.read_bits(DELAY_LENGTH_BITS, "buffer_delay_length_minus_1")? as u32 + 1;
                r.read_bits(U32_BITS, "num_units_in_decoding_tick")?;
                r.read_bits(DELAY_LENGTH_BITS, "buffer_removal_time_length_minus_1")?;
                r.read_bits(DELAY_LENGTH_BITS, "frame_presentation_time_length_minus_1")?;
            }
        }
        let initial_display_delay_present = r.read_bool("initial_display_delay_present_flag")?;
        let points = r.read_bits(OPERATING_POINTS_BITS, "operating_points_cnt_minus_1")? + 1;
        for _ in 0..points {
            r.read_bits(OPERATING_POINT_IDC_BITS, "operating_point_idc")?;
            if r.read_bits(SEQ_LEVEL_IDX_BITS, "seq_level_idx")? > SEQ_LEVEL_WITH_TIER {
                r.read_bool("seq_tier")?;
            }
            if decoder_model_info_present && r.read_bool("decoder_model_present_for_this_op")? {
                r.read_bits(buffer_delay_length, "decoder_buffer_delay")?;
                r.read_bits(buffer_delay_length, "encoder_buffer_delay")?;
                r.read_bool("low_delay_mode_flag")?;
            }
            if initial_display_delay_present
                && r.read_bool("initial_display_delay_present_for_this_op")?
            {
                r.read_bits(INITIAL_DISPLAY_DELAY_BITS, "initial_display_delay_minus_1")?;
            }
        }
    }
    let width_bits = r.read_bits(FRAME_SIZE_BITS_BITS, "frame_width_bits_minus_1")? as u32 + 1;
    let height_bits = r.read_bits(FRAME_SIZE_BITS_BITS, "frame_height_bits_minus_1")? as u32 + 1;
    let width = r.read_bits(width_bits, "max_frame_width_minus_1")? + 1;
    let height = r.read_bits(height_bits, "max_frame_height_minus_1")? + 1;
    Ok((width as u32, height as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// The `configOBUs` of the `av1C` the spec authors' `testsrc.flv` opens
    /// with (980x540, `ffprobe` agrees).
    const TESTSRC_CONFIG_OBUS: [u8; 16] = [
        0x0A, 0x0E, 0x20, 0x00, 0x00, 0x24, 0xCF, 0xA7, 0x0D, 0xBF, 0xFF, 0x34, 0x04, 0x34, 0x00,
        0x80,
    ];

    #[test]
    fn the_real_sequence_header_states_its_size() {
        assert_eq!(
            av1_max_frame_size(&TESTSRC_CONFIG_OBUS).unwrap(),
            Some((980, 540))
        );
    }

    #[test]
    fn obus_before_the_sequence_header_are_skipped_and_none_is_none() {
        let mut obus = vec![0x12, 0x00];
        obus.extend_from_slice(&TESTSRC_CONFIG_OBUS);
        assert_eq!(av1_max_frame_size(&obus).unwrap(), Some((980, 540)));
        assert_eq!(av1_max_frame_size(&[0x12, 0x00]).unwrap(), None);
        assert_eq!(av1_max_frame_size(&[]).unwrap(), None);
        assert_eq!(av1_max_frame_size(&[0x10]).unwrap(), None, "no size field");
    }

    #[test]
    fn a_cut_header_is_an_error() {
        assert!(av1_max_frame_size(&TESTSRC_CONFIG_OBUS[..6]).is_err());
        assert!(av1_max_frame_size(&[0x0A, 0x80]).is_err(), "a cut leb128");
        assert!(
            av1_max_frame_size(&[0x0A, 0x05, 0x00]).is_err(),
            "a short payload"
        );
    }

    #[test]
    fn uvlc_and_reduced_still_picture_headers_read() {
        let mut r = BitReader::new(&[0b0010_1000]);
        assert_eq!(uvlc(&mut r).unwrap(), 4);
        // reduced_still_picture_header, level 0, 4-bit sizes: 16x16.
        let payload = [0x18, 0x0C, 0xFF, 0xC0];
        assert_eq!(sequence_header_size(&payload).unwrap(), (16, 16));
    }
}
