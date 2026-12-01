//! AFD and bar data: the shared `afd_data()` / `bar_data()` structures carried
//! by H.264/H.265 T.35 SEI payloads and by MPEG-2 picture `user_data()`
//! (ETSI TS 101 154 Annex B, SMPTE ST 2016-1).
//!
//! The same structures arrive by three routes — a registered-ITU-T-T.35 SEI
//! message (`afd_from_t35_payload`, `bar_data_from_t35_payload`) and the
//! MPEG-2 `DVB1_data()` body after a `'GA94'` identifier
//! (`bar_data_from_ga94_payload`) — and decode through one parser each, so a
//! codec path can never read a different AFD than another.

use crate::facts::{ActiveFormatDescription, BarData};
use broadcast_core::wire::Reader;

/// `user_identifier` of `afd_data()` (TS 101 154 Table B.1).
pub const DTG1_USER_IDENTIFIER: u32 = 0x4454_4731;
/// `user_identifier` of `DVB1_data()` / `bar_data()` (TS 101 154 Table B.1).
pub const GA94_USER_IDENTIFIER: u32 = 0x4741_3934;
/// `itu_t_t35_country_code` of the USA (T.35, TS 101 154 Table B.1).
pub const ITU_T_T35_COUNTRY_CODE_USA: u8 = 0xB5;
/// `itu_t_t35_provider_code` of ATSC (TS 101 154 Table B.1).
pub const ATSC_T35_PROVIDER_CODE: u16 = 0x0031;
/// `user_data_type_code` of `bar_data()` (TS 101 154 Table B.4).
pub const BAR_DATA_USER_DATA_TYPE_CODE: u8 = 0x06;
/// SEI `payload_type` of `user_data_registered_itu_t_t35` (ITU-T H.264
/// §7.3.2.3.1 / H.265 §7.3.5).
pub const SEI_PAYLOAD_TYPE_USER_DATA_REGISTERED_ITU_T_T35: u32 = 4;
/// `afd_data()` `active_format_flag` (bit 6 of the first payload byte, TS 101
/// 154 Table B.2).
pub const AFD_ACTIVE_FORMAT_FLAG_BIT: u8 = 0x40;
/// `afd_data()` `active_format` mask (low nibble of the second payload byte).
pub const AFD_CODE_MASK: u8 = 0x0F;
/// Bytes of a T.35 header (country 1 + provider 2 + `user_identifier` 4).
pub const T35_HEADER_LEN: usize = 7;
/// Bytes of a `user_identifier`.
pub const USER_IDENTIFIER_LEN: usize = 4;
/// A bar value is a 14-bit line / pixel number (TS 101 154 Table B.7:
/// `marker_bits` `'11'` then `u(14)`).
const BAR_VALUE_MASK: u16 = 0x3FFF;
/// Offset of `itu_t_t35_provider_code` in a T.35 header.
const T35_PROVIDER_CODE_OFFSET: usize = 1;
/// Offset of `user_identifier` in a T.35 header.
const T35_USER_IDENTIFIER_OFFSET: usize = T35_HEADER_LEN - USER_IDENTIFIER_LEN;
/// Bytes of an `afd_data()` body: `active_format_flag` then `active_format`.
const AFD_MESSAGE_LEN: usize = 2;
/// Bytes of `bar_data()` before the optional bar offsets: the bar flags byte
/// plus the `user_data_type_code`.
const BAR_DATA_FLAGS_LEN: usize = 2;
/// `bar_data()` `top_bar_flag` (bit 7 of the flags byte).
const BAR_TOP_FLAG_BIT: u8 = 0x80;
/// `bar_data()` `bottom_bar_flag` (bit 6).
const BAR_BOTTOM_FLAG_BIT: u8 = 0x40;
/// `bar_data()` `left_bar_flag` (bit 5).
const BAR_LEFT_FLAG_BIT: u8 = 0x20;
/// `bar_data()` `right_bar_flag` (bit 4).
const BAR_RIGHT_FLAG_BIT: u8 = 0x10;

/// AFD signal carried by an `afd_data()` message: either no active format
/// (`active_format_flag == 0`) or a concrete format code.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AfdSignal {
    /// The message is present with `active_format_flag == 0`.
    NoFormat,
    /// The message is present with an `active_format` code.
    Format(ActiveFormatDescription),
}

