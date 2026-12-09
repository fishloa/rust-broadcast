//! ONVIF Export File Format v26.06 boxes — clause 5.2 (`suep`) and 5.3
//! (`cstb`). Transcription:
//! `private/specs-verified/onvif/isobmff/mp4ra-boxes-2026-12-08.md`.
//!
//! `suep` is a version 1 FullBox in the file-level `meta` and lists one
//! entry per track. Its strings are NUL-terminated UTF-8; the only
//! syntactic count is `entry_count`, which is checked against the bytes
//! remaining before any allocation. `TrackID` is `UInt(16)` here, not
//! the 32-bit track ID of ISO/IEC 14496-12:2026, because the standard says so.
//! `cstb` is a plain Box whose `startTime` counts 100 ns intervals since
//! 1601-01-01 UTC.
//!
//! Spec-only: implemented from ONVIF Export File Format v26.06, not yet
//! verified against a real file.

use alloc::vec::Vec;

use broadcast_core::len::{fit_u32, need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box, write_box_header,
    write_full_box_header,
};
use crate::error::{Error, Result};

/// `suep`, the SurveillanceExportBox (clause 5.2).
pub const SUEP: [u8; BOX_TYPE_SIZE] = *b"suep";
/// `cstb`, the CorrectStartTimeBox (clause 5.3).
pub const CSTB: [u8; BOX_TYPE_SIZE] = *b"cstb";

const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
const U64_LEN: usize = core::mem::size_of::<u64>();
const SUEP_VERSION: u8 = 1;
const NUL: u8 = 0;
/// Shortest `suep` entry: a 16-bit `TrackID` and four empty strings.
const MIN_SUEP_ENTRY_LEN: usize = U16_LEN + 4;

fn take_c_string(bytes: &[u8], cursor: &mut usize, what: &'static str) -> Result<Vec<u8>> {
    let rest = bytes
        .get(*cursor..)
        .ok_or(Error::InvalidInput("string past end"))?;
    let end = rest.iter().position(|byte| *byte == NUL).ok_or_else(|| {
        Error::BufferTooShort(broadcast_core::error::BufferTooShort::new(
            rest.len() + 1,
            rest.len(),
            what,
        ))
    })?;
    let value = rest[..end].to_vec();
    *cursor += end + 1;
    Ok(value)
}

fn string_len(value: &[u8]) -> usize {
    value.len() + 1
}

fn check_strings(values: &[&[u8]]) -> Result<()> {
    if values.iter().any(|value| value.contains(&NUL)) {
        return Err(Error::InvalidInput("ONVIF string contains a NUL byte"));
    }
    Ok(())
}

/// One `suep` track entry (clause 5.2). All four strings are
/// NUL-terminated on the wire; `TrackID` is 16 bits.
///
/// Spec-only: implemented from ONVIF Export File Format v26.06, not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SurveillanceExportEntry {
    track_id: u16,
    source_name: Vec<u8>,
    source_url: Vec<u8>,
    source_mac: Vec<u8>,
    source_line: Vec<u8>,
}

impl SurveillanceExportEntry {
    fn body_len(&self) -> usize {
        U16_LEN
            + string_len(&self.source_name)
            + string_len(&self.source_url)
            + string_len(&self.source_mac)
            + string_len(&self.source_line)
    }

    /// Build one `suep` track entry, refusing embedded NUL terminators.
    ///
    /// # Errors
    /// A string contains a NUL byte.
    pub fn new(
        track_id: u16,
        source_name: Vec<u8>,
        source_url: Vec<u8>,
        source_mac: Vec<u8>,
        source_line: Vec<u8>,
    ) -> Result<Self> {
        check_strings(&[&source_name, &source_url, &source_mac, &source_line])?;
        Ok(Self {
            track_id,
            source_name,
            source_url,
            source_mac,
            source_line,
        })
    }

    /// `TrackID`, a 16-bit value as printed in the standard.
    #[must_use]
    pub const fn track_id(&self) -> u16 {
        self.track_id
    }

    /// `SourceName`.
    #[must_use]
    pub fn source_name(&self) -> &[u8] {
        &self.source_name
    }

    /// `SourceURL`.
    #[must_use]
    pub fn source_url(&self) -> &[u8] {
        &self.source_url
    }

    /// `SourceMAC`.
    #[must_use]
    pub fn source_mac(&self) -> &[u8] {
        &self.source_mac
    }

    /// `SourceLine`.
    #[must_use]
    pub fn source_line(&self) -> &[u8] {
        &self.source_line
    }

