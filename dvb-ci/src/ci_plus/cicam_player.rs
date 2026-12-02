//! CICAM Player resource objects — ETSI TS 103 205 V1.4.1 §8.8, Tables 48-71
//! (PDF pp. 86-96). See `private/specs-verified/dvb/dvb-ci/ts_103_205/cicam-player.md`.
//!
//! Resource ID `0x00930041` (Class 147, Type 1, Version 1). The CICAM Player
//! resource lets the Host request the CICAM to initiate and play a service on its
//! behalf (IP-delivery CICAM player mode). Tags live in the CI Plus `0x9FA0xx`
//! namespace; the full 16-APDU set `9FA000`-`9FA00F` is implemented.
//!
//! - `CICAM_player_verify_req` (`9F A0 00`, Table 49) — Host → CICAM.
//! - `CICAM_player_verify_reply` (`9F A0 01`, Table 50) — CICAM → Host.
//! - `CICAM_player_capabilities_req` (`9F A0 02`, Table 52) — CICAM → Host, header-only.
//! - `CICAM_player_capabilities_reply` (`9F A0 03`, Table 53) — Host → CICAM.
//! - `CICAM_player_start_req` (`9F A0 04`, Table 54) — CICAM → Host.
//! - `CICAM_player_start_reply` (`9F A0 05`, Table 55) — Host → CICAM.
//! - `CICAM_player_play_req` (`9F A0 06`, Table 57) — Host → CICAM.
//! - `CICAM_player_status_error` (`9F A0 07`, Table 58) — CICAM → Host.
//! - `CICAM_player_control_req` (`9F A0 08`, Table 60) — Host → CICAM.
//! - `CICAM_player_info_req` (`9F A0 09`, Table 63) — Host → CICAM.
//! - `CICAM_player_info_reply` (`9F A0 0A`, Table 64) — CICAM → Host.
//! - `CICAM_player_stop` (`9F A0 0B`, Table 65) — Host → CICAM.
//! - `CICAM_player_end` (`9F A0 0C`, Table 66) — CICAM → Host.
//! - `CICAM_player_asset_end` (`9F A0 0D`, Table 67) — CICAM → Host.
//! - `CICAM_player_update_req` (`9F A0 0E`, Table 68) — CICAM → Host.
//! - `CICAM_player_update_reply` (`9F A0 0F`, Table 69) — Host → CICAM.
//!
//! ## Table 69 tag slip
//!
//! Table 69 (PDF p. 95) literally prints the first syntax row as
//! `CICAM_player_start_reply_tag` — an evident copy/paste slip from Table 55. The
//! field-list text gives the authoritative tag `0x9FA00F`
//! (`CICAM_player_update_reply_tag`); this module uses `0x9FA00F`.
//!
//! The `service_location_byte` bodies (`verify_req` / `play_req`) and the
//! `PMT_byte` bodies (`start_req` / `update_req`) are opaque to the wire parser —
//! carried as borrowed `&[u8]`.

use crate::error::{Error, Result};
use crate::length::LengthForm;
use crate::objects;
use crate::tag::ApduTag;
use alloc::vec::Vec;
use broadcast_core::len::need_in;
use broadcast_core::reserved::{ReservedOnes, ReservedZero};
use broadcast_core::{Parse, Serialize};

/// Resource-scoped `apdu_tag`s for the CICAM Player resource (Table 71).
pub mod tag {
    use crate::tag::ApduTag;
    /// `CICAM_player_verify_req_tag` = `9F A0 00`.
    pub const VERIFY_REQ: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x00);
    /// `CICAM_player_verify_reply_tag` = `9F A0 01`.
    pub const VERIFY_REPLY: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x01);
    /// `CICAM_player_capabilities_req_tag` = `9F A0 02`.
    pub const CAPABILITIES_REQ: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x02);
    /// `CICAM_player_capabilities_reply_tag` = `9F A0 03`.
    pub const CAPABILITIES_REPLY: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x03);
    /// `CICAM_player_start_req_tag` = `9F A0 04`.
    pub const START_REQ: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x04);
    /// `CICAM_player_start_reply_tag` = `9F A0 05`.
    pub const START_REPLY: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x05);
    /// `CICAM_player_play_req_tag` = `9F A0 06`.
    pub const PLAY_REQ: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x06);
    /// `CICAM_player_status_error_tag` = `9F A0 07`.
    pub const STATUS_ERROR: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x07);
    /// `CICAM_player_control_req_tag` = `9F A0 08`.
    pub const CONTROL_REQ: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x08);
    /// `CICAM_player_info_req_tag` = `9F A0 09`.
    pub const INFO_REQ: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x09);
    /// `CICAM_player_info_reply_tag` = `9F A0 0A`.
    pub const INFO_REPLY: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x0A);
    /// `CICAM_player_stop_tag` = `9F A0 0B`.
    pub const STOP: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x0B);
    /// `CICAM_player_end_tag` = `9F A0 0C`.
    pub const END: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x0C);
    /// `CICAM_player_asset_end_tag` = `9F A0 0D`.
    pub const ASSET_END: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x0D);
    /// `CICAM_player_update_req_tag` = `9F A0 0E`.
    pub const UPDATE_REQ: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x0E);
    /// `CICAM_player_update_reply_tag` = `9F A0 0F`. (Table 69 prints a
    /// copy/paste `CICAM_player_start_reply_tag` slip; the authoritative tag is
    /// `0x9FA00F`.)
    pub const UPDATE_REPLY: ApduTag = ApduTag::from_bytes(0x9F, 0xA0, 0x0F);
}

// --- player_verify_status (Table 51) ---

/// `player_verify_status` values (Table 51).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PlayerVerifyStatus {
    /// `0x00` — OK, service playback is possible.
    Ok,
    /// `0x01` — Error, service playback is not possible.
    Error,
    /// Reserved (`0x02`–`0xFF`).
    Reserved(u8),
}
impl PlayerVerifyStatus {
    /// Decode a `player_verify_status` byte.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x00 => Self::Ok,
            0x01 => Self::Error,
            other => Self::Reserved(other),
        }
    }
    /// Wire byte.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Ok => 0x00,
            Self::Error => 0x01,
            Self::Reserved(v) => v,
        }
    }
    /// Spec token, or `"reserved"`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(PlayerVerifyStatus, Reserved);

// --- input_status (Table 56) ---

/// `input_status` values (Table 56).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum InputStatus {
    /// `0x00` — OK, a Local TS has switched to Input Mode.
    Ok,
    /// `0x01` — Request refused.
    RequestRefused,
    /// `0x02` — Insufficient bitrate available.
    InsufficientBitrate,
    /// `0x03` — No remaining player sessions available.
    NoSessionsAvailable,
    /// Reserved (`0x04`–`0xFF`).
    Reserved(u8),
}
impl InputStatus {
    /// Decode an `input_status` byte.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x00 => Self::Ok,
            0x01 => Self::RequestRefused,
            0x02 => Self::InsufficientBitrate,
            0x03 => Self::NoSessionsAvailable,
            other => Self::Reserved(other),
        }
    }
    /// Wire byte.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Ok => 0x00,
            Self::RequestRefused => 0x01,
            Self::InsufficientBitrate => 0x02,
            Self::NoSessionsAvailable => 0x03,
            Self::Reserved(v) => v,
        }
    }
    /// Spec token, or `"reserved"`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::RequestRefused => "request_refused",
            Self::InsufficientBitrate => "insufficient_bitrate",
            Self::NoSessionsAvailable => "no_sessions_available",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(InputStatus, Reserved);

// --- play_status (Table 59) ---

/// `play_status` values (Table 59), carried in `CICAM_player_status_error`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PlayStatus {
    /// `0x01` — Error, content play is not possible (unsupported format/protocol).
    PlayNotPossible,
    /// `0x02` — Error, unrecoverable error.
    Unrecoverable,
    /// `0x03` — Error, content blocked (no content license available).
    ContentBlocked,
    /// Reserved (`0x00`, `0x04`–`0xFF`).
    Reserved(u8),
}
impl PlayStatus {
    /// Decode a `play_status` byte.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x01 => Self::PlayNotPossible,
            0x02 => Self::Unrecoverable,
            0x03 => Self::ContentBlocked,
            other => Self::Reserved(other),
        }
    }
    /// Wire byte.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::PlayNotPossible => 0x01,
            Self::Unrecoverable => 0x02,
            Self::ContentBlocked => 0x03,
            Self::Reserved(v) => v,
        }
    }
    /// Spec token, or `"reserved"`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::PlayNotPossible => "play_not_possible",
            Self::Unrecoverable => "unrecoverable_error",
            Self::ContentBlocked => "content_blocked",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(PlayStatus, Reserved);