impl AfdSignal {
    /// Label of the signal kind.
    pub fn name(&self) -> &'static str {
        match self {
            Self::NoFormat => "no_format",
            Self::Format(_) => "format",
        }
    }
}

broadcast_core::impl_spec_display!(AfdSignal);

/// Parsed picture-level user data from one access unit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PictureUserData {
    afd: Option<AfdSignal>,
    bar_data: Option<BarData>,
}

impl PictureUserData {
    /// Build from the AFD signal and bar data one picture carried (either may
    /// be absent).
    pub fn new(afd: Option<AfdSignal>, bar_data: Option<BarData>) -> Self {
        Self { afd, bar_data }
    }

    /// The AFD signal this picture signalled, if any.
    pub fn afd(&self) -> Option<&AfdSignal> {
        self.afd.as_ref()
    }

    /// The bar data this picture signalled, if any.
    pub fn bar_data(&self) -> Option<&BarData> {
        self.bar_data.as_ref()
    }
}

/// Parse an `afd_data()` structure from a T.35 payload (starting at the
/// country code). Returns `Some(AfdSignal::NoFormat)` when an AFD message is
/// present with `active_format_flag == 0`, `Some(AfdSignal::Format(afd))`
/// when present with the flag set, and `None` when the payload is not a DTG1
/// AFD message or is too short.
pub fn afd_from_t35_payload(payload: &[u8]) -> Option<AfdSignal> {
    if payload.len() < T35_HEADER_LEN {
        return None;
    }
    if payload[0] != ITU_T_T35_COUNTRY_CODE_USA {
        return None;
    }
    let provider = Reader::at(payload, T35_PROVIDER_CODE_OFFSET)
        .u16("T.35 header")
        .ok()?;
    if provider != ATSC_T35_PROVIDER_CODE {
        return None;
    }
    let user_id = Reader::at(payload, T35_USER_IDENTIFIER_OFFSET)
        .u32("T.35 header")
        .ok()?;
    if user_id != DTG1_USER_IDENTIFIER {
        return None;
    }
    let rest = &payload[T35_HEADER_LEN..];
    if rest.is_empty() {
        return None;
    }
    let active_format_flag = rest[0] & AFD_ACTIVE_FORMAT_FLAG_BIT != 0;
    if !active_format_flag {
        return Some(AfdSignal::NoFormat);
    }
    if rest.len() < AFD_MESSAGE_LEN {
        return None;
    }
    Some(AfdSignal::Format(ActiveFormatDescription::from_code(
        rest[1] & AFD_CODE_MASK,
    )))
}

/// Parse a `bar_data()` structure from a T.35 payload. Returns `Some` when a
/// GA94 bar-data message is present and at least one bar flag is set (with
/// enough bytes for the signalled fields); `None` otherwise.
pub fn bar_data_from_t35_payload(payload: &[u8]) -> Option<BarData> {
    if payload.len() < T35_HEADER_LEN + BAR_DATA_FLAGS_LEN {
        return None;
    }
    if payload[0] != ITU_T_T35_COUNTRY_CODE_USA {
        return None;
    }
    let provider = Reader::at(payload, T35_PROVIDER_CODE_OFFSET)
        .u16("T.35 header")
        .ok()?;
    if provider != ATSC_T35_PROVIDER_CODE {
        return None;
    }
    // Metadata form (`0xB5 00 31` + `user_identifier` + `user_data_type_code`)
    // and the MPEG-2 `DVB1_data()` body that follows the `user_identifier`
    // directly (`user_data_type_code` + `bar_data()`), one decoder.
    bar_data_from_ga94_payload(&payload[T35_HEADER_LEN - USER_IDENTIFIER_LEN..])
}

