//! CTA-708.1 SetDepth variable-length command — `private/specs-verified/captions/cta-708/cta-708-1-s2022-3d-extensions.md` §3.2–§3.6 (Table 1).
//!
//! The command travels in C3 code space (`private/specs-verified/captions/cta-708/cta-708-e-s2023-errata.md`
//! §7.1.11.2): `EXT1`, a service-link code `0x91`–`0x96`, a variable-length header
//! and the `caption_disparity_data()` body. It is carried on Adjunct Service 6
//! and links to Standard Service 1–6. No spec text is reproduced here.

use alloc::vec::Vec;
use broadcast_core::bits::{BitBuf, BitReader};
use broadcast_core::traits::{Parse, Serialize};

/// Service link of a SetDepth command, Standard caption service 1–6 (§3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ServiceLink {
    /// Standard caption service 1.
    One,
    /// Standard caption service 2.
    Two,
    /// Standard caption service 3.
    Three,
    /// Standard caption service 4.
    Four,
    /// Standard caption service 5.
    Five,
    /// Standard caption service 6.
    Six,
}

impl ServiceLink {
    /// The service number, 1 to 6.
    #[must_use]
    pub const fn number(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Three => 3,
            Self::Four => 4,
            Self::Five => 5,
            Self::Six => 6,
        }
    }

    /// Label per the project's `name()` convention.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::One => "service_1",
            Self::Two => "service_2",
            Self::Three => "service_3",
            Self::Four => "service_4",
            Self::Five => "service_5",
            Self::Six => "service_6",
        }
    }
}
broadcast_core::impl_spec_display!(ServiceLink);

/// Segment type of a variable-length C3 command (CTA-708-E §7.1.11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CommandType {
    /// Beginning of command.
    Beginning,
    /// Continuation of command.
    Continuation,
    /// End of command.
    End,
    /// One-segment command.
    OneSegment,
}

impl CommandType {
    /// The 2-bit `Type` field value.
    #[must_use]
    pub const fn bits(self) -> u8 {
        match self {
            Self::Beginning => 0,
            Self::Continuation => 1,
            Self::End => 2,
            Self::OneSegment => 3,
        }
    }

    /// From the 2-bit `Type` field.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        match bits & COMMAND_TYPE_MASK {
            0 => Self::Beginning,
            1 => Self::Continuation,
            2 => Self::End,
            _ => Self::OneSegment,
        }
    }

    /// Label per the project's `name()` convention.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Beginning => "beginning",
            Self::Continuation => "continuation",
            Self::End => "end",
            Self::OneSegment => "one_segment",
        }
    }
}
broadcast_core::impl_spec_display!(CommandType);

const COMMAND_TYPE_MASK: u8 = 0x03;
const SERVICE_LINK_BASE: u8 = 0x90;
const SERVICE_LINK_LOWER: u8 = 1;
const SERVICE_LINK_UPPER: u8 = 6;
const HEADER_TYPE_SHIFT: u32 = 6;
const HEADER_TYPE_RESERVED: u8 = 0x20;
const C3_LENGTH_MASK: u8 = 0x1F;
/// Variable-length header is `EXT1`, the service-link code and one header byte.
const SET_DEPTH_HEADER_LEN: usize = 3;
const HEADER_BYTE_INDEX: usize = 2;
const CAPTION_WINDOW_ID_BITS: u32 = 3;
const RESERVED_PAIR_BITS: u32 = 2;
const RESERVED_TRIPLE_BITS: u32 = 3;
const SEGMENT_COUNT_BITS: u32 = 4;
const FRAME_COUNT_BITS: u32 = 6;
const BODY_LEN_LOWER: usize = 2;
const BODY_LEN_UPPER: usize = 27;
/// `caption_disparity_data()`'s two-byte base body.
/// Bits of the body's first byte before the reserved pair.
const FIRST_BYTE_FIELDS: u32 = 7;
const SPEC_RESERVED_PAIR: u8 = 0x03;
const SPEC_TEMPORAL_RESERVED: u8 = 0x07;
const DISPARITY_BITS: u32 = 9;
const FRAME_COUNT_MASK: u8 = 0x3F;
const SLOPE_BITS: u32 = 5;
const RESERVED_NIBBLE: u8 = 0x0F;

