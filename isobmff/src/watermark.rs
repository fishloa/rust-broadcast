//! ETSI TS 104 002 V1.1.1 clause 5.5.3.4: the `wmpi` WMPaceInfoBox.
//! Transcription:
//! `private/specs-verified/dash/isobmff/mp4ra-boxes-2026-12-08.md`.
//!
//! The payload is the 40-bit `WMPaceInfo()` of clause 5.5.2: `version`
//! and `variant` bytes, then `emulation_1`(1) + `position`(15), then
//! `emulation_2`(1) + `firstpart`(1) + `lastpart`(1) + `reserved`(5).
//! The reserved field is carried verbatim, and every bit field is written
//! through the crate's fit helpers so an over-wide value cannot wrap into
//! a neighbouring field.
//!
//! Spec-only: implemented from ETSI TS 104 002 V1.1.1, not yet verified
//! against a real file.

use broadcast_core::len::{fit_mask, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::error::{Error, Result};

/// `wmpi`, the WMPaceInfoBox (clause 5.5.3.4).
pub const WMPI: [u8; BOX_TYPE_SIZE] = *b"wmpi";

const BODY_LEN: usize = 5;
const PACKED_OFFSET: usize = 2;
const TAIL_OFFSET: usize = 4;
const EMULATION_1_MASK: u16 = 0x8000;
const EMULATION_1_SHIFT: u32 = 15;
const EMULATION_2_BIT: u8 = 0x80;
const POSITION_MASK: u16 = 0x7FFF;
const FIRST_PART_BIT: u8 = 0x40;
const LAST_PART_BIT: u8 = 0x20;
const RESERVED_MASK: u8 = 0x1F;

/// `WMPaceInfo` / `WMPaceInfoBox` (ETSI TS 104 002 clause 5.5.3.4).
///
/// Spec-only: implemented from ETSI TS 104 002 V1.1.1, not yet verified against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct WMPaceInfoBox {
    version: u8,
    variant: u8,
    emulation_1: bool,
    position: u16,
    emulation_2: bool,
    firstpart: bool,
    lastpart: bool,
    reserved: u8,
}

impl WMPaceInfoBox {
    /// Build a pace info from its version and variant. `emulation_1` and
    /// `emulation_2` start set, as TS 104 002 5.5.2 requires; the other bit
    /// fields start at false/zero. Each has a `with_*` setter that checks its
    /// width.
    #[must_use]
    pub const fn new(version: u8, variant: u8) -> Self {
        Self {
            version,
            variant,
            emulation_1: true,
            position: 0,
            emulation_2: true,
            firstpart: false,
            lastpart: false,
            reserved: 0,
        }
    }

    /// Set `emulation_1`.
    #[must_use]
    pub fn with_emulation_1(mut self, emulation_1: bool) -> Self {
        self.emulation_1 = emulation_1;
        self
    }

    /// Set `position`, which occupies 15 bits.
    ///
    /// # Errors
    /// A `position` wider than 15 bits.
    pub fn with_position(mut self, position: u16) -> Result<Self> {
        fit_mask(position, POSITION_MASK, "position")?;
        self.position = position;
        Ok(self)
    }

    /// Set `emulation_2`.
    #[must_use]
    pub fn with_emulation_2(mut self, emulation_2: bool) -> Self {
        self.emulation_2 = emulation_2;
        self
    }

    /// Set `firstpart`.
    #[must_use]
    pub fn with_firstpart(mut self, firstpart: bool) -> Self {
        self.firstpart = firstpart;
        self
    }

    /// Set `lastpart`.
    #[must_use]
    pub fn with_lastpart(mut self, lastpart: bool) -> Self {
        self.lastpart = lastpart;
        self
    }

    /// Set `reserved`, which occupies five bits.
    ///
    /// # Errors
    /// A `reserved` wider than five bits.
    pub fn with_reserved(mut self, reserved: u8) -> Result<Self> {
        fit_mask(reserved, RESERVED_MASK, "reserved")?;
        self.reserved = reserved;
        Ok(self)
    }

    /// `version`; 1 for this document.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// `variant`, the A/B variant id.
    #[must_use]
    pub const fn variant(&self) -> u8 {
        self.variant
    }

    /// `emulation_1`, set to 1 to prevent start-code emulation.
    #[must_use]
    pub const fn emulation_1(&self) -> bool {
        self.emulation_1
    }

    /// `position`, the zero-based index in the watermark pattern.
    #[must_use]
    pub const fn position(&self) -> u16 {
        self.position
    }

    /// `emulation_2`, set to 1 to prevent start-code emulation.
    #[must_use]
    pub const fn emulation_2(&self) -> bool {
        self.emulation_2
    }

    /// `firstpart`: this is the first segment with this position.
    #[must_use]
    pub const fn firstpart(&self) -> bool {
        self.firstpart
    }

    /// `lastpart`: this is the last segment with this position.
    #[must_use]
    pub const fn lastpart(&self) -> bool {
        self.lastpart
    }

    /// `reserved` (5 bits), carried as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }
}

impl<'a> Parse<'a> for WMPaceInfoBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != WMPI {
            return Err(Error::UnexpectedBox { expected: "wmpi" });
        }
        if item.body.len() != BODY_LEN {
            return Err(Error::InvalidInput("wmpi body must be five bytes"));
        }
        let mut reader = Reader::at(item.body, PACKED_OFFSET);
        let packed = reader.u16("emulation_1 + position")?;
        let tail = item.body[TAIL_OFFSET];
        Ok(Self {
            version: item.body[0],
            variant: item.body[1],
            emulation_1: packed & EMULATION_1_MASK != 0,
            position: packed & POSITION_MASK,
            emulation_2: tail & EMULATION_2_BIT != 0,
            firstpart: tail & FIRST_PART_BIT != 0,
            lastpart: tail & LAST_PART_BIT != 0,
            reserved: tail & RESERVED_MASK,
        })
    }
}

impl Serialize for WMPaceInfoBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + BODY_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "WMPaceInfoBox")?;
        let mut cursor = write_box_header(buf, &WMPI, need)?;
        buf[cursor] = self.version;
        buf[cursor + 1] = self.variant;
        let position = fit_mask(u64::from(self.position), POSITION_MASK as u64, "position")? as u16;
        let emulation = u16::from(self.emulation_1) << EMULATION_1_SHIFT;
        let packed = emulation | position;
        buf[cursor + PACKED_OFFSET..cursor + TAIL_OFFSET].copy_from_slice(&packed.to_be_bytes());
        let reserved = fit_mask(u64::from(self.reserved), RESERVED_MASK as u64, "reserved")? as u8;
        buf[cursor + TAIL_OFFSET] = if self.emulation_2 { EMULATION_2_BIT } else { 0 }
            | if self.firstpart { FIRST_PART_BIT } else { 0 }
            | if self.lastpart { LAST_PART_BIT } else { 0 }
            | reserved;
        cursor += BODY_LEN;
        Ok(cursor)
    }
}