/// Parse a `bar_data()` structure from the bytes after the `user_identifier`:
/// `user_data_type_code` (`0x06`) + `bar_data()` (TS 101 154 Table B.3/B.4/
/// B.7), optionally preceded by the `GA94` `user_identifier`. `Some` when a
/// GA94 bar-data message is present and at least one bar flag is set (with
/// enough bytes for the signalled fields); `None` otherwise.
pub fn bar_data_from_ga94_payload(payload: &[u8]) -> Option<BarData> {
    // Both the H.264/HEVC SEI metadata form (`user_identifier` +
    // `user_data_type_code` + `bar_data()`) and the MPEG-2 `DVB1_data()`
    // tail alone (`user_data_type_code` + `bar_data()`) decode here.
    let tail = payload.strip_prefix(b"GA94").unwrap_or(payload);
    let (&type_code, rest) = tail.split_first()?;
    if type_code != BAR_DATA_USER_DATA_TYPE_CODE {
        return None;
    }
    let (&flags, payload) = rest.split_first()?;
    let top = flags & BAR_TOP_FLAG_BIT != 0;
    let bottom = flags & BAR_BOTTOM_FLAG_BIT != 0;
    let left = flags & BAR_LEFT_FLAG_BIT != 0;
    let right = flags & BAR_RIGHT_FLAG_BIT != 0;
    if !top && !bottom && !left && !right {
        return Some(BarData::new(None, None, None, None));
    }
    let mut pos = 0usize;
    let value = |pos: &mut usize| -> Option<u16> {
        let end = pos.checked_add(core::mem::size_of::<u16>())?;
        let field: [u8; core::mem::size_of::<u16>()] = payload.get(*pos..end)?.try_into().ok()?;
        *pos = end;
        Some(u16::from_be_bytes(field) & BAR_VALUE_MASK)
    };
    let mut top_bar_end_line = None;
    let mut bottom_bar_start_line = None;
    let mut left_bar_end_pixel = None;
    let mut right_bar_start_pixel = None;
    if top {
        top_bar_end_line = Some(value(&mut pos)?);
    }
    if bottom {
        bottom_bar_start_line = Some(value(&mut pos)?);
    }
    if left {
        left_bar_end_pixel = Some(value(&mut pos)?);
    }
    if right {
        right_bar_start_pixel = Some(value(&mut pos)?);
    }
    Some(BarData::new(
        top_bar_end_line,
        bottom_bar_start_line,
        left_bar_end_pixel,
        right_bar_start_pixel,
    ))
}

/// ATSC A/53 `user_data_type_code` of `MPEG_cc_data()` in an MPEG-2 picture
/// `user_data()` that follows the `'GA94'` identifier (A/53 Part 4 §6.2.3).
pub const GA94_MPEG_CC_DATA_USER_DATA_TYPE_CODE: u8 = 0x03;

/// The `MPEG_cc_data()` bytes of every `'GA94'` picture user-data payload, in
/// access-unit order (ATSC A/53 Part 4 §6.2.3).
///
/// Each payload starts at its `user_identifier`: `'GA94'`, then
/// `user_data_type_code`, then the message. Only a payload whose type code is
/// [`GA94_MPEG_CC_DATA_USER_DATA_TYPE_CODE`] contributes, so the `bar_data()`
/// messages that share the `'GA94'` identifier are skipped. The result is a
/// concatenation of whole `cc_data()` structures, ready for
/// [`cc_data::CcData::parse`](https://docs.rs/cc-data); an access unit with no
/// caption user data yields an empty `Vec` (the common case, not a failure).
///
/// The walk over the access unit's picture user data is
/// [`h262::picture_user_data_payloads`](crate::h262::picture_user_data_payloads).
#[cfg(feature = "mpeg2")]
pub fn mpeg2_cc_data(au: &[u8]) -> alloc::vec::Vec<u8> {
    let (_, payloads) = crate::h262::picture_user_data_payloads(au);
    let mut out = alloc::vec::Vec::new();
    for payload in payloads {
        if let Some(cc) = ga94_cc_data(payload) {
            out.extend_from_slice(cc);
        }
    }
    out
}

