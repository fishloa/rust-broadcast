//! HDR Vivid box `cuvv` — T/UWA 005.2-1-2026 clause 7.2, Table 7.
//! Transcription:
//! `private/specs-verified/uwa/isobmff/mp4ra-boxes-2026-12-08.md`.
//!
//! `CUVVConfigurationBox` is a plain box inside the VisualSampleEntry of
//! the video track. Its payload is 22 bytes: `cuva_version_map`,
//! `terminal_provide_code`, `terminal_provide_oriented_code` (16 bits
//! each) and four reserved 32-bit words. The reserved words are carried as
//! read. The values in the standard's table are examples except
//! `terminal_provide_code = 0x0004`, so no other value is constrained here.
//!
//! Spec-only: implemented from T/UWA 005.2-1:2026, not yet verified against
//! a real file.

use broadcast_core::len::need_out;
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::error::{Error, Result};

/// `cuvv`, the CUVVConfigurationBox (Table 7).
pub const CUVV: [u8; BOX_TYPE_SIZE] = *b"cuvv";

const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
const RESERVED_WORDS: usize = 4;
const BODY_LEN: usize = U16_LEN * 3 + U32_LEN * RESERVED_WORDS;

/// `CUVVConfigurationBox` — T/UWA 005.2-1:2026 Table 7.
///
/// Spec-only: implemented from T/UWA 005.2-1:2026, not yet verified against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CuvvConfigurationBox {
    /// `cuva_version_map`: one bit per supported HDR Vivid version.
    cuva_version_map: u16,
    /// `terminal_provide_code`; the standard states 0x0004.
    terminal_provide_code: u16,
    /// `terminal_provide_oriented_code`: the highest version in the stream.
    terminal_provide_oriented_code: u16,
    /// The four reserved 32-bit words, carried as read.
    reserved: [u32; RESERVED_WORDS],
}

impl CuvvConfigurationBox {
    /// Build a `cuvv` from every field of Table 7.
    #[must_use]
    pub const fn new(
        cuva_version_map: u16,
        terminal_provide_code: u16,
        terminal_provide_oriented_code: u16,
        reserved: [u32; RESERVED_WORDS],
    ) -> Self {
        Self {
            cuva_version_map,
            terminal_provide_code,
            terminal_provide_oriented_code,
            reserved,
        }
    }

    /// `cuva_version_map`: one bit per supported HDR Vivid version.
    #[must_use]
    pub const fn cuva_version_map(&self) -> u16 {
        self.cuva_version_map
    }

    /// `terminal_provide_code`; the standard states 0x0004.
    #[must_use]
    pub const fn terminal_provide_code(&self) -> u16 {
        self.terminal_provide_code
    }

    /// `terminal_provide_oriented_code`: the highest version in the stream.
    #[must_use]
    pub const fn terminal_provide_oriented_code(&self) -> u16 {
        self.terminal_provide_oriented_code
    }

    /// The four reserved 32-bit words, carried as read.
    #[must_use]
    pub const fn reserved(&self) -> [u32; RESERVED_WORDS] {
        self.reserved
    }
}

impl<'a> Parse<'a> for CuvvConfigurationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != CUVV {
            return Err(Error::UnexpectedBox { expected: "cuvv" });
        }
        if item.body.len() != BODY_LEN {
            return Err(Error::InvalidInput("cuvv body must be 22 bytes"));
        }
        let mut reader = Reader::at(item.body, 0);
        let cuva_version_map = reader.u16("cuva_version_map")?;
        let terminal_provide_code = reader.u16("terminal_provide_code")?;
        let terminal_provide_oriented_code = reader.u16("terminal_provide_oriented_code")?;
        let mut reserved = [0u32; RESERVED_WORDS];
        for word in &mut reserved {
            *word = reader.u32("reserved")?;
        }
        Ok(Self {
            cuva_version_map,
            terminal_provide_code,
            terminal_provide_oriented_code,
            reserved,
        })
    }
}

impl Serialize for CuvvConfigurationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + BODY_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "CuvvConfigurationBox")?;
        let mut cursor = write_box_header(buf, &CUVV, need)?;
        for field in [
            self.cuva_version_map,
            self.terminal_provide_code,
            self.terminal_provide_oriented_code,
        ] {
            buf[cursor..cursor + U16_LEN].copy_from_slice(&field.to_be_bytes());
            cursor += U16_LEN;
        }
        for word in self.reserved {
            buf[cursor..cursor + U32_LEN].copy_from_slice(&word.to_be_bytes());
            cursor += U32_LEN;
        }
        Ok(cursor)
    }
}
