//! The PIFF `uuid` boxes — Protected Interoperable File Format 1.1, section
//! 5.3.
//!
//! The Protection System Specific Header box (5.3.1, in `moov`), the Sample
//! Encryption box (5.3.2, in `traf`) and the Track Encryption box (5.3.3, in
//! `schi`), each a `uuid` FullBox told apart by its 16-byte extended type, and
//! the `piff` brand and scheme type (5.2.1, 5.2.21).
//!
//! Source: `private/specs-verified/microsoft/isobmff/piff-1.1.md` (PIFF 1.1
//! sections 5.3.1-5.3.3 and 7). Section 7 calls the UUIDs "displayed in little
//! endian"; real files carry the textual byte order on the wire (Bento4
//! `mp4encrypt --method PIFF-CTR`/`PIFF-CBC`, GPAC `MP4Box -crypt` with a
//! `PIFF` DRM file), and the constants below follow the files.
//!
//! A Sample Encryption box without the override flag takes its IV size from
//! the track's Track Encryption box, so it is read with
//! [`PiffSampleEncryptionBox::parse_with_iv_size`]. Every trailing byte and the
//! `largesize` header form are carried as read.

use alloc::vec::Vec;

use broadcast_core::len::{fit_u16, fit_u32, need_out};
use broadcast_core::wire::{Reader, U24_LEN, Writer, take};
use broadcast_core::{Parse, Serialize};

use crate::box_support::{put, uuid_full_box, uuid_full_box_len, write_uuid_full_box_header};
use crate::box_types::{BOX_TYPE_SIZE, KEY_ID_LEN, UUID_TYPE_SIZE};
use crate::error::{Error, Result};

/// Extended type of the PIFF Protection System Specific Header box
/// (`d08a4f18-10f3-4a82-b6c8-32d8aba183d3`, 5.3.1).
pub const PIFF_PSSH_UUID: [u8; UUID_TYPE_SIZE] = [
    0xD0, 0x8A, 0x4F, 0x18, 0x10, 0xF3, 0x4A, 0x82, 0xB6, 0xC8, 0x32, 0xD8, 0xAB, 0xA1, 0x83, 0xD3,
];
/// Extended type of the PIFF Sample Encryption box
/// (`a2394f52-5a9b-4f14-a244-6c427c648df4`, 5.3.2).
pub const PIFF_SAMPLE_ENCRYPTION_UUID: [u8; UUID_TYPE_SIZE] = [
    0xA2, 0x39, 0x4F, 0x52, 0x5A, 0x9B, 0x4F, 0x14, 0xA2, 0x44, 0x6C, 0x42, 0x7C, 0x64, 0x8D, 0xF4,
];
/// Extended type of the PIFF Track Encryption box
/// (`8974dbce-7be7-4c51-84f9-7148f9882554`, 5.3.3).
pub const PIFF_TRACK_ENCRYPTION_UUID: [u8; UUID_TYPE_SIZE] = [
    0x89, 0x74, 0xDB, 0xCE, 0x7B, 0xE7, 0x4C, 0x51, 0x84, 0xF9, 0x71, 0x48, 0xF9, 0x88, 0x25, 0x54,
];
/// The `piff` brand (5.2.1) and protection scheme type (5.2.21).
pub const PIFF: [u8; BOX_TYPE_SIZE] = *b"piff";
/// The Microsoft PlayReady system ID (5.3.1.3).
pub const PLAYREADY_SYSTEM_ID: [u8; KEY_ID_LEN] = [
    0x9A, 0x04, 0xF0, 0x79, 0x98, 0x40, 0x42, 0x86, 0xAB, 0x92, 0xE6, 0x5B, 0xE0, 0x88, 0x5F, 0x95,
];
/// `schm` scheme_version 1.0 (5.2.21).
pub const PIFF_SCHEME_VERSION_1_0: u32 = 0x0001_0000;
/// `schm` scheme_version 1.1, required when any Sample Encryption box uses
/// sub-sample encryption (5.2.21).
pub const PIFF_SCHEME_VERSION_1_1: u32 = 0x0001_0001;
/// Sample Encryption flag: the box overrides the Track Encryption box
/// parameters (5.3.2).
pub const PSEC_FLAG_OVERRIDE: u32 = 0x00_0001;
/// Sample Encryption flag: sub-sample encryption (5.3.2).
pub const PSEC_FLAG_SUBSAMPLES: u32 = 0x00_0002;
/// The `minor_version` a `piff` major brand states (5.2.1).
pub const PIFF_MAJOR_BRAND_MINOR_VERSION: u32 = 1;