// --- Command (Table 61) / seek_mode (Table 62) ---

/// `seek_mode` values (Table 62).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SeekMode {
    /// `0x00` — Absolute.
    Absolute,
    /// `0x01` — Relative to current position.
    Relative,
    /// Reserved (`0x02`–`0xFF`).
    Reserved(u8),
}
impl SeekMode {
    /// Decode a `seek_mode` byte.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x00 => Self::Absolute,
            0x01 => Self::Relative,
            other => Self::Reserved(other),
        }
    }
    /// Wire byte.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Absolute => 0x00,
            Self::Relative => 0x01,
            Self::Reserved(v) => v,
        }
    }
    /// Spec token, or `"reserved"`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Absolute => "absolute",
            Self::Relative => "relative",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(SeekMode, Reserved);

// --- update_status (Table 70) ---

/// `update_status` values (Table 70).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UpdateStatus {
    /// `0x00` — OK, Host processed the updated PMT and is ready to receive the Local TS.
    Ok,
    /// `0x01` — Request refused.
    RequestRefused,
    /// Reserved (`0x02`–`0xFF`).
    Reserved(u8),
}
impl UpdateStatus {
    /// Decode an `update_status` byte.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x00 => Self::Ok,
            0x01 => Self::RequestRefused,
            other => Self::Reserved(other),
        }
    }
    /// Wire byte.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Ok => 0x00,
            Self::RequestRefused => 0x01,
            Self::Reserved(v) => v,
        }
    }
    /// Spec token, or `"reserved"`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::RequestRefused => "request_refused",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(UpdateStatus, Reserved);

// ---------------------------------------------------------------------------
// CICAM_player_verify_req (Table 49)
// ---------------------------------------------------------------------------

/// `CICAM_player_verify_req()` (Table 49): Host → CICAM. A length-prefixed
/// `service_location` XML blob (annex D schema).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerVerifyReq<'a> {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `service_location_byte` body (`service_location_length` bytes) — opaque XML.
    #[cfg_attr(feature = "serde", serde(borrow, with = "crate::objects::bytes_serde"))]
    pub service_location: &'a [u8],
}

// service_location_length(2) + service_location bytes.
const SERVICE_LOCATION_PREFIX: usize = 2;

impl<'a> Parse<'a> for PlayerVerifyReq<'a> {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::VERIFY_REQ, "CICAM_player_verify_req")?;
        let service_location = parse_service_location(body, "CICAM_player_verify_req")?;
        Ok(Self {
            length_form,
            service_location,
        })
    }
}
impl Serialize for PlayerVerifyReq<'_> {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(
            SERVICE_LOCATION_PREFIX + self.service_location.len(),
            self.length_form,
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body_len = SERVICE_LOCATION_PREFIX + self.service_location.len();
        let pos = objects::write_apdu_header(tag::VERIFY_REQ, body_len, self.length_form, buf)?;
        write_service_location(self.service_location, &mut buf[pos..]);
        Ok(pos + body_len)
    }
}

fn parse_service_location<'a>(body: &'a [u8], what: &'static str) -> Result<&'a [u8]> {
    if body.len() < SERVICE_LOCATION_PREFIX {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort {
                need: SERVICE_LOCATION_PREFIX,
                have: body.len(),
                what,
            },
        ));
    }
    let len = broadcast_core::wire::Reader::at(body, 0).u16("len")? as usize;
    let end = SERVICE_LOCATION_PREFIX + len;
    if body.len() < end {
        return Err(Error::LengthMismatch(
            broadcast_core::error::LengthMismatch {
                what,
                declared: len,
                actual: body.len().saturating_sub(SERVICE_LOCATION_PREFIX),
            },
        ));
    }
    // `service_location` is the last field of both objects using this helper.
    objects::reject_trailing_body(body, end, what)?;
    Ok(&body[SERVICE_LOCATION_PREFIX..end])
}

fn write_service_location(loc: &[u8], buf: &mut [u8]) {
    buf[0..2].copy_from_slice(&(loc.len() as u16).to_be_bytes());
    buf[2..2 + loc.len()].copy_from_slice(loc);
}

// ---------------------------------------------------------------------------
// CICAM_player_verify_reply (Table 50)
// ---------------------------------------------------------------------------

/// `CICAM_player_verify_reply()` (Table 50): CICAM → Host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerVerifyReply {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `player_verify_status` (8) — Table 51.
    pub player_verify_status: PlayerVerifyStatus,
}

const VERIFY_REPLY_BODY: usize = 1;

impl<'a> Parse<'a> for PlayerVerifyReply {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::VERIFY_REPLY, "CICAM_player_verify_reply")?;
        need_in(body, VERIFY_REPLY_BODY, "CICAM_player_verify_reply")?;
        crate::objects::reject_trailing_body(body, VERIFY_REPLY_BODY, "CICAM_player_verify_reply")?;
        Ok(Self {
            length_form,
            player_verify_status: PlayerVerifyStatus::from_u8(body[0]),
        })
    }
}
impl Serialize for PlayerVerifyReply {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(VERIFY_REPLY_BODY, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let pos = objects::write_apdu_header(
            tag::VERIFY_REPLY,
            VERIFY_REPLY_BODY,
            self.length_form,
            buf,
        )?;
        buf[pos] = self.player_verify_status.to_u8();
        Ok(pos + VERIFY_REPLY_BODY)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_capabilities_req (Table 52)
// ---------------------------------------------------------------------------

/// `CICAM_player_capabilities_req()` (Table 52): CICAM → Host, header-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerCapabilitiesReq {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,
}

impl<'a> Parse<'a> for PlayerCapabilitiesReq {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let length_form = objects::parse_empty_apdu(
            bytes,
            tag::CAPABILITIES_REQ,
            "CICAM_player_capabilities_req",
        )?;
        Ok(Self { length_form })
    }
}
impl Serialize for PlayerCapabilitiesReq {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::empty_apdu_len(self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        objects::serialize_empty_apdu(tag::CAPABILITIES_REQ, self.length_form, buf)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_capabilities_reply (Table 53)
// ---------------------------------------------------------------------------

/// One component-type entry of `CICAM_player_capabilities_reply` (Table 53).
/// `stream_content` / `component_type` are coded as in the EN 300 468 Component
/// descriptor \[10\].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ComponentType {
    /// `stream_content` (4).
    pub stream_content: u8,
    /// `component_type` (8).
    pub component_type: u8,
    /// The 4-bit `reserved` field after `stream_content` as received, preserved so the
    /// object re-serializes byte-for-byte; `0b1111` when hand-built.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedOnes<NIBBLE_RESERVED_BITS>,
}

/// `CICAM_player_capabilities_reply()` (Table 53): Host → CICAM.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerCapabilitiesReply {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `component_type` list (loop count `number_of_component_types`).
    pub component_types: Vec<ComponentType>,
}

// number_of_component_types(2), then per-entry stream_content/reserved(1)+component_type(1).
const CAPABILITIES_PREFIX: usize = 2;
const COMPONENT_TYPE_LEN: usize = 2;
const STREAM_CONTENT_MASK: u8 = 0x0F;

/// Reserved bits in a nibble.
pub const NIBBLE_RESERVED_BITS: u32 = 4;
/// Reserved bits in a byte-wide reserved field.
pub const BYTE_RESERVED_BITS: u32 = 7;
/// Mask of the seven reserved bits beside a one-bit flag.
const RESERVED_BYTE_MASK: u8 = 0x7F;
/// Shift placing `stream_content` at the top of its byte.
const STREAM_CONTENT_SHIFT: u32 = 4;
/// Shift selecting the reserved bits of a flag byte.
const FLAG_RESERVED_SHIFT: u32 = 1;
/// Bit width of the `component_types` count.
const COMPONENT_TYPE_COUNT_LEN: usize = core::mem::size_of::<u16>();

/// Offsets within the `CICAM_player_start_req()` prefix.
const START_INPUT_BITRATE_OFFSET: usize = 0;
const START_OUTPUT_BITRATE_OFFSET: usize = START_INPUT_BITRATE_OFFSET + core::mem::size_of::<u16>();
const START_LINEAR_CHANNEL_OFFSET: usize =
    START_OUTPUT_BITRATE_OFFSET + core::mem::size_of::<u16>();
const START_PMT_LENGTH_OFFSET: usize = START_LINEAR_CHANNEL_OFFSET + 1;