    fn serialize_into(&self, buf: &mut [u8], cursor: &mut usize) -> Result<()> {
        buf[*cursor..*cursor + U16_LEN].copy_from_slice(&self.track_id.to_be_bytes());
        *cursor += U16_LEN;
        for value in [
            &self.source_name,
            &self.source_url,
            &self.source_mac,
            &self.source_line,
        ] {
            buf[*cursor..*cursor + value.len()].copy_from_slice(value);
            *cursor += value.len();
            buf[*cursor] = NUL;
            *cursor += 1;
        }
        Ok(())
    }
}

/// `suep`, the file-level SurveillanceExportBox (clause 5.2).
///
/// Standalone [`Parse`] accepts only version 1 with flags 0, as stated by
/// the specification. `new` builds exactly that version and flags;
/// `with_version` and `with_flags` refuse other values.
///
/// Spec-only: implemented from ONVIF Export File Format v26.06, not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SurveillanceExportBox {
    version: u8,
    flags: u32,
    export_unit_name: Vec<u8>,
    export_unit_url: Vec<u8>,
    export_unit_mac: Vec<u8>,
    export_unit_time: u64,
    export_operator: Vec<u8>,
    entries: Vec<SurveillanceExportEntry>,
}

impl SurveillanceExportBox {
    fn body_len(&self) -> usize {
        let entries = self
            .entries
            .iter()
            .fold(0usize, |sum, entry| sum.saturating_add(entry.body_len()));
        FULLBOX_EXTRA_SIZE
            .saturating_add(string_len(&self.export_unit_name))
            .saturating_add(string_len(&self.export_unit_url))
            .saturating_add(string_len(&self.export_unit_mac))
            .saturating_add(U64_LEN)
            .saturating_add(string_len(&self.export_operator))
            .saturating_add(U32_LEN)
            .saturating_add(entries)
    }

    /// Build a version 1, flags 0 `suep` from its identity strings and
    /// track entries. Other strings and the export time default to empty/zero
    /// and have `with_*` setters.
    ///
    /// # Errors
    /// A string contains a NUL byte or `entries` does not fit `entry_count`.
    pub fn new(export_unit_name: Vec<u8>, entries: Vec<SurveillanceExportEntry>) -> Result<Self> {
        check_strings(&[&export_unit_name])?;
        fit_u32(entries.len(), "entry_count")?;
        Ok(Self {
            version: SUEP_VERSION,
            flags: 0,
            export_unit_name,
            export_unit_url: Vec::new(),
            export_unit_mac: Vec::new(),
            export_unit_time: 0,
            export_operator: Vec::new(),
            entries,
        })
    }

    /// Set the FullBox version. Only version 1 is parseable.
    ///
    /// # Errors
    /// A version other than one.
    pub fn with_version(mut self, version: u8) -> Result<Self> {
        if version != SUEP_VERSION {
            return Err(Error::InvalidInput("suep requires version 1"));
        }
        self.version = version;
        Ok(self)
    }

    /// Set the FullBox flags. Only flags 0 is parseable.
    ///
    /// # Errors
    /// Nonzero flags or flags wider than 24 bits.
    pub fn with_flags(mut self, flags: u32) -> Result<Self> {
        if flags != 0 {
            return Err(Error::InvalidInput("suep requires flags 0"));
        }
        self.flags = flags;
        Ok(self)
    }

    /// Set `ExportUnitURL`, refusing an embedded NUL terminator.
    ///
    /// # Errors
    /// A string contains a NUL byte.
    pub fn with_export_unit_url(mut self, export_unit_url: Vec<u8>) -> Result<Self> {
        check_strings(&[&export_unit_url])?;
        self.export_unit_url = export_unit_url;
        Ok(self)
    }

    /// Set `ExportUnitMAC`, refusing an embedded NUL terminator.
    ///
    /// # Errors
    /// A string contains a NUL byte.
    pub fn with_export_unit_mac(mut self, export_unit_mac: Vec<u8>) -> Result<Self> {
        check_strings(&[&export_unit_mac])?;
        self.export_unit_mac = export_unit_mac;
        Ok(self)
    }

    /// Set `ExportUnitTime`, as an uninterpreted count of 100 ns intervals.
    #[must_use]
    pub fn with_export_unit_time(mut self, export_unit_time: u64) -> Self {
        self.export_unit_time = export_unit_time;
        self
    }

    /// Set `ExportOperator`, refusing an embedded NUL terminator.
    ///
    /// # Errors
    /// A string contains a NUL byte.
    pub fn with_export_operator(mut self, export_operator: Vec<u8>) -> Result<Self> {
        check_strings(&[&export_operator])?;
        self.export_operator = export_operator;
        Ok(self)
    }