const ALGORITHM_NOT_ENCRYPTED: u32 = 0;
const ALGORITHM_AES_CTR: u32 = 1;
const ALGORITHM_AES_CBC: u32 = 2;
const ALGORITHM_ID_LEN: usize = 3;
const IV_SIZE_LEN: usize = 1;
/// `AlgorithmID`, `IV_size` and `KID`.
const PARAMS_LEN: usize = ALGORITHM_ID_LEN + IV_SIZE_LEN + KEY_ID_LEN;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
/// `BytesOfClearData` and `BytesOfEncryptedData`.
const SUBSAMPLE_LEN: usize = U16_LEN + U32_LEN;

/// An `AlgorithmID` (5.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PiffAlgorithm {
    /// `0x0`: not encrypted.
    NotEncrypted,
    /// `0x1`: AES-128 in CTR mode.
    AesCtr,
    /// `0x2`: AES-128 in CBC mode.
    AesCbc,
    /// Any other value.
    Reserved(u32),
}

impl PiffAlgorithm {
    /// The algorithm a 24-bit value names.
    #[must_use]
    pub const fn from_value(value: u32) -> Self {
        match value {
            ALGORITHM_NOT_ENCRYPTED => Self::NotEncrypted,
            ALGORITHM_AES_CTR => Self::AesCtr,
            ALGORITHM_AES_CBC => Self::AesCbc,
            other => Self::Reserved(other),
        }
    }

    /// The 24-bit value.
    #[must_use]
    pub const fn value(self) -> u32 {
        match self {
            Self::NotEncrypted => ALGORITHM_NOT_ENCRYPTED,
            Self::AesCtr => ALGORITHM_AES_CTR,
            Self::AesCbc => ALGORITHM_AES_CBC,
            Self::Reserved(value) => value,
        }
    }

    /// The algorithm as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NotEncrypted => "not encrypted",
            Self::AesCtr => "AES-128 CTR",
            Self::AesCbc => "AES-128 CBC",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(PiffAlgorithm, Reserved);

/// The `AlgorithmID`, `IV_size` and `KID` a Track Encryption box sets for a
/// track and a Sample Encryption box with [`PSEC_FLAG_OVERRIDE`] overrides
/// (5.3.2, 5.3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PiffEncryptionParams {
    algorithm_id: u32,
    iv_size: u8,
    kid: [u8; KEY_ID_LEN],
}

impl PiffEncryptionParams {
    /// Build one.
    #[must_use]
    pub const fn new(algorithm: PiffAlgorithm, iv_size: u8, kid: [u8; KEY_ID_LEN]) -> Self {
        Self {
            algorithm_id: algorithm.value(),
            iv_size,
            kid,
        }
    }

    /// `AlgorithmID` as typed.
    #[must_use]
    pub const fn algorithm(&self) -> PiffAlgorithm {
        PiffAlgorithm::from_value(self.algorithm_id)
    }

    /// `AlgorithmID` as read.
    #[must_use]
    pub const fn algorithm_id(&self) -> u32 {
        self.algorithm_id
    }

    /// `IV_size` in bytes (8 or 16).
    #[must_use]
    pub const fn iv_size(&self) -> u8 {
        self.iv_size
    }

    /// `KID`.
    #[must_use]
    pub const fn kid(&self) -> [u8; KEY_ID_LEN] {
        self.kid
    }

