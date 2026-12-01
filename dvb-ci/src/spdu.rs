//! Session Protocol Data Unit (SPDU) framing — ETSI EN 50221 §7.2.4-7.2.7,
//! Tables 4-14 (PDF pp. 19-23).
//!
//! An SPDU is a one-byte `spdu_tag`, a [`length_field`](crate::length) coding
//! the length of the *session object value* (NOT any following APDUs), and that
//! value. Only `session_number` (tag `90`) is followed by an SPDU body of
//! APDUs; this module models the session-management objects and the
//! `session_number` header (the trailing APDU body is the caller's, parsed with
//! [`AnyApdu`](crate::AnyApdu)).
//!
//! Each object's `Parse`/`Serialize` covers the whole SPDU header
//! (`spdu_tag` + `length_field` + value); lengths are computed from content.

use crate::error::{Error, Result};
use crate::length::{self, LengthForm};
use crate::resource::ResourceId;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// `spdu_tag` values — Table 14 (p. 23). One byte each.
pub mod tags {
    /// `Tsession_number` = `90`.
    pub const SESSION_NUMBER: u8 = 0x90;
    /// `Topen_session_request` = `91`.
    pub const OPEN_SESSION_REQUEST: u8 = 0x91;
    /// `Topen_session_response` = `92`.
    pub const OPEN_SESSION_RESPONSE: u8 = 0x92;
    /// `Tcreate_session` = `93`.
    pub const CREATE_SESSION: u8 = 0x93;
    /// `Tcreate_session_response` = `94`.
    pub const CREATE_SESSION_RESPONSE: u8 = 0x94;
    /// `Tclose_session_request` = `95`.
    pub const CLOSE_SESSION_REQUEST: u8 = 0x95;
    /// `Tclose_session_response` = `96`.
    pub const CLOSE_SESSION_RESPONSE: u8 = 0x96;
}

/// `session_status` values — Tables 7 (open/create) and 12 (close), pp. 20-22.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SessionStatus {
    /// `00` — session opened / closed as required.
    Ok,
    /// `F0` — resource non-existent (open/create), or session_nb not allocated
    /// (close).
    ResourceNonExistent,
    /// `F1` — resource exists but unavailable.
    ResourceUnavailable,
    /// `F2` — resource exists but version lower than requested.
    ResourceVersionTooLow,
    /// `F3` — resource busy.
    ResourceBusy,
    /// Any other value (reserved).
    Reserved(u8),
}

impl SessionStatus {
    /// Decode a `session_status` byte.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x00 => Self::Ok,
            0xF0 => Self::ResourceNonExistent,
            0xF1 => Self::ResourceUnavailable,
            0xF2 => Self::ResourceVersionTooLow,
            0xF3 => Self::ResourceBusy,
            other => Self::Reserved(other),
        }
    }
    /// Wire byte.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Ok => 0x00,
            Self::ResourceNonExistent => 0xF0,
            Self::ResourceUnavailable => 0xF1,
            Self::ResourceVersionTooLow => 0xF2,
            Self::ResourceBusy => 0xF3,
            Self::Reserved(v) => v,
        }
    }
    /// Spec token, or `"reserved"`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::ResourceNonExistent => "resource_non_existent",
            Self::ResourceUnavailable => "resource_unavailable",
            Self::ResourceVersionTooLow => "resource_version_too_low",
            Self::ResourceBusy => "resource_busy",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(SessionStatus, Reserved);

// --- shared SPDU header helpers ---

fn parse_spdu_header<'a>(
    bytes: &'a [u8],
    expected: u8,
    what: &'static str,
) -> Result<(LengthForm, &'a [u8])> {
    let first = *bytes.first().ok_or(Error::BufferTooShort(
        broadcast_core::error::BufferTooShort {
            need: 1,
            have: 0,
            what,
        },
    ))?;
    if first != expected {
        return Err(Error::UnexpectedSpduTag {
            got: first,
            expected,
            what,
        });
    }
    let (len, hdr, form) = length::decode_form(&bytes[1..])?;
    let start = 1 + hdr;
    let end = start + len;
    if bytes.len() < end {
        return Err(Error::LengthMismatch(
            broadcast_core::error::LengthMismatch {
                what,
                declared: len,
                actual: bytes.len().saturating_sub(start),
            },
        ));
    }
    Ok((form, &bytes[start..end]))
}