    /// Set the track entries, checking `entry_count`.
    ///
    /// # Errors
    /// More entries than the 32-bit `entry_count` can state.
    pub fn with_entries(mut self, entries: Vec<SurveillanceExportEntry>) -> Result<Self> {
        fit_u32(entries.len(), "entry_count")?;
        self.entries = entries;
        Ok(self)
    }

    /// FullBox version, always one.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// FullBox flags, always zero.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `ExportUnitName`.
    #[must_use]
    pub fn export_unit_name(&self) -> &[u8] {
        &self.export_unit_name
    }

    /// `ExportUnitURL`.
    #[must_use]
    pub fn export_unit_url(&self) -> &[u8] {
        &self.export_unit_url
    }

    /// `ExportUnitMAC`.
    #[must_use]
    pub fn export_unit_mac(&self) -> &[u8] {
        &self.export_unit_mac
    }

    /// `ExportUnitTime`, as an uninterpreted 64-bit integer.
    #[must_use]
    pub const fn export_unit_time(&self) -> u64 {
        self.export_unit_time
    }

    /// `ExportOperator`.
    #[must_use]
    pub fn export_operator(&self) -> &[u8] {
        &self.export_operator
    }

    /// One entry per track, in wire order.
    #[must_use]
    pub fn entries(&self) -> &[SurveillanceExportEntry] {
        &self.entries
    }

    /// Parse the body of a `suep` (the bytes after its box header).
    pub fn parse_body(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, FULLBOX_EXTRA_SIZE, "suep header")?;
        let version = bytes[0];
        let flags = Reader::at(bytes, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("suep flags")?;
        if version != SUEP_VERSION || flags != 0 {
            return Err(Error::InvalidInput("suep requires version 1, flags 0"));
        }
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let export_unit_name = take_c_string(bytes, &mut cursor, "ExportUnitName")?;
        let export_unit_url = take_c_string(bytes, &mut cursor, "ExportUnitURL")?;
        let export_unit_mac = take_c_string(bytes, &mut cursor, "ExportUnitMAC")?;
        need_in(bytes, cursor + U64_LEN, "ExportUnitTime")?;
        let export_unit_time = Reader::at(bytes, cursor).u64("ExportUnitTime")?;
        cursor += U64_LEN;
        let export_operator = take_c_string(bytes, &mut cursor, "ExportOperator")?;
        need_in(bytes, cursor + U32_LEN, "entry_count")?;
        let count = Reader::at(bytes, cursor).u32("entry_count")? as usize;
        cursor += U32_LEN;
        if count > (bytes.len() - cursor) / MIN_SUEP_ENTRY_LEN {
            return Err(Error::InvalidInput("suep entry_count exceeds body"));
        }
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            need_in(bytes, cursor + U16_LEN, "TrackID")?;
            let track_id = Reader::at(bytes, cursor).u16("TrackID")?;
            cursor += U16_LEN;
            entries.push(SurveillanceExportEntry {
                track_id,
                source_name: take_c_string(bytes, &mut cursor, "SourceName")?,
                source_url: take_c_string(bytes, &mut cursor, "SourceURL")?,
                source_mac: take_c_string(bytes, &mut cursor, "SourceMAC")?,
                source_line: take_c_string(bytes, &mut cursor, "SourceLine")?,
            });
        }
        if cursor != bytes.len() {
            return Err(Error::InvalidInput("suep has trailing bytes"));
        }
        Ok(Self {
            version,
            flags,
            export_unit_name,
            export_unit_url,
            export_unit_mac,
            export_unit_time,
            export_operator,
            entries,
        })
    }
}

impl<'a> Parse<'a> for SurveillanceExportBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = crate::box_types::parse_box(bytes)?.0;
        if item.four_cc() != SUEP {
            return Err(Error::UnexpectedBox { expected: "suep" });
        }
        Self::parse_body(item.body)
    }
}

impl Serialize for SurveillanceExportBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body = self.body_len();
        let need = box_len(BOX_HEADER_MIN_SIZE + body);
        need_out(buf, need, "SurveillanceExportBox")?;
        let mut cursor = write_full_box_header(buf, &SUEP, need, self.version, self.flags, false)?;
        for value in [
            &self.export_unit_name,
            &self.export_unit_url,
            &self.export_unit_mac,
        ] {
            buf[cursor..cursor + value.len()].copy_from_slice(value);
            cursor += value.len();
            buf[cursor] = NUL;
            cursor += 1;
        }
        buf[cursor..cursor + U64_LEN].copy_from_slice(&self.export_unit_time.to_be_bytes());
        cursor += U64_LEN;
        buf[cursor..cursor + self.export_operator.len()].copy_from_slice(&self.export_operator);
        cursor += self.export_operator.len();
        buf[cursor] = NUL;
        cursor += 1;
        let count = fit_u32(self.entries.len(), "entry_count")?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&count.to_be_bytes());
        cursor += U32_LEN;
        for entry in &self.entries {
            entry.serialize_into(buf, &mut cursor)?;
        }
        Ok(cursor)
    }
}