    fn read(body: &[u8], cursor: &mut usize, what: &'static str) -> Result<Self> {
        let fields = take(body, cursor, PARAMS_LEN, what)?;
        let mut kid = [0u8; KEY_ID_LEN];
        kid.copy_from_slice(&fields[ALGORITHM_ID_LEN + IV_SIZE_LEN..]);
        Ok(Self {
            algorithm_id: Reader::at(fields, 0).u24("u24 field")?,
            iv_size: fields[ALGORITHM_ID_LEN],
            kid,
        })
    }

    fn write(&self, buf: &mut [u8], cursor: &mut usize) -> Result<()> {
        Writer::at(buf, *cursor).u24::<Error>(self.algorithm_id, "AlgorithmID")?;
        *cursor += U24_LEN;
        put(buf, cursor, &[self.iv_size]);
        put(buf, cursor, &self.kid);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// PSSH — 5.3.1
// ---------------------------------------------------------------------------

/// The PIFF Protection System Specific Header box (5.3.1): one DRM system's
/// opaque header, in `moov`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PiffProtectionSystemHeaderBox {
    version: u8,
    flags: u32,
    system_id: [u8; KEY_ID_LEN],
    data: Vec<u8>,
    trailing: Vec<u8>,
    largesize: bool,
}

impl PiffProtectionSystemHeaderBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(system_id: [u8; KEY_ID_LEN], data: Vec<u8>) -> Self {
        Self {
            version: 0,
            flags: 0,
            system_id,
            data,
            trailing: Vec::new(),
            largesize: false,
        }
    }

    /// The FullBox version (0 in PIFF 1.1).
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags (0 in PIFF 1.1).
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `SystemID`.
    #[must_use]
    pub const fn system_id(&self) -> [u8; KEY_ID_LEN] {
        self.system_id
    }

    /// `Data`, the system-specific header.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Bytes after `Data`, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn fields_len(&self) -> usize {
        KEY_ID_LEN + U32_LEN + self.data.len() + self.trailing.len()
    }
}

impl<'a> Parse<'a> for PiffProtectionSystemHeaderBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "PIFF PSSH";
        let full = uuid_full_box(bytes, &PIFF_PSSH_UUID, what)?;
        let body = full.body;
        let mut cursor = 0usize;
        let mut system_id = [0u8; KEY_ID_LEN];
        system_id.copy_from_slice(take(body, &mut cursor, KEY_ID_LEN, what)?);
        let data_size =
            Reader::at(take(body, &mut cursor, U32_LEN, what)?, 0).u32("u32 field")? as usize;
        let data = take(body, &mut cursor, data_size, what)?.to_vec();
        Ok(Self {
            version: full.version,
            flags: full.flags,
            system_id,
            data,
            trailing: body[cursor..].to_vec(),
            largesize: full.largesize,
        })
    }
}

impl Serialize for PiffProtectionSystemHeaderBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        uuid_full_box_len(self.fields_len(), self.largesize)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "PiffProtectionSystemHeaderBox")?;
        let mut cursor = write_uuid_full_box_header(
            buf,
            &PIFF_PSSH_UUID,
            need,
            self.largesize,
            self.version,
            self.flags,
        )?;
        put(buf, &mut cursor, &self.system_id);
        put(
            buf,
            &mut cursor,
            &fit_u32(self.data.len(), "DataSize")?.to_be_bytes(),
        );
        put(buf, &mut cursor, &self.data);
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// TENC — 5.3.3
// ---------------------------------------------------------------------------

/// The PIFF Track Encryption box (5.3.3): the track's default
/// `AlgorithmID`, `IV_size` and `KID`, in `schi`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PiffTrackEncryptionBox {
    version: u8,
    flags: u32,
    defaults: PiffEncryptionParams,
    trailing: Vec<u8>,
    largesize: bool,
}

impl PiffTrackEncryptionBox {
    /// Build a version-0 box.
    #[must_use]
    pub const fn new(defaults: PiffEncryptionParams) -> Self {
        Self {
            version: 0,
            flags: 0,
            defaults,
            trailing: Vec::new(),
            largesize: false,
        }
    }