fn parse_spdu_fixed<'a>(
    bytes: &'a [u8],
    expected: u8,
    value_len: usize,
    what: &'static str,
) -> Result<(LengthForm, &'a [u8])> {
    let (form, value) = parse_spdu_header(bytes, expected, what)?;
    if value.len() != value_len {
        return Err(Error::InvalidObject {
            what,
            reason: "value length is fixed by the object definition",
        });
    }
    Ok((form, value))
}

fn spdu_len(value_len: usize, form: LengthForm) -> usize {
    1 + length::encoded_len_with(value_len, form) + value_len
}

fn write_spdu_header(tag: u8, value_len: usize, form: LengthForm, buf: &mut [u8]) -> Result<usize> {
    let total = spdu_len(value_len, form);
    need_out(buf, total, "write_spdu_header")?;
    buf[0] = tag;
    let n = length::encode_with(value_len, form, &mut buf[1..])?;
    Ok(1 + n)
}

/// `open_session_request()` (Table 5) — module → host, `length=4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct OpenSessionRequest {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// The requested `resource_identifier()`.
    pub resource: ResourceId,
}

impl<'a> Parse<'a> for OpenSessionRequest {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, v) = parse_spdu_fixed(
            bytes,
            tags::OPEN_SESSION_REQUEST,
            ResourceId::LEN,
            "open_session_request",
        )?;
        Ok(Self {
            length_form,
            resource: ResourceId::parse(v)?,
        })
    }
}
impl Serialize for OpenSessionRequest {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        spdu_len(ResourceId::LEN, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let pos = write_spdu_header(
            tags::OPEN_SESSION_REQUEST,
            ResourceId::LEN,
            self.length_form,
            buf,
        )?;
        let n = self.resource.serialize_into(&mut buf[pos..])?;
        Ok(pos + n)
    }
}

/// `open_session_response()` (Table 6) — host → module, `length=7`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct OpenSessionResponse {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `session_status`.
    pub status: SessionStatus,
    /// The `resource_identifier()`.
    pub resource: ResourceId,
    /// `session_nb` (0 reserved; meaningless when status != ok).
    pub session_nb: u16,
}

/// Bytes of `session_nb`.
const SESSION_NB_LEN: usize = core::mem::size_of::<u16>();
/// Bytes of a `resource_identifier()`.
const RESOURCE_ID_LEN: usize = core::mem::size_of::<u32>();
/// Offset of `session_status` within a session-response body.
const SESSION_STATUS_OFFSET: usize = 0;
/// Offset of `resource_identifier()` within a session-response body.
const RESOURCE_ID_OFFSET: usize = 1;
/// Offset of `session_nb` within a session-response body.
const SESSION_NB_OFFSET: usize = RESOURCE_ID_OFFSET + RESOURCE_ID_LEN;
/// Body length of `open_session_response()` / `create_session_response()`:
/// status + resource_identifier + session_nb.
const SESSION_RESPONSE_BODY_LEN: usize = 1 + RESOURCE_ID_LEN + SESSION_NB_LEN;
/// Body length of `create_session()`: resource_identifier + session_nb.
const CREATE_SESSION_BODY_LEN: usize = RESOURCE_ID_LEN + SESSION_NB_LEN;
/// Body length of `close_session_response()`: status + session_nb.
const CLOSE_SESSION_RESPONSE_BODY_LEN: usize = 1 + SESSION_NB_LEN;

impl<'a> Parse<'a> for OpenSessionResponse {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, v) = parse_spdu_fixed(
            bytes,
            tags::OPEN_SESSION_RESPONSE,
            SESSION_RESPONSE_BODY_LEN,
            "open_session_response",
        )?;
        Ok(Self {
            length_form,
            status: SessionStatus::from_u8(v[SESSION_STATUS_OFFSET]),
            resource: ResourceId::parse(&v[RESOURCE_ID_OFFSET..SESSION_NB_OFFSET])?,
            session_nb: broadcast_core::wire::Reader::at(v, SESSION_NB_OFFSET).u16("session_nb")?,
        })
    }
}
impl Serialize for OpenSessionResponse {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        spdu_len(SESSION_RESPONSE_BODY_LEN, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut pos = write_spdu_header(
            tags::OPEN_SESSION_RESPONSE,
            SESSION_RESPONSE_BODY_LEN,
            self.length_form,
            buf,
        )?;
        buf[pos] = self.status.to_u8();
        pos += 1;
        pos += self.resource.serialize_into(&mut buf[pos..])?;
        buf[pos..pos + SESSION_NB_LEN].copy_from_slice(&self.session_nb.to_be_bytes());
        Ok(pos + SESSION_NB_LEN)
    }
}