/// Offsets within the `CICAM_player_status_error()` body.
const LTS_FLAG_OFFSET: usize = 0;
const STATUS_ERROR_LTS_ID_OFFSET: usize = 1;
const PLAYER_STATUS_OFFSET: usize = 2;

/// Offsets within the `CICAM_player_control_req()` prefix.
const CONTROL_LTS_ID_OFFSET: usize = 0;
const CONTROL_COMMAND_OFFSET: usize = 1;
const SEEK_POSITION_OFFSET: usize = 3;
const SEEK_MODE_OFFSET: usize = 2;
const SEEK_SPEED_OFFSET: usize = 2;

/// Offsets within the `CICAM_player_info_reply()` body.
const INFO_DURATION_OFFSET: usize = 1;
const INFO_POSITION_OFFSET: usize = INFO_DURATION_OFFSET + core::mem::size_of::<u32>();
const INFO_SPEED_OFFSET: usize = INFO_POSITION_OFFSET + core::mem::size_of::<u32>();

/// Offset of the flag byte within a `CICAM_player_asset_end()` body.
const ASSET_END_FLAG_OFFSET: usize = 1;

/// Offset of `PMT_length` within a `CICAM_player_update_req()` body.
const UPDATE_PMT_LENGTH_OFFSET: usize = 1;

impl<'a> Parse<'a> for PlayerCapabilitiesReply {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) = objects::parse_apdu_header(
            bytes,
            tag::CAPABILITIES_REPLY,
            "CICAM_player_capabilities_reply",
        )?;
        need_in(body, CAPABILITIES_PREFIX, "CICAM_player_capabilities_reply")?;
        let n = broadcast_core::wire::Reader::at(body, 0).u16("n")? as usize;
        let mut pos = CAPABILITIES_PREFIX;
        // `n` is an untrusted 16-bit wire count: size the allocation from the
        // bytes actually present, never from `n` (audit r10-O-6).
        let present = (body.len() - CAPABILITIES_PREFIX) / COMPONENT_TYPE_LEN;
        let mut component_types = Vec::with_capacity(n.min(present));
        for _ in 0..n {
            need_in(
                body,
                pos + COMPONENT_TYPE_LEN,
                "CICAM_player_capabilities_reply entry",
            )?;
            component_types.push(ComponentType {
                // stream_content(4) + reserved(4).
                stream_content: (body[pos] >> STREAM_CONTENT_SHIFT) & STREAM_CONTENT_MASK,
                component_type: body[pos + 1],
                reserved: ReservedOnes::from_bits(u64::from(body[pos])),
            });
            pos += COMPONENT_TYPE_LEN;
        }
        objects::reject_trailing_body(
            body,
            CAPABILITIES_PREFIX + n * COMPONENT_TYPE_LEN,
            "CICAM_player_capabilities_reply",
        )?;
        Ok(Self {
            length_form,
            component_types,
        })
    }
}
impl Serialize for PlayerCapabilitiesReply {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(
            CAPABILITIES_PREFIX + self.component_types.len() * COMPONENT_TYPE_LEN,
            self.length_form,
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body_len = CAPABILITIES_PREFIX + self.component_types.len() * COMPONENT_TYPE_LEN;
        let mut pos =
            objects::write_apdu_header(tag::CAPABILITIES_REPLY, body_len, self.length_form, buf)?;
        let count = broadcast_core::len::fit_u16(self.component_types.len(), "component_types")
            .map_err(|_| Error::InvalidObject {
                what: "CICAM_player_capabilities_reply",
                reason: "more than 65535 component types",
            })?;
        buf[pos..pos + COMPONENT_TYPE_COUNT_LEN].copy_from_slice(&count.to_be_bytes());
        pos += CAPABILITIES_PREFIX;
        for c in &self.component_types {
            // stream_content(4) << 4 + reserved(4).
            buf[pos] = ((c.stream_content & STREAM_CONTENT_MASK) << STREAM_CONTENT_SHIFT)
                | c.reserved.get() as u8;
            buf[pos + 1] = c.component_type;
            pos += COMPONENT_TYPE_LEN;
        }
        Ok(pos)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_start_req (Table 54)
// ---------------------------------------------------------------------------

/// `CICAM_player_start_req()` (Table 54): CICAM → Host.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerStartReq<'a> {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `input_max_bitrate` (16) — Host→CICAM delivery, units of 10 kbps (rounded up).
    pub input_max_bitrate: u16,
    /// `output_max_bitrate` (16) — CICAM→Host delivery, units of 10 kbps.
    pub output_max_bitrate: u16,
    /// `linearChannel` (1) — set = linear channel with no timeshift.
    pub linear_channel: bool,
    /// `PMT_byte` body (`PMT_length` bytes) — opaque PMT (first byte = `table_id`).
    #[cfg_attr(feature = "serde", serde(borrow, with = "crate::objects::bytes_serde"))]
    pub pmt: &'a [u8],
    /// The 7-bit `reserved` field after `linearChannel` as received, preserved so the
    /// object re-serializes byte-for-byte; `0` when hand-built.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedZero<BYTE_RESERVED_BITS>,
}

// input_max_bitrate(2)+output_max_bitrate(2)+linearChannel/reserved(1)+PMT_length(2).
const START_REQ_PREFIX: usize = START_PMT_LENGTH_OFFSET + core::mem::size_of::<u16>();
const LINEAR_CHANNEL_BIT: u8 = 0x80;

impl<'a> Parse<'a> for PlayerStartReq<'a> {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::START_REQ, "CICAM_player_start_req")?;
        need_in(body, START_REQ_PREFIX, "CICAM_player_start_req")?;
        let input_max_bitrate = broadcast_core::wire::Reader::at(body, START_INPUT_BITRATE_OFFSET)
            .u16("input_max_bitrate")?;
        let output_max_bitrate =
            broadcast_core::wire::Reader::at(body, START_OUTPUT_BITRATE_OFFSET)
                .u16("output_max_bitrate")?;
        let linear_channel = body[START_LINEAR_CHANNEL_OFFSET] & LINEAR_CHANNEL_BIT != 0;
        let pmt_length = broadcast_core::wire::Reader::at(body, START_PMT_LENGTH_OFFSET)
            .u16("pmt_length")? as usize;
        let end = START_REQ_PREFIX + pmt_length;
        if body.len() < end {
            return Err(Error::LengthMismatch(
                broadcast_core::error::LengthMismatch {
                    what: "CICAM_player_start_req PMT",
                    declared: pmt_length,
                    actual: body.len().saturating_sub(START_REQ_PREFIX),
                },
            ));
        }
        objects::reject_trailing_body(body, end, "CICAM_player_start_req")?;
        Ok(Self {
            length_form,
            input_max_bitrate,
            output_max_bitrate,
            linear_channel,
            pmt: &body[START_REQ_PREFIX..end],
            reserved: ReservedZero::from_bits(u64::from(body[START_LINEAR_CHANNEL_OFFSET])),
        })
    }
}
impl Serialize for PlayerStartReq<'_> {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(START_REQ_PREFIX + self.pmt.len(), self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body_len = START_REQ_PREFIX + self.pmt.len();
        let pos = objects::write_apdu_header(tag::START_REQ, body_len, self.length_form, buf)?;
        buf[pos + START_INPUT_BITRATE_OFFSET..pos + START_OUTPUT_BITRATE_OFFSET]
            .copy_from_slice(&self.input_max_bitrate.to_be_bytes());
        buf[pos + START_OUTPUT_BITRATE_OFFSET..pos + START_LINEAR_CHANNEL_OFFSET]
            .copy_from_slice(&self.output_max_bitrate.to_be_bytes());
        // linearChannel(1) + reserved(7).
        buf[pos + START_LINEAR_CHANNEL_OFFSET] =
            ((self.reserved.get() & u64::from(RESERVED_BYTE_MASK)) as u8)
                | if self.linear_channel {
                    LINEAR_CHANNEL_BIT
                } else {
                    0
                };
        let pmt_length =
            broadcast_core::len::fit_u16(self.pmt.len(), "PMT_length").map_err(|_| {
                Error::InvalidObject {
                    what: "CICAM_player_start_req",
                    reason: "PMT longer than 65535 bytes",
                }
            })?;
        buf[pos + START_PMT_LENGTH_OFFSET..pos + START_REQ_PREFIX]
            .copy_from_slice(&pmt_length.to_be_bytes());
        buf[pos + START_REQ_PREFIX..pos + body_len].copy_from_slice(self.pmt);
        Ok(pos + body_len)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_start_reply (Table 55)
// ---------------------------------------------------------------------------