/// One segment of a time-varying disparity path (§3.3, inside the loop).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DisparitySegment {
    /// `frame_count`: 6-bit count of 1001/30 ms increments before the change.
    pub frame_count: u8,
    /// `segment_slope_change`: signed 5-bit change in slope.
    pub slope_change: i8,
}

impl DisparitySegment {
    /// Build a segment, refusing values outside its 6-bit / 5-bit ranges.
    pub const fn new(frame_count: u8, slope_change: i8) -> Result<Self, crate::Error> {
        if frame_count > FRAME_COUNT_MASK
            || slope_change < SLOPE_LOWER
            || slope_change > SLOPE_UPPER
        {
            return Err(crate::Error::InvalidSetDepth {
                reason: "disparity segment field out of range",
            });
        }
        Ok(Self {
            frame_count,
            slope_change,
        })
    }
}

const SLOPE_LOWER: i8 = -16;
const SLOPE_UPPER: i8 = 15;

/// The `caption_disparity_data()` body of a SetDepth command (§3.3, Table 1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CaptionDisparityData {
    /// `all_windows`: the disparity applies to every caption window.
    pub all_windows: bool,
    /// `caption_window_id`, meaningful only when `all_windows` is false.
    pub caption_window_id: u8,
    /// `starting_disparity`, in 1920-unit horizontal resolution.
    pub starting_disparity: i16,
    /// The time-varying path, present exactly when `temporal_extension_flag` is set.
    pub temporal: Option<Temporal>,
}

/// The time-varying half of `caption_disparity_data()` (§3.3, Table 1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Temporal {
    /// `alternate_disparity`, for decoders without time-varying rendering.
    pub alternate: i16,
    /// The path segments, 1 to 15 of them.
    pub segments: Vec<DisparitySegment>,
}

impl Temporal {
    /// Build a time-varying path.
    #[must_use]
    pub const fn new(alternate: i16, segments: Vec<DisparitySegment>) -> Self {
        Self {
            alternate,
            segments,
        }
    }
}

impl CaptionDisparityData {
    /// Build a fixed-disparity body (no temporal extension).
    #[must_use]
    pub const fn fixed(all_windows: bool, caption_window_id: u8, disparity: i16) -> Self {
        Self {
            all_windows,
            caption_window_id,
            starting_disparity: disparity,
            temporal: None,
        }
    }

    /// Add a time-varying disparity path. An empty or over-long `segments` is
    /// refused at serialization (the spec requires 1 to 15 segments).
    #[must_use]
    pub fn with_temporal(
        mut self,
        alternate_disparity: i16,
        segments: Vec<DisparitySegment>,
    ) -> Self {
        self.temporal = Some(Temporal::new(alternate_disparity, segments));
        self
    }

    /// Serialized length in bytes, including the odd-segment nibble.
    #[must_use]
    pub fn serialized_len(&self) -> usize {
        let mut bits = FIRST_BYTE_FIELDS as usize + DISPARITY_BITS as usize;
        if let Some(temporal) = &self.temporal {
            bits += (DISPARITY_BITS + SLOPE_BITS) as usize;
            bits += temporal.segments.len() * SEGMENT_FIELD_BITS as usize;
            if temporal.segments.len() % SEGMENT_PAIR == 1 {
                bits += RESERVED_NIBBLE_BITS as usize;
            }
        }
        bits.div_ceil(u8::BITS as usize)
    }
}

const CAPTION_WINDOW_ID_MASK: u8 = 0x07;
const SEGMENT_FIELD_BITS: u32 = 12;
const SEGMENT_PAIR: usize = 2;
const SEGMENT_PAIR_U8: u8 = 2;
const RESERVED_NIBBLE_BITS: u32 = 4;

/// A complete SetDepth command, including its three-byte C3 header (§3.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SetDepth {
    /// Standard caption service this command is linked to (`SL`).
    pub service_link: ServiceLink,
    /// Variable-length command type (`Type`, CTA-708-E §7.1.11.2).
    pub command_type: CommandType,
    /// The decoded `caption_disparity_data()` body.
    pub data: CaptionDisparityData,
}