/// `create_session()` (Table 8) — host → module, `length=6`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CreateSession {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// The `resource_identifier()`.
    pub resource: ResourceId,
    /// `session_nb` allocated for the session.
    pub session_nb: u16,
}

impl<'a> Parse<'a> for CreateSession {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, v) = parse_spdu_fixed(
            bytes,
            tags::CREATE_SESSION,
            CREATE_SESSION_BODY_LEN,
            "create_session",
        )?;
        Ok(Self {
            length_form,
            resource: ResourceId::parse(&v[..RESOURCE_ID_LEN])?,
            session_nb: broadcast_core::wire::Reader::at(v, RESOURCE_ID_LEN).u16("session_nb")?,
        })
    }
}
impl Serialize for CreateSession {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        spdu_len(CREATE_SESSION_BODY_LEN, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut pos = write_spdu_header(
            tags::CREATE_SESSION,
            CREATE_SESSION_BODY_LEN,
            self.length_form,
            buf,
        )?;
        pos += self.resource.serialize_into(&mut buf[pos..])?;
        buf[pos..pos + SESSION_NB_LEN].copy_from_slice(&self.session_nb.to_be_bytes());
        Ok(pos + SESSION_NB_LEN)
    }
}

/// `create_session_response()` (Table 9) — module → host, `length=7`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CreateSessionResponse {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `session_status`.
    pub status: SessionStatus,
    /// The `resource_identifier()`.
    pub resource: ResourceId,
    /// `session_nb` (equals the create_session it replies to).
    pub session_nb: u16,
}

impl<'a> Parse<'a> for CreateSessionResponse {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, v) = parse_spdu_fixed(
            bytes,
            tags::CREATE_SESSION_RESPONSE,
            SESSION_RESPONSE_BODY_LEN,
            "create_session_response",
        )?;
        Ok(Self {
            length_form,
            status: SessionStatus::from_u8(v[SESSION_STATUS_OFFSET]),
            resource: ResourceId::parse(&v[RESOURCE_ID_OFFSET..SESSION_NB_OFFSET])?,
            session_nb: broadcast_core::wire::Reader::at(v, SESSION_NB_OFFSET).u16("session_nb")?,
        })
    }
}
impl Serialize for CreateSessionResponse {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        spdu_len(SESSION_RESPONSE_BODY_LEN, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut pos = write_spdu_header(
            tags::CREATE_SESSION_RESPONSE,
            SESSION_RESPONSE_BODY_LEN,
            self.length_form,
            buf,
        )?;
        buf[pos] = self.status.to_u8();
        pos += 1;
        pos += self.resource.serialize_into(&mut buf[pos..])?;
        buf[pos..pos + SESSION_NB_LEN].copy_from_slice(&self.session_nb.to_be_bytes());
        Ok(pos + SESSION_NB_LEN)
    }
}

/// `close_session_request()` (Table 10) — `length=2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CloseSessionRequest {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `session_nb` to close.
    pub session_nb: u16,
}

impl<'a> Parse<'a> for CloseSessionRequest {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, v) = parse_spdu_fixed(
            bytes,
            tags::CLOSE_SESSION_REQUEST,
            SESSION_NB_LEN,
            "close_session_request",
        )?;
        Ok(Self {
            length_form,
            session_nb: broadcast_core::wire::Reader::at(v, 0).u16("session_nb")?,
        })
    }
}
impl Serialize for CloseSessionRequest {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        spdu_len(SESSION_NB_LEN, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let pos = write_spdu_header(
            tags::CLOSE_SESSION_REQUEST,
            SESSION_NB_LEN,
            self.length_form,
            buf,
        )?;
        buf[pos..pos + SESSION_NB_LEN].copy_from_slice(&self.session_nb.to_be_bytes());
        Ok(pos + SESSION_NB_LEN)
    }
}