/// `CICAM_player_start_reply()` (Table 55): Host → CICAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerStartReply {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `LTS_id` (8) — Local TS allocated; uniquely identifies the player session.
    /// Ignored if `input_status` is non-zero.
    pub lts_id: u8,
    /// `input_status` (8) — Table 56.
    pub input_status: InputStatus,
}

const START_REPLY_BODY: usize = 2;

impl<'a> Parse<'a> for PlayerStartReply {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::START_REPLY, "CICAM_player_start_reply")?;
        need_in(body, START_REPLY_BODY, "CICAM_player_start_reply")?;
        crate::objects::reject_trailing_body(body, START_REPLY_BODY, "CICAM_player_start_reply")?;
        Ok(Self {
            length_form,
            lts_id: body[0],
            input_status: InputStatus::from_u8(body[1]),
        })
    }
}
impl Serialize for PlayerStartReply {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(START_REPLY_BODY, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let pos =
            objects::write_apdu_header(tag::START_REPLY, START_REPLY_BODY, self.length_form, buf)?;
        buf[pos] = self.lts_id;
        buf[pos + 1] = self.input_status.to_u8();
        Ok(pos + START_REPLY_BODY)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_play_req (Table 57)
// ---------------------------------------------------------------------------

/// `CICAM_player_play_req()` (Table 57): Host → CICAM. A length-prefixed
/// `service_location` XML blob (annex D schema).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerPlayReq<'a> {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `service_location_byte` body (`service_location_length` bytes) — opaque XML.
    #[cfg_attr(feature = "serde", serde(borrow, with = "crate::objects::bytes_serde"))]
    pub service_location: &'a [u8],
}

impl<'a> Parse<'a> for PlayerPlayReq<'a> {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::PLAY_REQ, "CICAM_player_play_req")?;
        let service_location = parse_service_location(body, "CICAM_player_play_req")?;
        Ok(Self {
            length_form,
            service_location,
        })
    }
}
impl Serialize for PlayerPlayReq<'_> {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(
            SERVICE_LOCATION_PREFIX + self.service_location.len(),
            self.length_form,
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body_len = SERVICE_LOCATION_PREFIX + self.service_location.len();
        let pos = objects::write_apdu_header(tag::PLAY_REQ, body_len, self.length_form, buf)?;
        write_service_location(self.service_location, &mut buf[pos..]);
        Ok(pos + body_len)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_status_error (Table 58)
// ---------------------------------------------------------------------------

/// `CICAM_player_status_error()` (Table 58): CICAM → Host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerStatusError {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `valid_LTS_id` (1) — `true` when `lts_id` relates to an established session.
    pub valid_lts_id: bool,
    /// `LTS_id` (8) — undefined when `valid_lts_id` is `false`.
    pub lts_id: u8,
    /// `player_status` (8) — Table 59.
    pub player_status: PlayStatus,
    /// The 7-bit `reserved` field in front of `valid_LTS_id` as received, preserved so the
    /// object re-serializes byte-for-byte; `0` when hand-built.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedZero<BYTE_RESERVED_BITS>,
}

// reserved(7)+valid_LTS_id(1) + LTS_id(8) + player_status(8).
const STATUS_ERROR_BODY: usize = 3;
const VALID_LTS_ID_BIT: u8 = 0x01;

impl<'a> Parse<'a> for PlayerStatusError {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::STATUS_ERROR, "CICAM_player_status_error")?;
        need_in(body, STATUS_ERROR_BODY, "CICAM_player_status_error")?;
        crate::objects::reject_trailing_body(body, STATUS_ERROR_BODY, "CICAM_player_status_error")?;
        Ok(Self {
            length_form,
            valid_lts_id: body[LTS_FLAG_OFFSET] & VALID_LTS_ID_BIT != 0,
            lts_id: body[STATUS_ERROR_LTS_ID_OFFSET],
            player_status: PlayStatus::from_u8(body[PLAYER_STATUS_OFFSET]),
            reserved: ReservedZero::from_bits(u64::from(
                body[LTS_FLAG_OFFSET] >> FLAG_RESERVED_SHIFT,
            )),
        })
    }
}
impl Serialize for PlayerStatusError {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(STATUS_ERROR_BODY, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let pos = objects::write_apdu_header(
            tag::STATUS_ERROR,
            STATUS_ERROR_BODY,
            self.length_form,
            buf,
        )?;
        // reserved(7) + valid_LTS_id(1).
        buf[pos + LTS_FLAG_OFFSET] =
            ((self.reserved.get() << FLAG_RESERVED_SHIFT) as u8) | u8::from(self.valid_lts_id);
        buf[pos + STATUS_ERROR_LTS_ID_OFFSET] = self.lts_id;
        buf[pos + PLAYER_STATUS_OFFSET] = self.player_status.to_u8();
        Ok(pos + STATUS_ERROR_BODY)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_control_req (Table 60)
// ---------------------------------------------------------------------------

/// The `Command`-selected payload of `CICAM_player_control_req` (Tables 60/61).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ControlCommand {
    /// `command == 0x01` — Set position.
    SetPosition {
        /// `seek_mode` (8) — Table 62.
        seek_mode: SeekMode,
        /// `seek_position` (32, signed) — milliseconds; `0xFFFFFFFF` = jump to live / end.
        seek_position: i32,
    },
    /// `command == 0x02` — Set speed.
    SetSpeed {
        /// `Speed` (16, signed) — hundredths of nominal (100 = nominal, 0 = pause).
        speed: i16,
    },
    /// Reserved/unknown `command` value with no further payload (e.g. `0x00`).
    Reserved(u8),
}
impl ControlCommand {
    /// The `Command` byte (Table 61) this payload encodes.
    #[must_use]
    pub fn command(&self) -> u8 {
        match self {
            Self::SetPosition { .. } => 0x01,
            Self::SetSpeed { .. } => 0x02,
            Self::Reserved(v) => *v,
        }
    }
}

/// `CICAM_player_control_req()` (Table 60): Host → CICAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerControlReq {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `LTS_id` (8).
    pub lts_id: u8,
    /// The `Command`-selected payload.
    pub command: ControlCommand,
}

// LTS_id(1) + Command(1) [+ command-specific].
const CONTROL_PREFIX: usize = 2;
const CONTROL_CMD_SET_POSITION: u8 = 0x01;
const CONTROL_CMD_SET_SPEED: u8 = 0x02;
// SetPosition: seek_mode(1) + seek_position(4); SetSpeed: Speed(2).
const SET_POSITION_EXTRA: usize = 1 + 4;
const SET_SPEED_EXTRA: usize = 2;

impl PlayerControlReq {
    fn body_len(&self) -> usize {
        CONTROL_PREFIX
            + match self.command {
                ControlCommand::SetPosition { .. } => SET_POSITION_EXTRA,
                ControlCommand::SetSpeed { .. } => SET_SPEED_EXTRA,
                ControlCommand::Reserved(_) => 0,
            }
    }
}