fn signed(reader: &mut BitReader<'_>, bits: u32, what: &'static str) -> Result<i64, crate::Error> {
    let raw = reader
        .read_bits(bits, what)
        .map_err(BitError::into_error::<crate::Error>)?;
    let sign_bit = 1u64 << (bits - 1);
    Ok(if raw & sign_bit == 0 {
        raw as i64
    } else {
        (raw | !((1u64 << bits) - 1)) as i64
    })
}

impl<'a> Parse<'a> for SetDepth {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self, crate::Error> {
        let raw = bytes;
        if raw.len() < SET_DEPTH_HEADER_LEN {
            return Err(crate::Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    SET_DEPTH_HEADER_LEN,
                    raw.len(),
                    "SetDepth header",
                ),
            ));
        }
        if raw[0] != C0_EXT1 {
            return Err(crate::Error::InvalidSetDepth {
                reason: "SetDepth requires the EXT1 prefix",
            });
        }
        let link = raw[1];
        if !(SERVICE_LINK_BASE + SERVICE_LINK_LOWER..=SERVICE_LINK_BASE + SERVICE_LINK_UPPER)
            .contains(&link)
        {
            return Err(crate::Error::InvalidSetDepth {
                reason: "SetDepth service link is outside 0x91..=0x96",
            });
        }
        let service_link = match link - SERVICE_LINK_BASE {
            1 => ServiceLink::One,
            2 => ServiceLink::Two,
            3 => ServiceLink::Three,
            4 => ServiceLink::Four,
            5 => ServiceLink::Five,
            _ => ServiceLink::Six,
        };
        let header = raw[HEADER_BYTE_INDEX];
        if header & HEADER_TYPE_RESERVED != 0 {
            return Err(crate::Error::InvalidSetDepth {
                reason: "SetDepth variable-length header bit 5 is not zero",
            });
        }
        let command_type = CommandType::from_bits(header >> HEADER_TYPE_SHIFT);
        let length = (header & C3_LENGTH_MASK) as usize;
        if !(BODY_LEN_LOWER..=BODY_LEN_UPPER).contains(&length) {
            return Err(crate::Error::InvalidSetDepth {
                reason: "SetDepth body length is outside 2..=27",
            });
        }
        if command_type != CommandType::OneSegment {
            return Err(crate::Error::InvalidSetDepth {
                reason: "SetDepth requires a one-segment command",
            });
        }
        let body = raw
            .get(SET_DEPTH_HEADER_LEN..SET_DEPTH_HEADER_LEN + length)
            .ok_or(crate::Error::InvalidSetDepth {
                reason: "SetDepth body is truncated",
            })?;
        let data = parse_body(body)?;
        Ok(Self {
            service_link,
            command_type,
            data,
        })
    }
}

const C0_EXT1: u8 = 0x10;
use broadcast_core::bits::BitError;