/// `close_session_response()` (Table 11) — `length=3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CloseSessionResponse {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `session_status` (Table 12 values).
    pub status: SessionStatus,
    /// `session_nb` that was closed.
    pub session_nb: u16,
}

impl<'a> Parse<'a> for CloseSessionResponse {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, v) = parse_spdu_fixed(
            bytes,
            tags::CLOSE_SESSION_RESPONSE,
            CLOSE_SESSION_RESPONSE_BODY_LEN,
            "close_session_response",
        )?;
        Ok(Self {
            length_form,
            status: SessionStatus::from_u8(v[0]),
            session_nb: broadcast_core::wire::Reader::at(v, 1).u16("session_nb")?,
        })
    }
}
impl Serialize for CloseSessionResponse {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        spdu_len(CLOSE_SESSION_RESPONSE_BODY_LEN, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut pos = write_spdu_header(
            tags::CLOSE_SESSION_RESPONSE,
            CLOSE_SESSION_RESPONSE_BODY_LEN,
            self.length_form,
            buf,
        )?;
        buf[pos] = self.status.to_u8();
        pos += 1;
        buf[pos..pos + SESSION_NB_LEN].copy_from_slice(&self.session_nb.to_be_bytes());
        Ok(pos + SESSION_NB_LEN)
    }
}

/// `session_number()` (Table 13) — `length=2`. Precedes an SPDU body of APDUs;
/// this models only the header (the trailing APDU body is parsed separately by
/// the caller with [`AnyApdu`](crate::AnyApdu)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SessionNumber {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`] for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// `session_nb` the following APDUs belong to.
    pub session_nb: u16,
}

impl SessionNumber {
    /// Header length in bytes of the *minimally coded* header (`spdu_tag` +
    /// 1-byte `length_field=2` + `session_nb`). A header whose `length_field`
    /// was coded in a longer form is longer: use [`header_len`](Self::header_len)
    /// to find where the trailing APDU body begins.
    pub const HEADER_LEN: usize = 4;

    /// Length in bytes of *this* header as parsed/serialized (honouring its
    /// [`length_form`](Self::length_form)) = the offset at which the trailing
    /// APDU body begins.
    #[must_use]
    pub fn header_len(&self) -> usize {
        1 + length::encoded_len_with(SESSION_NB_LEN, self.length_form) + SESSION_NB_LEN
    }
}