    /// The FullBox version (0 in PIFF 1.1).
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags (0 in PIFF 1.1).
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `default_AlgorithmID`, `default_IV_size` and `default_KID`.
    #[must_use]
    pub const fn defaults(&self) -> &PiffEncryptionParams {
        &self.defaults
    }

    /// Bytes after `default_KID`, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for PiffTrackEncryptionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "PIFF TENC";
        let full = uuid_full_box(bytes, &PIFF_TRACK_ENCRYPTION_UUID, what)?;
        let mut cursor = 0usize;
        let defaults = PiffEncryptionParams::read(full.body, &mut cursor, what)?;
        Ok(Self {
            version: full.version,
            flags: full.flags,
            defaults,
            trailing: full.body[cursor..].to_vec(),
            largesize: full.largesize,
        })
    }
}

impl Serialize for PiffTrackEncryptionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        uuid_full_box_len(PARAMS_LEN + self.trailing.len(), self.largesize)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "PiffTrackEncryptionBox")?;
        let mut cursor = write_uuid_full_box_header(
            buf,
            &PIFF_TRACK_ENCRYPTION_UUID,
            need,
            self.largesize,
            self.version,
            self.flags,
        )?;
        self.defaults.write(buf, &mut cursor)?;
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// Sample Encryption — 5.3.2
// ---------------------------------------------------------------------------

/// One sub-sample of a Sample Encryption entry (5.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PiffSubsample {
    bytes_of_clear_data: u16,
    bytes_of_encrypted_data: u32,
}

impl PiffSubsample {
    /// Build one.
    #[must_use]
    pub const fn new(bytes_of_clear_data: u16, bytes_of_encrypted_data: u32) -> Self {
        Self {
            bytes_of_clear_data,
            bytes_of_encrypted_data,
        }
    }

    /// `BytesOfClearData`.
    #[must_use]
    pub const fn bytes_of_clear_data(&self) -> u16 {
        self.bytes_of_clear_data
    }

    /// `BytesOfEncryptedData`.
    #[must_use]
    pub const fn bytes_of_encrypted_data(&self) -> u32 {
        self.bytes_of_encrypted_data
    }
}

/// One sample's `InitializationVector` and, under [`PSEC_FLAG_SUBSAMPLES`],
/// its sub-sample map (5.3.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PiffSampleEntry {
    initialization_vector: Vec<u8>,
    subsamples: Vec<PiffSubsample>,
}

impl PiffSampleEntry {
    /// Build one.
    #[must_use]
    pub fn new(initialization_vector: Vec<u8>, subsamples: Vec<PiffSubsample>) -> Self {
        Self {
            initialization_vector,
            subsamples,
        }
    }

    /// `InitializationVector`.
    #[must_use]
    pub fn initialization_vector(&self) -> &[u8] {
        &self.initialization_vector
    }

    /// The sub-sample map, empty without [`PSEC_FLAG_SUBSAMPLES`].
    #[must_use]
    pub fn subsamples(&self) -> &[PiffSubsample] {
        &self.subsamples
    }
}

/// The PIFF Sample Encryption box (5.3.2): per-sample IVs and sub-sample maps
/// for one track fragment, in `traf`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PiffSampleEncryptionBox {
    version: u8,
    flags: u32,
    overrides: Option<PiffEncryptionParams>,
    entries: Vec<PiffSampleEntry>,
    trailing: Vec<u8>,
    largesize: bool,
}

impl PiffSampleEncryptionBox {
    /// Build a version-0 box; the flags follow from `overrides` and
    /// `subsamples`.
    #[must_use]
    pub fn new(
        overrides: Option<PiffEncryptionParams>,
        subsamples: bool,
        entries: Vec<PiffSampleEntry>,
    ) -> Self {
        let mut flags = 0;
        if overrides.is_some() {
            flags |= PSEC_FLAG_OVERRIDE;
        }
        if subsamples {
            flags |= PSEC_FLAG_SUBSAMPLES;
        }
        Self {
            version: 0,
            flags,
            overrides,
            entries,
            trailing: Vec::new(),
            largesize: false,
        }
    }