fn parse_body(body: &[u8]) -> Result<CaptionDisparityData, crate::Error> {
    let mut reader = BitReader::new(body);
    let all_windows = reader
        .read_bool("all_windows")
        .map_err(BitError::into_error::<crate::Error>)?;
    let caption_window_id = reader
        .read_bits(CAPTION_WINDOW_ID_BITS, "caption_window_id")
        .map_err(BitError::into_error::<crate::Error>)? as u8;
    let temporal_extension = reader
        .read_bool("temporal_extension_flag")
        .map_err(BitError::into_error::<crate::Error>)?;
    let reserved = reader
        .read_bits(RESERVED_PAIR_BITS, "reserved")
        .map_err(BitError::into_error::<crate::Error>)? as u8;
    if reserved != SPEC_RESERVED_PAIR {
        return Err(crate::Error::InvalidSetDepth {
            reason: "SetDepth reserved bits after temporal_extension_flag are not 11",
        });
    }
    let starting_disparity = signed(&mut reader, DISPARITY_BITS, "starting_disparity")? as i16;
    let mut temporal = None;
    if temporal_extension {
        let alternate = signed(&mut reader, DISPARITY_BITS, "alternate_disparity")? as i16;
        let reserved = reader
            .read_bits(RESERVED_TRIPLE_BITS, "reserved")
            .map_err(BitError::into_error::<crate::Error>)? as u8;
        if reserved != SPEC_TEMPORAL_RESERVED {
            return Err(crate::Error::InvalidSetDepth {
                reason: "SetDepth reserved bits after alternate_disparity are not 111",
            });
        }
        let mut segments = Vec::new();
        let segment_count = reader
            .read_bits(SEGMENT_COUNT_BITS, "segment_count")
            .map_err(BitError::into_error::<crate::Error>)? as u8;
        if segment_count == 0 {
            return Err(crate::Error::InvalidSetDepth {
                reason: "SetDepth segment_count is outside 1..=15",
            });
        }
        for _ in 0..segment_count {
            let frame_count = reader
                .read_bits(FRAME_COUNT_BITS, "frame_count")
                .map_err(BitError::into_error::<crate::Error>)? as u8;
            let reserved = reader
                .read_bool("reserved")
                .map_err(BitError::into_error::<crate::Error>)?;
            if !reserved {
                return Err(crate::Error::InvalidSetDepth {
                    reason: "SetDepth segment reserved bit is not 1",
                });
            }
            let slope_change = signed(&mut reader, SLOPE_BITS, "segment_slope_change")? as i8;
            segments.push(DisparitySegment::new(frame_count, slope_change)?);
        }
        if segment_count % SEGMENT_PAIR_U8 == 1 {
            let reserved = reader
                .read_bits(RESERVED_NIBBLE_BITS, "reserved")
                .map_err(BitError::into_error::<crate::Error>)? as u8;
            if reserved != RESERVED_NIBBLE {
                return Err(crate::Error::InvalidSetDepth {
                    reason: "SetDepth trailing nibble is not 1111",
                });
            }
        }
        temporal = Some(Temporal::new(alternate, segments));
    }
    if reader.bits_read() != body.len() * u8::BITS as usize {
        return Err(crate::Error::InvalidSetDepth {
            reason: "SetDepth body has trailing bits",
        });
    }
    Ok(CaptionDisparityData {
        all_windows,
        caption_window_id,
        starting_disparity,
        temporal,
    })
}

impl SetDepth {
    /// Build a one-segment SetDepth command for the linked standard service.
    /// Multi-segment commands cannot be parsed or serialized as one body.
    pub fn new(
        service_link: ServiceLink,
        command_type: CommandType,
        data: CaptionDisparityData,
    ) -> Result<Self, crate::Error> {
        if !matches!(command_type, CommandType::OneSegment) {
            return Err(crate::Error::InvalidSetDepth {
                reason: "SetDepth requires a one-segment command",
            });
        }
        Ok(Self {
            service_link,
            command_type,
            data,
        })
    }
}