impl<'a> Parse<'a> for SessionNumber {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        // session_number is followed by an APDU body; only the value (length=2)
        // belongs to the SPDU header, so we read exactly that and ignore any
        // trailing APDU bytes.
        let (length_form, v) = parse_spdu_fixed(
            bytes,
            tags::SESSION_NUMBER,
            SESSION_NB_LEN,
            "session_number",
        )?;
        Ok(Self {
            length_form,
            session_nb: broadcast_core::wire::Reader::at(v, 0).u16("session_nb")?,
        })
    }
}
impl Serialize for SessionNumber {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        spdu_len(SESSION_NB_LEN, self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let pos = write_spdu_header(tags::SESSION_NUMBER, SESSION_NB_LEN, self.length_form, buf)?;
        buf[pos..pos + SESSION_NB_LEN].copy_from_slice(&self.session_nb.to_be_bytes());
        Ok(pos + SESSION_NB_LEN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::CONDITIONAL_ACCESS_SUPPORT;

    #[test]
    fn open_session_request_round_trip() {
        let o = OpenSessionRequest {
            length_form: crate::length::LengthForm::Minimal,
            resource: CONDITIONAL_ACCESS_SUPPORT,
        };
        let bytes = o.try_to_bytes().unwrap();
        assert_eq!(bytes, [0x91, 0x04, 0x00, 0x03, 0x00, 0x41]);
        assert_eq!(OpenSessionRequest::parse(&bytes).unwrap(), o);
    }

    #[test]
    fn open_session_response_round_trip() {
        let o = OpenSessionResponse {
            length_form: crate::length::LengthForm::Minimal,
            status: SessionStatus::Ok,
            resource: CONDITIONAL_ACCESS_SUPPORT,
            session_nb: 0x0102,
        };
        let bytes = o.try_to_bytes().unwrap();
        assert_eq!(bytes[0], tags::OPEN_SESSION_RESPONSE);
        assert_eq!(bytes[1], 0x07);
        let parsed = OpenSessionResponse::parse(&bytes).unwrap();
        assert_eq!(parsed, o);
        assert_eq!(parsed.status.name(), "ok");
    }

    #[test]
    fn create_session_round_trip() {
        let c = CreateSession {
            length_form: crate::length::LengthForm::Minimal,
            resource: CONDITIONAL_ACCESS_SUPPORT,
            session_nb: 5,
        };
        let bytes = c.try_to_bytes().unwrap();
        assert_eq!(bytes[1], 0x06);
        assert_eq!(CreateSession::parse(&bytes).unwrap(), c);
    }

    #[test]
    fn create_session_response_round_trip() {
        let c = CreateSessionResponse {
            length_form: crate::length::LengthForm::Minimal,
            status: SessionStatus::ResourceBusy,
            resource: CONDITIONAL_ACCESS_SUPPORT,
            session_nb: 5,
        };
        let bytes = c.try_to_bytes().unwrap();
        let parsed = CreateSessionResponse::parse(&bytes).unwrap();
        assert_eq!(parsed, c);
        assert_eq!(parsed.status.name(), "resource_busy");
    }

    #[test]
    fn close_session_round_trips() {
        let req = CloseSessionRequest {
            length_form: crate::length::LengthForm::Minimal,
            session_nb: 0x00FF,
        };
        assert_eq!(req.try_to_bytes().unwrap(), [0x95, 0x02, 0x00, 0xFF]);
        assert_eq!(
            CloseSessionRequest::parse(&req.try_to_bytes().unwrap()).unwrap(),
            req
        );

        let resp = CloseSessionResponse {
            length_form: crate::length::LengthForm::Minimal,
            status: SessionStatus::Ok,
            session_nb: 0x00FF,
        };
        assert_eq!(resp.try_to_bytes().unwrap(), [0x96, 0x03, 0x00, 0x00, 0xFF]);
        assert_eq!(
            CloseSessionResponse::parse(&resp.try_to_bytes().unwrap()).unwrap(),
            resp
        );
    }

    #[test]
    fn session_number_round_trip_and_header_len() {
        let sn = SessionNumber {
            length_form: crate::length::LengthForm::Minimal,
            session_nb: 0x1234,
        };
        let bytes = sn.try_to_bytes().unwrap();
        assert_eq!(bytes, [0x90, 0x02, 0x12, 0x34]);
        assert_eq!(bytes.len(), SessionNumber::HEADER_LEN);
        // Parses fine even with a trailing APDU body.
        let mut with_body = bytes.to_vec();
        with_body.extend_from_slice(&[0x9F, 0x80, 0x30, 0x00]);
        assert_eq!(SessionNumber::parse(&with_body).unwrap(), sn);
    }

    #[test]
    fn mutating_session_nb_changes_bytes() {
        let req = CloseSessionRequest {
            length_form: crate::length::LengthForm::Minimal,
            session_nb: 1,
        };
        let a = req.try_to_bytes().unwrap();
        let b = CloseSessionRequest {
            length_form: crate::length::LengthForm::Minimal,
            session_nb: 2,
        }
        .try_to_bytes()
        .unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn rejects_wrong_tag() {
        assert!(matches!(
            OpenSessionRequest::parse(&[0x92, 0x04, 0, 0, 0, 0]),
            Err(Error::UnexpectedSpduTag { .. })
        ));
    }

    /// Rewrite the `length_field` of an SPDU wire (1-byte tag + minimal
    /// length) into the long form with `octets` length octets.
    fn widen(wire: &[u8], octets: usize) -> alloc::vec::Vec<u8> {
        let (value, hdr) = length::decode(&wire[1..]).unwrap();
        let mut out = alloc::vec![wire[0], 0x80 | octets as u8];
        for i in (0..octets).rev() {
            out.push((value >> (8 * i)) as u8);
        }
        out.extend_from_slice(&wire[1 + hdr..]);
        out
    }

    /// r10-W-4: every SPDU parses a non-minimal `length_field` (`81 NN`,
    /// `82 00 NN`, `83 00 00 NN`, `84 00 00 00 NN`) and re-serializes the
    /// exact bytes; a hand-built value is minimal.
    #[test]
    fn every_spdu_round_trips_each_length_form_byte_exactly() {
        macro_rules! spdu_forms {
            ($ty:ty, $wire:expr) => {{
                let wire: &[u8] = &$wire;
                assert_eq!(<$ty>::parse(wire).unwrap().try_to_bytes().unwrap(), wire);
                for octets in 1..=4 {
                    let wide = widen(wire, octets);
                    let parsed = <$ty>::parse(&wide).unwrap();
                    assert_eq!(
                        parsed.try_to_bytes().unwrap(),
                        wide,
                        "{} {octets}-octet form",
                        stringify!($ty)
                    );
                    assert_ne!(parsed, <$ty>::parse(wire).unwrap());
                }
            }};
        }
        spdu_forms!(OpenSessionRequest, [0x91, 0x04, 0x00, 0x03, 0x00, 0x41]);
        spdu_forms!(
            OpenSessionResponse,
            [0x92, 0x07, 0x00, 0x00, 0x03, 0x00, 0x41, 0x01, 0x02]
        );
        spdu_forms!(
            CreateSession,
            [0x93, 0x06, 0x00, 0x03, 0x00, 0x41, 0x01, 0x02]
        );
        spdu_forms!(
            CreateSessionResponse,
            [0x94, 0x07, 0x00, 0x00, 0x03, 0x00, 0x41, 0x01, 0x02]
        );
        spdu_forms!(CloseSessionRequest, [0x95, 0x02, 0x01, 0x02]);
        spdu_forms!(CloseSessionResponse, [0x96, 0x03, 0x00, 0x01, 0x02]);
        spdu_forms!(SessionNumber, [0x90, 0x02, 0x01, 0x02]);
    }

    #[test]
    fn session_number_header_len_follows_the_length_form() {
        let minimal = SessionNumber::parse(&[0x90, 0x02, 0x00, 0x03]).unwrap();
        assert_eq!(minimal.header_len(), SessionNumber::HEADER_LEN);
        let long = SessionNumber::parse(&[0x90, 0x82, 0x00, 0x02, 0x00, 0x03]).unwrap();
        assert_eq!(long.header_len(), 6);
        assert_eq!(long.session_nb, 3);
    }

    /// Every session PDU reports the bytes it actually wrote: the return of
    /// `serialize_into` equals `serialized_len()`, the produced slice length
    /// and `try_to_bytes()` (audit 23). The value-2 objects use the one-octet
    /// long form so `pos + n` and `pos * n` differ there too.
    #[test]
    fn serialize_into_return_equals_serialized_len() {
        let long1 = crate::length::LengthForm::Long { octets: 1 };
        let mut buf = [0u8; 32];
        macro_rules! contract {
            ($value:expr) => {{
                let value = $value;
                let n = value.serialize_into(&mut buf).unwrap();
                assert_eq!(n, value.serialized_len(), "{}", stringify!($value));
                assert_eq!(&buf[..n], value.try_to_bytes().unwrap().as_slice());
            }};
        }
        contract!(OpenSessionRequest {
            length_form: crate::length::LengthForm::Minimal,
            resource: CONDITIONAL_ACCESS_SUPPORT,
        });
        contract!(OpenSessionResponse {
            length_form: crate::length::LengthForm::Minimal,
            status: SessionStatus::Ok,
            resource: CONDITIONAL_ACCESS_SUPPORT,
            session_nb: 0x0102,
        });
        contract!(CreateSession {
            length_form: crate::length::LengthForm::Minimal,
            resource: CONDITIONAL_ACCESS_SUPPORT,
            session_nb: 0x0102,
        });
        contract!(CreateSessionResponse {
            length_form: crate::length::LengthForm::Minimal,
            status: SessionStatus::ResourceBusy,
            resource: CONDITIONAL_ACCESS_SUPPORT,
            session_nb: 0x0102,
        });
        contract!(CloseSessionRequest {
            length_form: long1,
            session_nb: 0x0102,
        });
        contract!(CloseSessionResponse {
            length_form: crate::length::LengthForm::Minimal,
            status: SessionStatus::Ok,
            session_nb: 0x0102,
        });
        contract!(SessionNumber {
            length_form: long1,
            session_nb: 0x0102,
        });
    }
}