impl<'a> Parse<'a> for PlayerControlReq {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::CONTROL_REQ, "CICAM_player_control_req")?;
        need_in(body, CONTROL_PREFIX, "CICAM_player_control_req")?;
        let lts_id = body[CONTROL_LTS_ID_OFFSET];
        let command = match body[CONTROL_COMMAND_OFFSET] {
            CONTROL_CMD_SET_POSITION => {
                need_in(
                    body,
                    CONTROL_PREFIX + SET_POSITION_EXTRA,
                    "CICAM_player_control_req set_position",
                )?;
                objects::reject_trailing_body(
                    body,
                    CONTROL_PREFIX + SET_POSITION_EXTRA,
                    "CICAM_player_control_req set_position",
                )?;
                ControlCommand::SetPosition {
                    seek_mode: SeekMode::from_u8(body[SEEK_MODE_OFFSET]),
                    seek_position: i32::from_be_bytes([
                        body[SEEK_POSITION_OFFSET],
                        body[SEEK_POSITION_OFFSET + 1],
                        body[SEEK_POSITION_OFFSET + core::mem::size_of::<u16>()],
                        body[SEEK_POSITION_OFFSET + core::mem::size_of::<u16>() + 1],
                    ]),
                }
            }
            CONTROL_CMD_SET_SPEED => {
                need_in(
                    body,
                    CONTROL_PREFIX + SET_SPEED_EXTRA,
                    "CICAM_player_control_req set_speed",
                )?;
                objects::reject_trailing_body(
                    body,
                    CONTROL_PREFIX + SET_SPEED_EXTRA,
                    "CICAM_player_control_req set_speed",
                )?;
                ControlCommand::SetSpeed {
                    speed: i16::from_be_bytes([
                        body[SEEK_SPEED_OFFSET],
                        body[SEEK_SPEED_OFFSET + 1],
                    ]),
                }
            }
            // `Reserved` carries no payload, so a reserved command with extra
            // bytes cannot be represented (they would be dropped, breaking the
            // round trip): reject rather than lose them.
            other => {
                objects::reject_trailing_body(
                    body,
                    CONTROL_PREFIX,
                    "CICAM_player_control_req reserved command",
                )?;
                ControlCommand::Reserved(other)
            }
        };
        Ok(Self {
            length_form,
            lts_id,
            command,
        })
    }
}
impl Serialize for PlayerControlReq {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(self.body_len(), self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        // `Reserved(0x01 | 0x02)` would emit the SetPosition/SetSpeed command
        // byte with none of its parameters, which `parse` then rejects
        // (audit r10-O-8): refuse to serialize it.
        if let ControlCommand::Reserved(CONTROL_CMD_SET_POSITION | CONTROL_CMD_SET_SPEED) =
            self.command
        {
            return Err(Error::InvalidObject {
                what: "CICAM_player_control_req",
                reason: "Reserved command value collides with SetPosition/SetSpeed",
            });
        }
        let body_len = self.body_len();
        let pos = objects::write_apdu_header(tag::CONTROL_REQ, body_len, self.length_form, buf)?;
        buf[pos + CONTROL_LTS_ID_OFFSET] = self.lts_id;
        buf[pos + CONTROL_COMMAND_OFFSET] = self.command.command();
        match self.command {
            ControlCommand::SetPosition {
                seek_mode,
                seek_position,
            } => {
                buf[pos + SEEK_MODE_OFFSET] = seek_mode.to_u8();
                buf[pos + SEEK_POSITION_OFFSET
                    ..pos + SEEK_POSITION_OFFSET + core::mem::size_of::<u32>()]
                    .copy_from_slice(&seek_position.to_be_bytes());
            }
            ControlCommand::SetSpeed { speed } => {
                buf[pos + SEEK_SPEED_OFFSET..pos + SEEK_SPEED_OFFSET + core::mem::size_of::<u16>()]
                    .copy_from_slice(&speed.to_be_bytes());
            }
            ControlCommand::Reserved(_) => {}
        }
        Ok(pos + body_len)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_info_req (Table 63)
// ---------------------------------------------------------------------------

/// `CICAM_player_info_req()` (Table 63): Host → CICAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerInfoReq {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `LTS_id` (8).
    pub lts_id: u8,
}

const LTS_ID_BODY: usize = 1;

impl<'a> Parse<'a> for PlayerInfoReq {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, lts_id) =
            parse_lts_id_body(bytes, tag::INFO_REQ, "CICAM_player_info_req")?;
        Ok(Self {
            length_form,
            lts_id,
        })
    }
}
impl Serialize for PlayerInfoReq {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(LTS_ID_BODY, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_lts_id_body(self.lts_id, tag::INFO_REQ, self.length_form, buf)
    }
}

fn parse_lts_id_body(
    bytes: &[u8],
    expected: ApduTag,
    what: &'static str,
) -> Result<(LengthForm, u8)> {
    let (length_form, body) = objects::parse_apdu_header(bytes, expected, what)?;
    if body.len() < LTS_ID_BODY {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort {
                need: LTS_ID_BODY,
                have: body.len(),
                what,
            },
        ));
    }
    objects::reject_trailing_body(body, LTS_ID_BODY, what)?;
    Ok((length_form, body[0]))
}

fn serialize_lts_id_body(
    lts_id: u8,
    tag: ApduTag,
    form: LengthForm,
    buf: &mut [u8],
) -> Result<usize> {
    let pos = objects::write_apdu_header(tag, LTS_ID_BODY, form, buf)?;
    buf[pos] = lts_id;
    Ok(pos + LTS_ID_BODY)
}

// ---------------------------------------------------------------------------
// CICAM_player_info_reply (Table 64)
// ---------------------------------------------------------------------------

/// `CICAM_player_info_reply()` (Table 64): CICAM → Host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerInfoReply {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `LTS_id` (8).
    pub lts_id: u8,
    /// `duration` (32) — total content duration in seconds; `0xFFFFFFFF` if unknown.
    pub duration: u32,
    /// `position` (32) — current play position in seconds; `0xFFFFFFFF` if unknown.
    pub position: u32,
    /// `speed` (16, signed) — current playout speed in hundredths of nominal.
    pub speed: i16,
}

// LTS_id(1) + duration(4) + position(4) + speed(2).
const INFO_REPLY_BODY: usize = 1 + 4 + 4 + 2;

impl<'a> Parse<'a> for PlayerInfoReply {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::INFO_REPLY, "CICAM_player_info_reply")?;
        need_in(body, INFO_REPLY_BODY, "CICAM_player_info_reply")?;
        crate::objects::reject_trailing_body(body, INFO_REPLY_BODY, "CICAM_player_info_reply")?;
        Ok(Self {
            length_form,
            lts_id: body[0],
            duration: u32::from_be_bytes([
                body[INFO_DURATION_OFFSET],
                body[INFO_DURATION_OFFSET + 1],
                body[INFO_DURATION_OFFSET + core::mem::size_of::<u16>()],
                body[INFO_DURATION_OFFSET + core::mem::size_of::<u16>() + 1],
            ]),
            position: u32::from_be_bytes([
                body[INFO_POSITION_OFFSET],
                body[INFO_POSITION_OFFSET + 1],
                body[INFO_POSITION_OFFSET + core::mem::size_of::<u16>()],
                body[INFO_POSITION_OFFSET + core::mem::size_of::<u16>() + 1],
            ]),
            speed: i16::from_be_bytes([body[INFO_SPEED_OFFSET], body[INFO_SPEED_OFFSET + 1]]),
        })
    }
}
impl Serialize for PlayerInfoReply {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(INFO_REPLY_BODY, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let pos =
            objects::write_apdu_header(tag::INFO_REPLY, INFO_REPLY_BODY, self.length_form, buf)?;
        buf[pos] = self.lts_id;
        buf[pos + INFO_DURATION_OFFSET..pos + INFO_POSITION_OFFSET]
            .copy_from_slice(&self.duration.to_be_bytes());
        buf[pos + INFO_POSITION_OFFSET..pos + INFO_SPEED_OFFSET]
            .copy_from_slice(&self.position.to_be_bytes());
        buf[pos + INFO_SPEED_OFFSET..pos + INFO_SPEED_OFFSET + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.speed.to_be_bytes());
        Ok(pos + INFO_REPLY_BODY)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_stop (Table 65) / CICAM_player_end (Table 66)
// ---------------------------------------------------------------------------

/// `CICAM_player_stop()` (Table 65): Host → CICAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerStop {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `LTS_id` (8).
    pub lts_id: u8,
}

impl<'a> Parse<'a> for PlayerStop {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, lts_id) = parse_lts_id_body(bytes, tag::STOP, "CICAM_player_stop")?;
        Ok(Self {
            length_form,
            lts_id,
        })
    }
}
impl Serialize for PlayerStop {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(LTS_ID_BODY, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_lts_id_body(self.lts_id, tag::STOP, self.length_form, buf)
    }
}

/// `CICAM_player_end()` (Table 66): CICAM → Host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerEnd {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `LTS_id` (8).
    pub lts_id: u8,
}