    /// Read the box, with `track_iv_size` the `default_IV_size` of the track's
    /// Track Encryption box; a box that overrides the parameters uses its own
    /// `IV_size` instead.
    pub fn parse_with_iv_size(bytes: &[u8], track_iv_size: u8) -> Result<Self> {
        let what = "PIFF sample encryption";
        let full = uuid_full_box(bytes, &PIFF_SAMPLE_ENCRYPTION_UUID, what)?;
        let body = full.body;
        let mut cursor = 0usize;
        let overrides = if full.flags & PSEC_FLAG_OVERRIDE != 0 {
            Some(PiffEncryptionParams::read(body, &mut cursor, what)?)
        } else {
            None
        };
        let iv_size = usize::from(overrides.map_or(track_iv_size, |p| p.iv_size));
        let subsamples = full.flags & PSEC_FLAG_SUBSAMPLES != 0;
        let sample_count =
            Reader::at(take(body, &mut cursor, U32_LEN, what)?, 0).u32("u32 field")? as usize;
        let min_entry = iv_size + if subsamples { U16_LEN } else { 0 };
        let room = body.len() - cursor;
        if (min_entry == 0 && sample_count != 0) || sample_count.saturating_mul(min_entry) > room {
            return Err(Error::InvalidInput(
                "PIFF sample_count exceeds what the box can hold",
            ));
        }
        let mut entries = Vec::with_capacity(sample_count);
        for _ in 0..sample_count {
            let initialization_vector = take(body, &mut cursor, iv_size, what)?.to_vec();
            let mut map = Vec::new();
            if subsamples {
                let count = usize::from(
                    Reader::at(take(body, &mut cursor, U16_LEN, what)?, 0).u16("u16 field")?,
                );
                let rows = take(body, &mut cursor, count * SUBSAMPLE_LEN, what)?;
                map = rows
                    .chunks_exact(SUBSAMPLE_LEN)
                    .map(|row| {
                        let mut fields = Reader::new(row);
                        Ok(PiffSubsample {
                            bytes_of_clear_data: fields.u16(what)?,
                            bytes_of_encrypted_data: fields.u32(what)?,
                        })
                    })
                    .collect::<Result<_>>()?;
            }
            entries.push(PiffSampleEntry {
                initialization_vector,
                subsamples: map,
            });
        }
        Ok(Self {
            version: full.version,
            flags: full.flags,
            overrides,
            entries,
            trailing: body[cursor..].to_vec(),
            largesize: full.largesize,
        })
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// Whether the entries carry sub-sample maps ([`PSEC_FLAG_SUBSAMPLES`]).
    #[must_use]
    pub const fn uses_subsamples(&self) -> bool {
        self.flags & PSEC_FLAG_SUBSAMPLES != 0
    }

    /// The overriding `AlgorithmID`, `IV_size` and `KID`, under
    /// [`PSEC_FLAG_OVERRIDE`].
    #[must_use]
    pub const fn overrides(&self) -> Option<&PiffEncryptionParams> {
        self.overrides.as_ref()
    }

    /// One entry per sample, in order.
    #[must_use]
    pub fn entries(&self) -> &[PiffSampleEntry] {
        &self.entries
    }

    /// Bytes after the last entry, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn fields_len(&self) -> usize {
        let per_sample = |entry: &PiffSampleEntry| {
            entry.initialization_vector.len()
                + if self.uses_subsamples() {
                    U16_LEN + entry.subsamples.len() * SUBSAMPLE_LEN
                } else {
                    0
                }
        };
        self.overrides.map_or(0, |_| PARAMS_LEN)
            + U32_LEN
            + self.entries.iter().map(per_sample).sum::<usize>()
            + self.trailing.len()
    }
}