/// One `cstb` track entry (clause 5.3). `startTime` is the raw count of
/// 100 ns intervals since 1601-01-01 UTC.
///
/// Spec-only: implemented from ONVIF Export File Format v26.06, not yet verified against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CorrectStartTimeEntry {
    track_id: u32,
    start_time: u64,
}

impl CorrectStartTimeEntry {
    const LEN: usize = U32_LEN + U64_LEN;

    /// Build one `track_ID`/`startTime` pair.
    #[must_use]
    pub const fn new(track_id: u32, start_time: u64) -> Self {
        Self {
            track_id,
            start_time,
        }
    }

    /// `track_ID`, a 32-bit track ID.
    #[must_use]
    pub const fn track_id(&self) -> u32 {
        self.track_id
    }

    /// `startTime`, the raw count of 100 ns intervals.
    #[must_use]
    pub const fn start_time(&self) -> u64 {
        self.start_time
    }
}

/// `cstb`, the CorrectStartTimeBox (clause 5.3). A plain Box, unlike `suep`.
///
/// Spec-only: implemented from ONVIF Export File Format v26.06, not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CorrectStartTimeBox {
    entries: Vec<CorrectStartTimeEntry>,
}

impl CorrectStartTimeBox {
    fn body_len(&self) -> Result<usize> {
        self.entries
            .len()
            .checked_mul(CorrectStartTimeEntry::LEN)
            .and_then(|bytes| U32_LEN.checked_add(bytes))
            .ok_or(Error::InvalidInput("cstb body length overflow"))
    }

    /// Build a `cstb` from its entries, checking `entry_count`.
    ///
    /// # Errors
    /// More entries than the 32-bit `entry_count` can state.
    pub fn new(entries: Vec<CorrectStartTimeEntry>) -> Result<Self> {
        fit_u32(entries.len(), "entry_count")?;
        Ok(Self { entries })
    }

    /// The track entries, in wire order.
    #[must_use]
    pub fn entries(&self) -> &[CorrectStartTimeEntry] {
        &self.entries
    }

    /// Parse the body of a `cstb` (the bytes after its box header).
    pub fn parse_body(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, U32_LEN, "entry_count")?;
        let count = Reader::at(bytes, 0).u32("entry_count")? as usize;
        if count > (bytes.len() - U32_LEN) / CorrectStartTimeEntry::LEN {
            return Err(Error::InvalidInput("cstb entry_count exceeds body"));
        }
        let mut cursor = U32_LEN;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            need_in(bytes, cursor + CorrectStartTimeEntry::LEN, "cstb entry")?;
            let mut reader = Reader::at(bytes, cursor);
            entries.push(CorrectStartTimeEntry {
                track_id: reader.u32("track_ID")?,
                start_time: reader.u64("startTime")?,
            });
            cursor += CorrectStartTimeEntry::LEN;
        }
        if cursor != bytes.len() {
            return Err(Error::InvalidInput("cstb has trailing bytes"));
        }
        Ok(Self { entries })
    }
}

impl<'a> Parse<'a> for CorrectStartTimeBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != CSTB {
            return Err(Error::UnexpectedBox { expected: "cstb" });
        }
        Self::parse_body(item.body)
    }
}

impl Serialize for CorrectStartTimeBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len().unwrap_or(0))
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body = self.body_len()?;
        let need = box_len(BOX_HEADER_MIN_SIZE + body);
        need_out(buf, need, "CorrectStartTimeBox")?;
        let mut cursor = write_box_header(buf, &CSTB, need)?;
        let count = fit_u32(self.entries.len(), "entry_count")?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&count.to_be_bytes());
        cursor += U32_LEN;
        for entry in &self.entries {
            buf[cursor..cursor + U32_LEN].copy_from_slice(&entry.track_id.to_be_bytes());
            cursor += U32_LEN;
            buf[cursor..cursor + U64_LEN].copy_from_slice(&entry.start_time.to_be_bytes());
            cursor += U64_LEN;
        }
        Ok(cursor)
    }
}