impl Serialize for SetDepth {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        SET_DEPTH_HEADER_LEN + self.data.serialized_len()
    }

    fn serialize_into(&self, out: &mut [u8]) -> Result<usize, crate::Error> {
        if !matches!(self.command_type, CommandType::OneSegment) {
            return Err(crate::Error::InvalidSetDepth {
                reason: "SetDepth requires a one-segment command",
            });
        }
        let len = self.serialized_len();
        if out.len() < len {
            return Err(crate::Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(len, out.len(), "SetDepth"),
            ));
        }
        out[0] = C0_EXT1;
        out[1] = SERVICE_LINK_BASE + self.service_link.number();
        out[HEADER_BYTE_INDEX] = (self.command_type.bits() << HEADER_TYPE_SHIFT)
            | broadcast_core::len::fit_mask(
                broadcast_core::len::fit_u8(self.data.serialized_len(), "SetDepth length")?,
                C3_LENGTH_MASK,
                "SetDepth length",
            )?;
        let mut writer = BitBuf::new();
        let data = &self.data;
        writer
            .write_bool(data.all_windows, "all_windows")
            .map_err(BitError::into_error::<crate::Error>)?;
        writer
            .write_bits(
                u64::from(broadcast_core::len::fit_mask(
                    data.caption_window_id,
                    CAPTION_WINDOW_ID_MASK,
                    "caption_window_id",
                )?),
                CAPTION_WINDOW_ID_BITS,
                "caption_window_id",
            )
            .map_err(BitError::into_error::<crate::Error>)?;
        writer
            .write_bool(data.temporal.is_some(), "temporal_extension_flag")
            .map_err(BitError::into_error::<crate::Error>)?;
        writer
            .write_bits(
                u64::from(SPEC_RESERVED_PAIR),
                RESERVED_PAIR_BITS,
                "reserved",
            )
            .map_err(BitError::into_error::<crate::Error>)?;
        write_signed(
            &mut writer,
            i64::from(data.starting_disparity),
            DISPARITY_BITS,
            "starting_disparity",
        )?;
        if data.temporal.is_some() {
            let temporal = data
                .temporal
                .as_ref()
                .ok_or(crate::Error::InvalidSetDepth {
                    reason: "SetDepth temporal extension is missing",
                })?;
            write_signed(
                &mut writer,
                i64::from(temporal.alternate),
                DISPARITY_BITS,
                "alternate_disparity",
            )?;
            writer
                .write_bits(
                    u64::from(SPEC_TEMPORAL_RESERVED),
                    RESERVED_TRIPLE_BITS,
                    "reserved",
                )
                .map_err(BitError::into_error::<crate::Error>)?;
            if !(SEGMENT_COUNT_LOWER..=SEGMENT_COUNT_UPPER).contains(&temporal.segments.len()) {
                return Err(crate::Error::InvalidSetDepth {
                    reason: "SetDepth segment_count is outside 1..=15",
                });
            }
            writer
                .write_bits(
                    temporal.segments.len() as u64,
                    SEGMENT_COUNT_BITS,
                    "segment_count",
                )
                .map_err(BitError::into_error::<crate::Error>)?;
            for segment in &temporal.segments {
                writer
                    .write_bits(
                        u64::from(broadcast_core::len::fit_mask(
                            segment.frame_count,
                            FRAME_COUNT_MASK,
                            "frame_count",
                        )?),
                        FRAME_COUNT_BITS,
                        "frame_count",
                    )
                    .map_err(BitError::into_error::<crate::Error>)?;
                writer
                    .write_bool(true, "reserved")
                    .map_err(BitError::into_error::<crate::Error>)?;
                write_signed(
                    &mut writer,
                    i64::from(segment.slope_change),
                    SLOPE_BITS,
                    "segment_slope_change",
                )?;
            }
            if temporal.segments.len() % SEGMENT_PAIR == 1 {
                writer
                    .write_bits(u64::from(RESERVED_NIBBLE), RESERVED_NIBBLE_BITS, "reserved")
                    .map_err(BitError::into_error::<crate::Error>)?;
            }
        }
        writer.align_to_byte();
        let bytes = writer.as_bytes();
        if bytes.len() != data.serialized_len() {
            return Err(crate::Error::InvalidSetDepth {
                reason: "SetDepth bit layout does not fill its computed length",
            });
        }
        out[SET_DEPTH_HEADER_LEN..SET_DEPTH_HEADER_LEN + bytes.len()].copy_from_slice(bytes);
        Ok(len)
    }
}

const SEGMENT_COUNT_LOWER: usize = 1;
const SEGMENT_COUNT_UPPER: usize = 15;