impl<'a> Parse<'a> for PlayerEnd {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, lts_id) = parse_lts_id_body(bytes, tag::END, "CICAM_player_end")?;
        Ok(Self {
            length_form,
            lts_id,
        })
    }
}
impl Serialize for PlayerEnd {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(LTS_ID_BODY, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_lts_id_body(self.lts_id, tag::END, self.length_form, buf)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_asset_end (Table 67)
// ---------------------------------------------------------------------------

/// `CICAM_player_asset_end()` (Table 67): CICAM → Host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerAssetEnd {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `LTS_id` (8).
    pub lts_id: u8,
    /// `beginning` (1) — `true` = start of asset reached; otherwise end reached.
    pub beginning: bool,
    /// The 7-bit `reserved` field in front of `beginning` as received, preserved so the
    /// object re-serializes byte-for-byte; `0x7F` (§8.8.16 mandates `0x7F`) when hand-built.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedOnes<BYTE_RESERVED_BITS>,
}

// LTS_id(1) + reserved(7)+beginning(1).
const ASSET_END_BODY: usize = 2;
const BEGINNING_BIT: u8 = 0x01;

impl<'a> Parse<'a> for PlayerAssetEnd {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::ASSET_END, "CICAM_player_asset_end")?;
        need_in(body, ASSET_END_BODY, "CICAM_player_asset_end")?;
        crate::objects::reject_trailing_body(body, ASSET_END_BODY, "CICAM_player_asset_end")?;
        Ok(Self {
            length_form,
            lts_id: body[0],
            beginning: body[ASSET_END_FLAG_OFFSET] & BEGINNING_BIT != 0,
            reserved: ReservedOnes::from_bits(u64::from(
                body[ASSET_END_FLAG_OFFSET] >> FLAG_RESERVED_SHIFT,
            )),
        })
    }
}
impl Serialize for PlayerAssetEnd {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(ASSET_END_BODY, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let pos =
            objects::write_apdu_header(tag::ASSET_END, ASSET_END_BODY, self.length_form, buf)?;
        buf[pos] = self.lts_id;
        // reserved(7) (0x7F per §8.8.16 unless a peer sent otherwise) + beginning(1).
        buf[pos + 1] = ((self.reserved.get() << 1) as u8) | u8::from(self.beginning);
        Ok(pos + ASSET_END_BODY)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_update_req (Table 68)
// ---------------------------------------------------------------------------

/// `CICAM_player_update_req()` (Table 68): CICAM → Host.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerUpdateReq<'a> {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `LTS_id` (8).
    pub lts_id: u8,
    /// `PMT_byte` body (`PMT_length` bytes, shall not be zero) — opaque PMT.
    #[cfg_attr(feature = "serde", serde(borrow, with = "crate::objects::bytes_serde"))]
    pub pmt: &'a [u8],
}

// LTS_id(1) + PMT_length(2) + PMT bytes.
const UPDATE_REQ_PREFIX: usize = UPDATE_PMT_LENGTH_OFFSET + core::mem::size_of::<u16>();

impl<'a> Parse<'a> for PlayerUpdateReq<'a> {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::UPDATE_REQ, "CICAM_player_update_req")?;
        need_in(body, UPDATE_REQ_PREFIX, "CICAM_player_update_req")?;
        let lts_id = body[0];
        let pmt_length = broadcast_core::wire::Reader::at(body, UPDATE_PMT_LENGTH_OFFSET)
            .u16("pmt_length")? as usize;
        let end = UPDATE_REQ_PREFIX + pmt_length;
        if body.len() < end {
            return Err(Error::LengthMismatch(
                broadcast_core::error::LengthMismatch {
                    what: "CICAM_player_update_req PMT",
                    declared: pmt_length,
                    actual: body.len().saturating_sub(UPDATE_REQ_PREFIX),
                },
            ));
        }
        objects::reject_trailing_body(body, end, "CICAM_player_update_req")?;
        Ok(Self {
            length_form,
            lts_id,
            pmt: &body[UPDATE_REQ_PREFIX..end],
        })
    }
}
impl Serialize for PlayerUpdateReq<'_> {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(UPDATE_REQ_PREFIX + self.pmt.len(), self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body_len = UPDATE_REQ_PREFIX + self.pmt.len();
        let pos = objects::write_apdu_header(tag::UPDATE_REQ, body_len, self.length_form, buf)?;
        buf[pos] = self.lts_id;
        let pmt_length =
            broadcast_core::len::fit_u16(self.pmt.len(), "PMT_length").map_err(|_| {
                Error::InvalidObject {
                    what: "CICAM_player_update_req",
                    reason: "PMT longer than 65535 bytes",
                }
            })?;
        buf[pos + UPDATE_PMT_LENGTH_OFFSET..pos + UPDATE_REQ_PREFIX]
            .copy_from_slice(&pmt_length.to_be_bytes());
        buf[pos + UPDATE_REQ_PREFIX..pos + body_len].copy_from_slice(self.pmt);
        Ok(pos + body_len)
    }
}

// ---------------------------------------------------------------------------
// CICAM_player_update_reply (Table 69)
// ---------------------------------------------------------------------------

/// `CICAM_player_update_reply()` (Table 69): Host → CICAM.
///
/// NB: Table 69 prints a copy/paste `CICAM_player_start_reply_tag` slip; the
/// authoritative tag is `0x9FA00F` ([`tag::UPDATE_REPLY`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PlayerUpdateReply {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `LTS_id` (8).
    pub lts_id: u8,
    /// `update_status` (8) — Table 70.
    pub update_status: UpdateStatus,
}

const UPDATE_REPLY_BODY: usize = 2;

impl<'a> Parse<'a> for PlayerUpdateReply {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) =
            objects::parse_apdu_header(bytes, tag::UPDATE_REPLY, "CICAM_player_update_reply")?;
        need_in(body, UPDATE_REPLY_BODY, "CICAM_player_update_reply")?;
        crate::objects::reject_trailing_body(body, UPDATE_REPLY_BODY, "CICAM_player_update_reply")?;
        Ok(Self {
            length_form,
            lts_id: body[0],
            update_status: UpdateStatus::from_u8(body[1]),
        })
    }
}
impl Serialize for PlayerUpdateReply {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        objects::apdu_len(UPDATE_REPLY_BODY, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let pos = objects::write_apdu_header(
            tag::UPDATE_REPLY,
            UPDATE_REPLY_BODY,
            self.length_form,
            buf,
        )?;
        buf[pos] = self.lts_id;
        buf[pos + 1] = self.update_status.to_u8();
        Ok(pos + UPDATE_REPLY_BODY)
    }
}

// ---------------------------------------------------------------------------
// Resource-scoped dispatch
// ---------------------------------------------------------------------------