impl Serialize for PiffSampleEncryptionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        uuid_full_box_len(self.fields_len(), self.largesize)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        if (self.flags & PSEC_FLAG_OVERRIDE != 0) != self.overrides.is_some() {
            return Err(Error::InvalidInput(
                "PIFF override flag and override parameters disagree",
            ));
        }
        let need = self.serialized_len();
        need_out(buf, need, "PiffSampleEncryptionBox")?;
        let mut cursor = write_uuid_full_box_header(
            buf,
            &PIFF_SAMPLE_ENCRYPTION_UUID,
            need,
            self.largesize,
            self.version,
            self.flags,
        )?;
        if let Some(overrides) = &self.overrides {
            overrides.write(buf, &mut cursor)?;
        }
        put(
            buf,
            &mut cursor,
            &fit_u32(self.entries.len(), "sample_count")?.to_be_bytes(),
        );
        for entry in &self.entries {
            put(buf, &mut cursor, &entry.initialization_vector);
            if self.uses_subsamples() {
                put(
                    buf,
                    &mut cursor,
                    &fit_u16(entry.subsamples.len(), "NumberOfEntries")?.to_be_bytes(),
                );
                for sub in &entry.subsamples {
                    put(buf, &mut cursor, &sub.bytes_of_clear_data.to_be_bytes());
                    put(buf, &mut cursor, &sub.bytes_of_encrypted_data.to_be_bytes());
                }
            }
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// Whether a box's bytes are a `uuid` box with the extended type `usertype`.
#[must_use]
pub fn is_uuid_box(bytes: &[u8], usertype: &[u8; UUID_TYPE_SIZE]) -> bool {
    crate::box_types::parse_box(bytes).is_ok_and(|(item, _)| {
        item.four_cc() == crate::box_types::UUID && item.header.usertype.as_ref() == Some(usertype)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
        let mut out = alloc::vec![0u8; value.serialized_len()];
        let n = value.serialize_into(&mut out).unwrap();
        assert_eq!(n, out.len());
        out
    }

    /// Constructed from PIFF 1.1 5.3.2: no tool writes the override flag, so
    /// this box is built from the syntax table, not read from a file.
    #[test]
    fn override_flag_reads_its_own_iv_size_and_kid() {
        let params = PiffEncryptionParams::new(PiffAlgorithm::AesCbc, 16, [0x11; KEY_ID_LEN]);
        let built = PiffSampleEncryptionBox::new(
            Some(params),
            true,
            alloc::vec![PiffSampleEntry::new(
                alloc::vec![0x22; 16],
                alloc::vec![PiffSubsample::new(32, 512)],
            )],
        );
        let bytes = bytes_of(&built);
        assert_eq!(bytes.len(), 8 + 16 + 4 + 20 + 4 + 16 + 2 + 6);
        assert_eq!(&bytes[28..31], &[0, 0, 2]);
        assert_eq!(bytes[31], 16);
        let read = PiffSampleEncryptionBox::parse_with_iv_size(&bytes, 8).unwrap();
        assert_eq!(read, built);
        assert_eq!(read.overrides().unwrap().algorithm(), PiffAlgorithm::AesCbc);
        assert_eq!(
            read.entries()[0].subsamples()[0].bytes_of_encrypted_data(),
            512
        );
    }

    #[test]
    fn sample_count_past_the_body_is_refused() {
        let mut bytes = bytes_of(&PiffSampleEncryptionBox::new(None, false, alloc::vec![]));
        let at = bytes.len() - 4;
        bytes[at..].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(PiffSampleEncryptionBox::parse_with_iv_size(&bytes, 8).is_err());
    }

    #[test]
    fn pssh_round_trips_in_the_largesize_form() {
        let mut built = PiffProtectionSystemHeaderBox::new(PLAYREADY_SYSTEM_ID, alloc::vec![1, 2]);
        built.largesize = true;
        let bytes = bytes_of(&built);
        assert_eq!(&bytes[..4], &1u32.to_be_bytes());
        assert_eq!(PiffProtectionSystemHeaderBox::parse(&bytes).unwrap(), built);
    }

    #[test]
    fn algorithm_labels_are_lossless() {
        assert_eq!(PiffAlgorithm::from_value(1).to_string(), "AES-128 CTR");
        assert_eq!(PiffAlgorithm::from_value(9).to_string(), "reserved(0x09)");
        assert_eq!(PiffAlgorithm::from_value(9).value(), 9);
    }
}
