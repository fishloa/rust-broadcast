//! The GoPro `udta` atoms that repeat settings GoPro's GPMF description names.
//!
//! A GoPro camera copies four of its global settings into `udta` as plain
//! atoms next to the `GPMF` atom ([`crate::gpmf`]): the firmware version
//! (`FIRM`, the `FMWR` setting), the lens serial number (`LENS`, `LINF`), the
//! camera information (`CAME`, `CINF`) and the media identifier (`MUID`).
//! Every committed capture carries them and, where its `GPMF` atom is present,
//! the values equal the settings' (`FIRM` the `FMWR` text, `LENS` the `LINF`
//! text and padding, `CAME` the `CINF` bytes). The layouts are recorded in
//! `private/specs-verified/gopro/isobmff/gpmf-defacto.md`.
//!
//! The camera's other atoms (`SETT`, `HMMT`, `BCID`, `GUMI`, `AMBA`) have no
//! published meaning and stay opaque children of the `udta`.

use alloc::string::String;
use alloc::vec::Vec;

use broadcast_core::Serialize;
use broadcast_core::len::need_out;

use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, write_box_header};
use crate::error::{Error, Result};

/// The GPMF telemetry atom.
pub const GPMF: [u8; BOX_TYPE_SIZE] = *b"GPMF";
/// The firmware version atom.
pub const FIRM: [u8; BOX_TYPE_SIZE] = *b"FIRM";
/// The lens serial number atom.
pub const LENS: [u8; BOX_TYPE_SIZE] = *b"LENS";
/// The camera information atom.
pub const CAME: [u8; BOX_TYPE_SIZE] = *b"CAME";
/// The media identifier atom.
pub const MUID: [u8; BOX_TYPE_SIZE] = *b"MUID";

/// Width of a camera information.
pub const CAMERA_INFO_LEN: usize = 16;
/// Width of a media identifier.
pub const MEDIA_UID_LEN: usize = 32;

/// A typed GoPro `udta` atom.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum GoProAtom {
    /// `FIRM`: the firmware version text, as carried.
    Firmware(String),
    /// `LENS`: the lens serial number, NUL-padded to a fixed field.
    LensSerial {
        /// The serial number text before the padding.
        serial: String,
        /// The width of the whole field on the wire, padding included.
        field_len: usize,
    },
    /// `CAME`: the camera information.
    CameraInfo([u8; CAMERA_INFO_LEN]),
    /// `MUID`: the media identifier.
    MediaUid([u8; MEDIA_UID_LEN]),
}

impl GoProAtom {
    /// A label for the atom.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Firmware(_) => "firmware version",
            Self::LensSerial { .. } => "lens serial number",
            Self::CameraInfo(_) => "camera information",
            Self::MediaUid(_) => "media identifier",
        }
    }

    /// The atom's four-character type.
    #[must_use]
    pub const fn four_cc(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Firmware(_) => FIRM,
            Self::LensSerial { .. } => LENS,
            Self::CameraInfo(_) => CAME,
            Self::MediaUid(_) => MUID,
        }
    }

    /// Parse the body of the atom whose type is `four_cc`, one of
    /// [`FIRM`], [`LENS`], [`CAME`] and [`MUID`].
    pub fn parse_body(four_cc: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<Self> {
        Ok(match four_cc {
            FIRM => Self::Firmware(utf8(body)?),
            LENS => {
                let text_len = body
                    .iter()
                    .position(|byte| *byte == 0)
                    .unwrap_or(body.len());
                let (text, padding) = body.split_at(text_len);
                if padding.iter().any(|byte| *byte != 0) {
                    return Err(Error::InvalidInput("a LENS atom's padding is not zero"));
                }
                Self::LensSerial {
                    serial: utf8(text)?,
                    field_len: body.len(),
                }
            }
            CAME => Self::CameraInfo(
                body.try_into()
                    .map_err(|_| Error::InvalidInput("a CAME atom is not sixteen bytes"))?,
            ),
            MUID => Self::MediaUid(
                body.try_into()
                    .map_err(|_| Error::InvalidInput("a MUID atom is not thirty-two bytes"))?,
            ),
            _ => {
                return Err(Error::UnexpectedBox {
                    expected: "a GoPro udta atom",
                });
            }
        })
    }

    fn body_len(&self) -> usize {
        match self {
            Self::Firmware(text) => text.len(),
            Self::LensSerial { serial, field_len } => (*field_len).max(serial.len()),
            Self::CameraInfo(_) => CAMERA_INFO_LEN,
            Self::MediaUid(_) => MEDIA_UID_LEN,
        }
    }
}

fn utf8(bytes: &[u8]) -> Result<String> {
    core::str::from_utf8(bytes)
        .map(String::from)
        .map_err(|_| Error::InvalidInput("a GoPro text atom is not UTF-8"))
}

impl Serialize for GoProAtom {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "GoPro atom")?;
        let mut cursor = write_box_header(buf, &self.four_cc(), need)?;
        let mut body: Vec<u8> = Vec::with_capacity(self.body_len());
        match self {
            Self::Firmware(text) => body.extend_from_slice(text.as_bytes()),
            Self::LensSerial { serial, field_len } => {
                body.extend_from_slice(serial.as_bytes());
                body.resize((*field_len).max(serial.len()), 0);
            }
            Self::CameraInfo(id) => body.extend_from_slice(id),
            Self::MediaUid(id) => body.extend_from_slice(id),
        }
        buf[cursor..cursor + body.len()].copy_from_slice(&body);
        cursor += body.len();
        Ok(cursor)
    }
}

broadcast_core::impl_spec_display!(GoProAtom);