crate::dispatch::declare_resource_apdus! {
    /// Resource-scoped dispatch over the CICAM Player resource objects (Table 71).
    #[derive(Debug, Clone, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum CicamPlayerApdu<'a> ("cicam_player") {
        /// `CICAM_player_verify_req` (`9F A0 00`).
        VerifyReq(#[cfg_attr(feature = "serde", serde(borrow))] PlayerVerifyReq<'a>) = tag::VERIFY_REQ,
        /// `CICAM_player_verify_reply` (`9F A0 01`).
        VerifyReply(PlayerVerifyReply) = tag::VERIFY_REPLY,
        /// `CICAM_player_capabilities_req` (`9F A0 02`).
        CapabilitiesReq(PlayerCapabilitiesReq) = tag::CAPABILITIES_REQ,
        /// `CICAM_player_capabilities_reply` (`9F A0 03`).
        CapabilitiesReply(PlayerCapabilitiesReply) = tag::CAPABILITIES_REPLY,
        /// `CICAM_player_start_req` (`9F A0 04`).
        StartReq(#[cfg_attr(feature = "serde", serde(borrow))] PlayerStartReq<'a>) = tag::START_REQ,
        /// `CICAM_player_start_reply` (`9F A0 05`).
        StartReply(PlayerStartReply) = tag::START_REPLY,
        /// `CICAM_player_play_req` (`9F A0 06`).
        PlayReq(#[cfg_attr(feature = "serde", serde(borrow))] PlayerPlayReq<'a>) = tag::PLAY_REQ,
        /// `CICAM_player_status_error` (`9F A0 07`).
        StatusError(PlayerStatusError) = tag::STATUS_ERROR,
        /// `CICAM_player_control_req` (`9F A0 08`).
        ControlReq(PlayerControlReq) = tag::CONTROL_REQ,
        /// `CICAM_player_info_req` (`9F A0 09`).
        InfoReq(PlayerInfoReq) = tag::INFO_REQ,
        /// `CICAM_player_info_reply` (`9F A0 0A`).
        InfoReply(PlayerInfoReply) = tag::INFO_REPLY,
        /// `CICAM_player_stop` (`9F A0 0B`).
        Stop(PlayerStop) = tag::STOP,
        /// `CICAM_player_end` (`9F A0 0C`).
        End(PlayerEnd) = tag::END,
        /// `CICAM_player_asset_end` (`9F A0 0D`).
        AssetEnd(PlayerAssetEnd) = tag::ASSET_END,
        /// `CICAM_player_update_req` (`9F A0 0E`).
        UpdateReq(#[cfg_attr(feature = "serde", serde(borrow))] PlayerUpdateReq<'a>) = tag::UPDATE_REQ,
        /// `CICAM_player_update_reply` (`9F A0 0F`).
        UpdateReply(PlayerUpdateReply) = tag::UPDATE_REPLY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_req_round_trips_and_bites() {
        let req = PlayerVerifyReq {
            length_form: crate::length::LengthForm::Minimal,
            service_location: &[0x3C, 0x53, 0x4C, 0x3E], // "<SL>"
        };
        let bytes = req.try_to_bytes().unwrap();
        // tag(9F A0 00) len(06) svc_len(00 04) 3C 53 4C 3E.
        assert_eq!(
            bytes,
            [0x9F, 0xA0, 0x00, 0x06, 0x00, 0x04, 0x3C, 0x53, 0x4C, 0x3E]
        );
        assert_eq!(PlayerVerifyReq::parse(&bytes).unwrap(), req);
        let other = PlayerVerifyReq {
            length_form: crate::length::LengthForm::Minimal,
            service_location: &[0x3C, 0x53, 0x4C, 0x00],
        };
        assert_ne!(bytes, other.try_to_bytes().unwrap());
    }

    #[test]
    fn verify_reply_round_trips() {
        let r = PlayerVerifyReply {
            length_form: crate::length::LengthForm::Minimal,
            player_verify_status: PlayerVerifyStatus::Error,
        };
        let bytes = r.try_to_bytes().unwrap();
        assert_eq!(bytes, [0x9F, 0xA0, 0x01, 0x01, 0x01]);
        assert_eq!(PlayerVerifyReply::parse(&bytes).unwrap(), r);
    }

    #[test]
    fn capabilities_req_round_trips() {
        let bytes = PlayerCapabilitiesReq::default().try_to_bytes().unwrap();
        assert_eq!(bytes, [0x9F, 0xA0, 0x02, 0x00]);
        assert_eq!(
            PlayerCapabilitiesReq::parse(&bytes).unwrap(),
            PlayerCapabilitiesReq::default()
        );
    }

    #[test]
    fn capabilities_reply_two_entries() {
        let r = PlayerCapabilitiesReply {
            length_form: crate::length::LengthForm::Minimal,
            component_types: alloc::vec![
                ComponentType {
                    reserved: Default::default(),
                    stream_content: 0x01,
                    component_type: 0x03,
                },
                ComponentType {
                    reserved: Default::default(),
                    stream_content: 0x02,
                    component_type: 0x05,
                },
            ],
        };
        let bytes = r.try_to_bytes().unwrap();
        // len = 2 + 2*2 = 6. count(00 02) then 0x1F 03 / 0x2F 05.
        assert_eq!(bytes[0..4], [0x9F, 0xA0, 0x03, 0x06]);
        assert_eq!(&bytes[4..6], &[0x00, 0x02]);
        assert_eq!(&bytes[6..10], &[0x1F, 0x03, 0x2F, 0x05]);
        assert_eq!(PlayerCapabilitiesReply::parse(&bytes).unwrap(), r);
        let mut other = r.clone();
        other.component_types[0].component_type = 0x04;
        assert_ne!(bytes, other.try_to_bytes().unwrap());
    }

    #[test]
    fn start_req_round_trips_and_bites() {
        // 512 kbps = 0x0034 input; output 0x0040; linear; 3-byte PMT.
        let req = PlayerStartReq {
            reserved: Default::default(),
            length_form: crate::length::LengthForm::Minimal,
            input_max_bitrate: 0x0034,
            output_max_bitrate: 0x0040,
            linear_channel: true,
            pmt: &[0x02, 0xB0, 0x12],
        };
        let bytes = req.try_to_bytes().unwrap();
        // body = 7 + 3 = 10 = 0x0A.
        assert_eq!(bytes[0..4], [0x9F, 0xA0, 0x04, 0x0A]);
        assert_eq!(&bytes[4..6], &[0x00, 0x34]); // input_max_bitrate
        assert_eq!(&bytes[6..8], &[0x00, 0x40]); // output_max_bitrate
        assert_eq!(bytes[8], 0x80); // linearChannel set
        assert_eq!(&bytes[9..11], &[0x00, 0x03]); // PMT_length
        assert_eq!(&bytes[11..14], &[0x02, 0xB0, 0x12]);
        assert_eq!(PlayerStartReq::parse(&bytes).unwrap(), req);
        let mut other = req.clone();
        other.linear_channel = false;
        assert_eq!(other.try_to_bytes().unwrap()[8], 0x00);
        assert_ne!(bytes, other.try_to_bytes().unwrap());
    }

    #[test]
    fn start_reply_round_trips() {
        let r = PlayerStartReply {
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x07,
            input_status: InputStatus::InsufficientBitrate,
        };
        let bytes = r.try_to_bytes().unwrap();
        assert_eq!(bytes, [0x9F, 0xA0, 0x05, 0x02, 0x07, 0x02]);
        assert_eq!(PlayerStartReply::parse(&bytes).unwrap(), r);
    }

    #[test]
    fn play_req_round_trips() {
        let req = PlayerPlayReq {
            length_form: crate::length::LengthForm::Minimal,
            service_location: &[0xAA, 0xBB],
        };
        let bytes = req.try_to_bytes().unwrap();
        assert_eq!(bytes, [0x9F, 0xA0, 0x06, 0x04, 0x00, 0x02, 0xAA, 0xBB]);
        assert_eq!(PlayerPlayReq::parse(&bytes).unwrap(), req);
    }

    #[test]
    fn status_error_round_trips_and_bites() {
        let e = PlayerStatusError {
            reserved: Default::default(),
            length_form: crate::length::LengthForm::Minimal,
            valid_lts_id: true,
            lts_id: 0x09,
            player_status: PlayStatus::ContentBlocked,
        };
        let bytes = e.try_to_bytes().unwrap();
        // body=3: reserved+valid(01) LTS_id(09) play_status(03).
        assert_eq!(bytes, [0x9F, 0xA0, 0x07, 0x03, 0x01, 0x09, 0x03]);
        assert_eq!(PlayerStatusError::parse(&bytes).unwrap(), e);
        let mut other = e;
        other.valid_lts_id = false;
        assert_eq!(other.try_to_bytes().unwrap()[4], 0x00);
        assert_ne!(bytes, other.try_to_bytes().unwrap());
    }

    #[test]
    fn control_req_set_position_round_trips_and_bites() {
        let c = PlayerControlReq {
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x03,
            command: ControlCommand::SetPosition {
                seek_mode: SeekMode::Relative,
                seek_position: -1000,
            },
        };
        let bytes = c.try_to_bytes().unwrap();
        // body = LTS_id(03) cmd(01) seek_mode(01) seek_position(-1000 = FF FF FC 18).
        assert_eq!(bytes[0..4], [0x9F, 0xA0, 0x08, 0x07]);
        assert_eq!(bytes[4], 0x03);
        assert_eq!(bytes[5], 0x01); // Command set_position
        assert_eq!(bytes[6], 0x01); // seek_mode relative
        assert_eq!(&bytes[7..11], &(-1000i32).to_be_bytes());
        assert_eq!(PlayerControlReq::parse(&bytes).unwrap(), c);
        let mut other = c;
        other.command = ControlCommand::SetPosition {
            seek_mode: SeekMode::Absolute,
            seek_position: -1000,
        };
        assert_ne!(bytes, other.try_to_bytes().unwrap());
    }

    #[test]
    fn control_req_set_speed_round_trips() {
        let c = PlayerControlReq {
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x01,
            command: ControlCommand::SetSpeed { speed: -100 },
        };
        let bytes = c.try_to_bytes().unwrap();
        // body = LTS_id(01) cmd(02) speed(-100 = FF 9C).
        assert_eq!(bytes[0..4], [0x9F, 0xA0, 0x08, 0x04]);
        assert_eq!(bytes[4], 0x01);
        assert_eq!(bytes[5], 0x02);
        assert_eq!(&bytes[6..8], &(-100i16).to_be_bytes());
        assert_eq!(PlayerControlReq::parse(&bytes).unwrap(), c);
    }

    #[test]
    fn control_req_reserved_command_cannot_alias_or_lose_bytes() {
        let mut buf = [0u8; 32];
        for v in [0x01u8, 0x02] {
            let c = PlayerControlReq {
                length_form: crate::length::LengthForm::Minimal,
                lts_id: 1,
                command: ControlCommand::Reserved(v),
            };
            assert!(
                matches!(c.serialize_into(&mut buf), Err(Error::InvalidObject { .. })),
                "Reserved({v:#04X}) must not serialize a parameterless SetPosition/SetSpeed"
            );
        }
        // A genuinely reserved value round-trips.
        let ok = PlayerControlReq {
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 1,
            command: ControlCommand::Reserved(0x00),
        };
        assert_eq!(
            ok.try_to_bytes().unwrap(),
            [0x9F, 0xA0, 0x08, 0x02, 0x01, 0x00]
        );
        // ...but one that arrives with a payload is rejected, not truncated.
        let with_payload = [0x9F, 0xA0, 0x08, 0x03, 0x01, 0x00, 0xEE];
        assert!(matches!(
            &(PlayerControlReq::parse(&with_payload)),
            Err(crate::error::Error::InvalidObject { .. })
        ));
        // SetSpeed with a trailing byte is rejected too.
        let speed_pad = [0x9F, 0xA0, 0x08, 0x05, 0x01, 0x02, 0x00, 0x64, 0xEE];
        assert!(matches!(
            &(PlayerControlReq::parse(&speed_pad)),
            Err(crate::error::Error::InvalidObject { .. })
        ));
    }

    #[test]
    fn info_req_reply_round_trip() {
        let req = PlayerInfoReq {
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x05,
        };
        let rb = req.try_to_bytes().unwrap();
        assert_eq!(rb, [0x9F, 0xA0, 0x09, 0x01, 0x05]);
        assert_eq!(PlayerInfoReq::parse(&rb).unwrap(), req);

        let reply = PlayerInfoReply {
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x05,
            duration: 0xFFFF_FFFF,
            position: 0x0000_003C,
            speed: 100,
        };
        let bytes = reply.try_to_bytes().unwrap();
        // body = 11 = 0x0B.
        assert_eq!(bytes[0..4], [0x9F, 0xA0, 0x0A, 0x0B]);
        assert_eq!(bytes[4], 0x05);
        assert_eq!(&bytes[5..9], &[0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(&bytes[9..13], &[0x00, 0x00, 0x00, 0x3C]);
        assert_eq!(&bytes[13..15], &100i16.to_be_bytes());
        assert_eq!(PlayerInfoReply::parse(&bytes).unwrap(), reply);
    }

    #[test]
    fn stop_end_round_trip() {
        let stop = PlayerStop {
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x02,
        };
        assert_eq!(stop.try_to_bytes().unwrap(), [0x9F, 0xA0, 0x0B, 0x01, 0x02]);
        assert_eq!(
            PlayerStop::parse(&stop.try_to_bytes().unwrap()).unwrap(),
            stop
        );

        let end = PlayerEnd {
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x02,
        };
        assert_eq!(end.try_to_bytes().unwrap(), [0x9F, 0xA0, 0x0C, 0x01, 0x02]);
        assert_eq!(PlayerEnd::parse(&end.try_to_bytes().unwrap()).unwrap(), end);
    }

    #[test]
    fn asset_end_round_trips_and_reserved_is_7f() {
        let e = PlayerAssetEnd {
            reserved: Default::default(),
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x04,
            beginning: true,
        };
        let bytes = e.try_to_bytes().unwrap();
        // reserved(7)=0x7F, beginning=1 -> 0xFE | 0x01 = 0xFF.
        assert_eq!(bytes, [0x9F, 0xA0, 0x0D, 0x02, 0x04, 0xFF]);
        assert_eq!(PlayerAssetEnd::parse(&bytes).unwrap(), e);
        let other = PlayerAssetEnd {
            reserved: Default::default(),
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x04,
            beginning: false,
        };
        // reserved still 0x7F<<1 = 0xFE, beginning=0.
        assert_eq!(
            other.try_to_bytes().unwrap(),
            [0x9F, 0xA0, 0x0D, 0x02, 0x04, 0xFE]
        );
    }

    #[test]
    fn update_req_round_trips_two_byte_pmt() {
        let req = PlayerUpdateReq {
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x08,
            pmt: &[0x02, 0xB0],
        };
        let bytes = req.try_to_bytes().unwrap();
        // body = 3 + 2 = 5. LTS_id(08) PMT_length(00 02) 02 B0.
        assert_eq!(
            bytes,
            [0x9F, 0xA0, 0x0E, 0x05, 0x08, 0x00, 0x02, 0x02, 0xB0]
        );
        assert_eq!(PlayerUpdateReq::parse(&bytes).unwrap(), req);
    }

    #[test]
    fn update_reply_uses_9fa00f_not_start_reply_slip() {
        let r = PlayerUpdateReply {
            length_form: crate::length::LengthForm::Minimal,
            lts_id: 0x06,
            update_status: UpdateStatus::RequestRefused,
        };
        let bytes = r.try_to_bytes().unwrap();
        // The authoritative tag is 0x9FA00F, NOT the Table-69 0x9FA005 slip.
        assert_eq!(&bytes[0..3], &[0x9F, 0xA0, 0x0F]);
        assert_ne!(&bytes[0..3], &[0x9F, 0xA0, 0x05]); // not the start_reply slip tag
        assert_eq!(bytes, [0x9F, 0xA0, 0x0F, 0x02, 0x06, 0x01]);
        assert_eq!(PlayerUpdateReply::parse(&bytes).unwrap(), r);
        assert_eq!(tag::UPDATE_REPLY.as_u24(), 0x009F_A00F);
    }

    #[test]
    fn dispatch_routes_every_tag() {
        let cases: alloc::vec::Vec<alloc::vec::Vec<u8>> = alloc::vec![
            PlayerVerifyReq {
                length_form: crate::length::LengthForm::Minimal,
                service_location: &[]
            }
            .try_to_bytes()
            .unwrap(),
            PlayerVerifyReply {
                length_form: crate::length::LengthForm::Minimal,
                player_verify_status: PlayerVerifyStatus::Ok
            }
            .try_to_bytes()
            .unwrap(),
            PlayerCapabilitiesReq::default().try_to_bytes().unwrap(),
            PlayerCapabilitiesReply {
                length_form: crate::length::LengthForm::Minimal,
                component_types: alloc::vec![]
            }
            .try_to_bytes()
            .unwrap(),
            PlayerStartReq {
                reserved: Default::default(),
                length_form: crate::length::LengthForm::Minimal,
                input_max_bitrate: 0,
                output_max_bitrate: 0,
                linear_channel: false,
                pmt: &[]
            }
            .try_to_bytes()
            .unwrap(),
            PlayerStartReply {
                length_form: crate::length::LengthForm::Minimal,
                lts_id: 0,
                input_status: InputStatus::Ok
            }
            .try_to_bytes()
            .unwrap(),
            PlayerPlayReq {
                length_form: crate::length::LengthForm::Minimal,
                service_location: &[]
            }
            .try_to_bytes()
            .unwrap(),
            PlayerStatusError {
                reserved: Default::default(),
                length_form: crate::length::LengthForm::Minimal,
                valid_lts_id: false,
                lts_id: 0,
                player_status: PlayStatus::Unrecoverable
            }
            .try_to_bytes()
            .unwrap(),
            PlayerControlReq {
                length_form: crate::length::LengthForm::Minimal,
                lts_id: 0,
                command: ControlCommand::SetSpeed { speed: 0 }
            }
            .try_to_bytes()
            .unwrap(),
            PlayerInfoReq {
                length_form: crate::length::LengthForm::Minimal,
                lts_id: 0
            }
            .try_to_bytes()
            .unwrap(),
            PlayerInfoReply {
                length_form: crate::length::LengthForm::Minimal,
                lts_id: 0,
                duration: 0,
                position: 0,
                speed: 0
            }
            .try_to_bytes()
            .unwrap(),
            PlayerStop {
                length_form: crate::length::LengthForm::Minimal,
                lts_id: 0
            }
            .try_to_bytes()
            .unwrap(),
            PlayerEnd {
                length_form: crate::length::LengthForm::Minimal,
                lts_id: 0
            }
            .try_to_bytes()
            .unwrap(),
            PlayerAssetEnd {
                reserved: Default::default(),
                length_form: crate::length::LengthForm::Minimal,
                lts_id: 0,
                beginning: false
            }
            .try_to_bytes()
            .unwrap(),
            PlayerUpdateReq {
                length_form: crate::length::LengthForm::Minimal,
                lts_id: 0,
                pmt: &[0x00]
            }
            .try_to_bytes()
            .unwrap(),
            PlayerUpdateReply {
                length_form: crate::length::LengthForm::Minimal,
                lts_id: 0,
                update_status: UpdateStatus::Ok
            }
            .try_to_bytes()
            .unwrap(),
        ];
        for c in &cases {
            let parsed = CicamPlayerApdu::parse(c).unwrap();
            assert_eq!(&parsed.try_to_bytes().unwrap(), c);
        }
        // Unknown tag in the 0x9FA0xx space.
        assert!(matches!(
            CicamPlayerApdu::parse(&[0x9F, 0xA0, 0x7E, 0x00]),
            Err(Error::UnexpectedApduTag { .. })
        ));
    }
}