/// Which `'GA94'` message a picture user-data payload carries, the payload
/// starting at its `user_identifier` (TS 101 154 Table B.1/B.4, A/53 Part 4
/// §6.2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PictureMessage<'a> {
    /// A `bar_data()` message, with the message body from its
    /// `user_data_type_code` on.
    BarData(&'a [u8]),
    /// An `MPEG_cc_data()` message's `cc_data()` bytes.
    CcData(&'a [u8]),
}

/// The `'GA94'` message a picture user-data payload carries, or `None` for
/// another `user_identifier`, another `user_data_type_code` or a truncated
/// payload.
#[cfg(feature = "mpeg2")]
pub fn ga94_picture_message(payload: &[u8]) -> Option<PictureMessage<'_>> {
    let (identifier, body) = payload.split_at_checked(USER_IDENTIFIER_LEN)?;
    if identifier != GA94_USER_IDENTIFIER.to_be_bytes() {
        return None;
    }
    let (&type_code, cc) = body.split_first()?;
    match type_code {
        BAR_DATA_USER_DATA_TYPE_CODE => Some(PictureMessage::BarData(body)),
        GA94_MPEG_CC_DATA_USER_DATA_TYPE_CODE => Some(PictureMessage::CcData(cc)),
        _ => None,
    }
}

/// The `MPEG_cc_data()` bytes of one picture user-data payload, or `None` when
/// it is not a `'GA94'` caption message (see [`ga94_picture_message`]).
#[cfg(feature = "mpeg2")]
pub fn ga94_cc_data(payload: &[u8]) -> Option<&[u8]> {
    match ga94_picture_message(payload)? {
        PictureMessage::CcData(cc) => Some(cc),
        PictureMessage::BarData(_) => None,
    }
}

/// The bar data a picture user-data payload codes, if any.
///
/// `Some(Some(..))` for a `bar_data()` message carrying a signal, `Some(None)`
/// for one with no bar flag set, `None` for a `'GA94'` caption message (see
/// [`ga94_cc_data`]), another `user_identifier`, or a truncated payload —
/// `bar_data_from_ga94_payload` on the payload from its `user_identifier` on.
#[cfg(feature = "mpeg2")]
pub fn bar_data_from_picture_user_data(payload: &[u8]) -> Option<Option<BarData>> {
    match ga94_picture_message(payload)? {
        PictureMessage::BarData(body) => Some(bar_data_from_ga94_payload(body)),
        PictureMessage::CcData(_) => None,
    }
}

#[cfg(all(test, feature = "mpeg2"))]
mod mpeg2_picture_tests {
    use super::*;
    use alloc::vec::Vec;

    const PICTURE_START: [u8; 4] = [0x00, 0x00, 0x01, 0x00];
    const USER_DATA_START: [u8; 4] = [0x00, 0x00, 0x01, 0xB2];
    const CC_PAYLOAD: [u8; 5] = [0xC0, 0xFF, 0xFC, 0x94, 0x2C];

    fn picture(message: &[u8]) -> Vec<u8> {
        let mut au = PICTURE_START.to_vec();
        au.extend_from_slice(&[0x00, 0x0F, 0xFF, 0xF8]);
        au.extend_from_slice(&USER_DATA_START);
        au.extend_from_slice(message);
        au
    }

    #[test]
    fn ga94_caption_message_yields_its_cc_data() {
        let mut message = GA94_USER_IDENTIFIER.to_be_bytes().to_vec();
        message.push(GA94_MPEG_CC_DATA_USER_DATA_TYPE_CODE);
        message.extend_from_slice(&CC_PAYLOAD);
        assert_eq!(ga94_cc_data(&message), Some(&CC_PAYLOAD[..]));
        assert_eq!(mpeg2_cc_data(&picture(&message)), CC_PAYLOAD);
    }

    #[test]
    fn bar_data_message_is_not_caption_data() {
        let mut message = GA94_USER_IDENTIFIER.to_be_bytes().to_vec();
        message.push(BAR_DATA_USER_DATA_TYPE_CODE);
        message.push(0);
        assert_eq!(ga94_cc_data(&message), None);
        assert!(mpeg2_cc_data(&picture(&message)).is_empty());
        assert_eq!(
            bar_data_from_picture_user_data(&message),
            Some(Some(BarData::new(None, None, None, None)))
        );
    }

    #[test]
    fn another_identifier_codes_nothing() {
        let mut message = DTG1_USER_IDENTIFIER.to_be_bytes().to_vec();
        message.push(GA94_MPEG_CC_DATA_USER_DATA_TYPE_CODE);
        assert_eq!(ga94_cc_data(&message), None);
        assert_eq!(bar_data_from_picture_user_data(&message), None);
        assert_eq!(ga94_cc_data(&message[..USER_IDENTIFIER_LEN - 1]), None);
    }
}