fn write_signed(
    writer: &mut BitBuf,
    value: i64,
    bits: u32,
    what: &'static str,
) -> Result<(), crate::Error> {
    let mask = (1u64 << bits) - 1;
    if value < -(1i64 << (bits - 1)) || value > ((1i64 << (bits - 1)) - 1) {
        return Err(crate::Error::InvalidSetDepth {
            reason: "SetDepth signed field is outside its range",
        });
    }
    writer
        .write_bits((value as u64) & mask, bits, what)
        .map_err(BitError::into_error::<crate::Error>)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn fixed_bytes() -> Vec<u8> {
        // Service 2, all windows, no temporal extension, starting disparity -16.
        vec![C0_EXT1, SERVICE_LINK_BASE + 2, 0xC2, 0x87, 0xF0]
    }

    #[test]
    fn fixed_round_trip() {
        let command = SetDepth::parse(&fixed_bytes()).unwrap();
        assert_eq!(command.service_link, ServiceLink::Two);
        assert_eq!(command.command_type, CommandType::OneSegment);
        assert!(command.data.all_windows);
        assert_eq!(command.data.starting_disparity, -16);
        assert!(command.data.temporal.is_none());

        assert_eq!(command.try_to_bytes().unwrap(), fixed_bytes());
    }

    #[test]
    fn spec_temporal_example_round_trip() {
        let data = CaptionDisparityData {
            all_windows: false,
            caption_window_id: 2,
            starting_disparity: 0,
            temporal: Some(Temporal::new(
                -16,
                vec![
                    DisparitySegment::new(2, -7).unwrap(),
                    DisparitySegment::new(10, -9).unwrap(),
                    DisparitySegment::new(8, 9).unwrap(),
                    DisparitySegment::new(10, 7).unwrap(),
                ],
            )),
        };
        let command = SetDepth {
            service_link: ServiceLink::Three,
            command_type: CommandType::OneSegment,
            data,
        };
        let bytes = command.try_to_bytes().unwrap();
        assert_eq!(
            bytes,
            [
                0x10, 0x93, 0xCA, 0x2E, 0x00, 0xF8, 0x74, 0x0B, 0x92, 0xB7, 0x22, 0x92, 0xA7,
            ]
        );
        let back = SetDepth::parse(&bytes).unwrap();
        assert_eq!(back, command);
        assert_eq!(back.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn odd_segment_count_has_the_reserved_nibble() {
        let data = CaptionDisparityData {
            all_windows: true,
            caption_window_id: 0,
            starting_disparity: 1,
            temporal: Some(Temporal::new(
                -1,
                alloc::vec![DisparitySegment::new(63, 15).unwrap()],
            )),
        };
        let command = SetDepth {
            service_link: ServiceLink::Six,
            command_type: CommandType::OneSegment,
            data,
        };
        let bytes = command.try_to_bytes().unwrap();
        assert_eq!(bytes[2] & C3_LENGTH_MASK, 6);
        assert_eq!(SetDepth::parse(&bytes).unwrap(), command);
    }

    #[test]
    fn reserved_bits_and_bad_header_are_refused() {
        let mut bytes = fixed_bytes();
        bytes[3] &= !0x03;
        assert!(SetDepth::parse(&bytes).is_err());
        bytes = fixed_bytes();
        bytes[2] |= HEADER_TYPE_RESERVED;
        assert!(SetDepth::parse(&bytes).is_err());
        bytes = fixed_bytes();
        bytes[1] = 0x97;
        assert!(SetDepth::parse(&bytes).is_err());
        assert!(SetDepth::parse(&fixed_bytes()[..2]).is_err());
    }

    #[test]
    fn labels_match_the_wire_values() {
        assert_eq!(ServiceLink::One.name(), "service_1");
        assert_eq!(ServiceLink::Six.name(), "service_6");
        assert_eq!(CommandType::from_bits(2), CommandType::End);
        assert_eq!(CommandType::End.name(), "end");
        assert_eq!(CommandType::OneSegment.bits(), 3);
    }
}

#[cfg(test)]
mod consistency_tests {
    use super::*;

    #[test]
    fn fixed_data_has_no_temporal_state() {
        let data = CaptionDisparityData::fixed(true, 0, 5);
        assert!(data.temporal.is_none());
        let temporal = data.with_temporal(-3, alloc::vec![DisparitySegment::new(1, 1).unwrap()]);
        assert_eq!(temporal.temporal.as_ref().unwrap().alternate, -3);
    }
}

#[cfg(test)]
mod command_type_tests {
    use super::*;

    #[test]
    fn multi_segment_command_cannot_be_built_or_written() {
        let command = SetDepth::new(
            ServiceLink::One,
            CommandType::Beginning,
            CaptionDisparityData::fixed(true, 0, 0),
        );
        assert!(command.is_err());

        let mut command = SetDepth::parse(&[0x10, 0x92, 0xC2, 0x87, 0xF0]).unwrap();
        command.command_type = CommandType::Beginning;
        assert!(command.try_to_bytes().is_err());
    }
}

#[cfg(test)]
mod byte_pin_tests {
    use super::*;

    #[test]
    fn fixed_disparity_bytes_are_pinned() {
        let command = SetDepth::parse(&[0x10, 0x92, 0xC2, 0x87, 0xF0]).unwrap();
        assert!(command.data.all_windows);
        assert_eq!(command.data.starting_disparity, -16);
        assert_eq!(command.data.temporal, None);
        assert_eq!(
            command.try_to_bytes().unwrap(),
            [0x10, 0x92, 0xC2, 0x87, 0xF0]
        );
    }
}
