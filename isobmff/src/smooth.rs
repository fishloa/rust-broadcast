//! The Smooth Streaming `uuid` boxes of a fragment's `traf` — [MS-SSTR]
//! sections 2.2.4.4 (`TfxdBox`) and 2.2.4.5 (`TfrfBox`).
//!
//! `tfxd` carries the absolute start time and duration of its own fragment,
//! `tfrf` those of the fragments after it (live look-ahead). Version 0 writes
//! 32-bit times, version 1 64-bit times. The `tfrf` `FragmentCount` is one
//! byte: the ABNF says `UINT8` while the prose says 4 bytes, and real files
//! settle it (`ffmpeg -f ismv -ism_lookahead 2` writes 61-byte boxes for two
//! entries). Any `VendorExtensionUUIDBox` children are carried as read.
//!
//! Source: `private/specs-verified/microsoft/isobmff/ms-sstr-tfxd-tfrf.md`
//! (MS-SSTR v20241119 2.2.4.4-2.2.4.5); the one-byte count is recorded in
//! `private/specs-verified/de-facto/isobmff/undocumented-boxes-4258.md` 12(a).

use alloc::vec::Vec;

use broadcast_core::error::BufferTooShort;
use broadcast_core::len::{fit_u8, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{
    OpaqueBox, capture_children, put, uuid_full_box, uuid_full_box_len, write_uuid_full_box_header,
};
use crate::box_types::{BoxIter, UUID, UUID_TYPE_SIZE};
use crate::cenc::{SAIO, SAIZ, SENC};
use crate::error::{Error, Result};
use crate::movie_fragment::{TFHD, TRAF, TrackFragmentHeaderBox};
use crate::piff::PIFF_SAMPLE_ENCRYPTION_UUID;
use crate::segments::MOOF;

/// Extended type of the `TfxdBox` (`6d1d9b05-42d5-44e6-80e2-141daff757b2`,
/// 2.2.4.4).
pub const TFXD_UUID: [u8; UUID_TYPE_SIZE] = [
    0x6D, 0x1D, 0x9B, 0x05, 0x42, 0xD5, 0x44, 0xE6, 0x80, 0xE2, 0x14, 0x1D, 0xAF, 0xF7, 0x57, 0xB2,
];
/// Extended type of the `TfrfBox` (`d4807ef2-ca39-4695-8e54-26cb9e46a79f`,
/// 2.2.4.5).
pub const TFRF_UUID: [u8; UUID_TYPE_SIZE] = [
    0xD4, 0x80, 0x7E, 0xF2, 0xCA, 0x39, 0x46, 0x95, 0x8E, 0x54, 0x26, 0xCB, 0x9E, 0x46, 0xA7, 0x9F,
];
/// The version that writes 32-bit times.
pub const VERSION_32: u8 = 0;
/// The version that writes 64-bit times.
pub const VERSION_64: u8 = 1;

const U32_LEN: usize = core::mem::size_of::<u32>();
const U64_LEN: usize = core::mem::size_of::<u64>();
const COUNT_LEN: usize = 1;
/// A 64-bit time and duration pair.
const PAIR_64_LEN: usize = U64_LEN + U64_LEN;
/// A 32-bit time and duration pair.
const PAIR_32_LEN: usize = U32_LEN + U32_LEN;

/// One absolute time and duration pair, in the track's timescale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FragmentTime {
    absolute_time: u64,
    duration: u64,
}

impl FragmentTime {
    /// Build one.
    #[must_use]
    pub const fn new(absolute_time: u64, duration: u64) -> Self {
        Self {
            absolute_time,
            duration,
        }
    }

    /// `FragmentAbsoluteTime`.
    #[must_use]
    pub const fn absolute_time(&self) -> u64 {
        self.absolute_time
    }

    /// `FragmentDuration`.
    #[must_use]
    pub const fn duration(&self) -> u64 {
        self.duration
    }

    const fn len(version: u8) -> usize {
        if version == VERSION_64 {
            PAIR_64_LEN
        } else {
            PAIR_32_LEN
        }
    }

    fn read(cursor: &mut Reader<'_>, version: u8, what: &'static str) -> Result<Self> {
        Ok(if version == VERSION_64 {
            Self::new(cursor.u64(what)?, cursor.u64(what)?)
        } else {
            Self::new(u64::from(cursor.u32(what)?), u64::from(cursor.u32(what)?))
        })
    }

    fn write(&self, buf: &mut [u8], cursor: &mut usize, version: u8) -> Result<()> {
        if version == VERSION_64 {
            put(buf, cursor, &self.absolute_time.to_be_bytes());
            put(buf, cursor, &self.duration.to_be_bytes());
        } else {
            let narrow =
                |value: u64, what| u32::try_from(value).map_err(|_| Error::InvalidInput(what));
            put(
                buf,
                cursor,
                &narrow(self.absolute_time, "FragmentAbsoluteTime32")?.to_be_bytes(),
            );
            put(
                buf,
                cursor,
                &narrow(self.duration, "FragmentDuration32")?.to_be_bytes(),
            );
        }
        Ok(())
    }
}

fn check_version(version: u8, what: &'static str) -> Result<()> {
    if version == VERSION_32 || version == VERSION_64 {
        Ok(())
    } else {
        Err(Error::InvalidInput(what))
    }
}

/// The parts a `tfxd` and a `tfrf` share after their fields.
fn children_len(children: &[OpaqueBox], trailing: &[u8]) -> usize {
    children
        .iter()
        .map(Serialize::serialized_len)
        .sum::<usize>()
        + trailing.len()
}

fn write_children(
    buf: &mut [u8],
    cursor: &mut usize,
    children: &[OpaqueBox],
    trailing: &[u8],
) -> Result<()> {
    for child in children {
        *cursor += child.serialize_into(&mut buf[*cursor..])?;
    }
    put(buf, cursor, trailing);
    Ok(())
}

// ---------------------------------------------------------------------------
// tfxd — 2.2.4.4
// ---------------------------------------------------------------------------

/// The `TfxdBox` (2.2.4.4): this fragment's absolute start time and duration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TfxdBox {
    version: u8,
    flags: u32,
    time: FragmentTime,
    children: Vec<OpaqueBox>,
    trailing: Vec<u8>,
    largesize: bool,
}

impl TfxdBox {
    /// Build a version-1 (64-bit) box.
    #[must_use]
    pub const fn new(fragment_absolute_time: u64, fragment_duration: u64) -> Self {
        Self {
            version: VERSION_64,
            flags: 0,
            time: FragmentTime::new(fragment_absolute_time, fragment_duration),
            children: Vec::new(),
            trailing: Vec::new(),
            largesize: false,
        }
    }

    /// Write the times as 32-bit fields (version 0) instead.
    #[must_use]
    pub const fn with_32_bit_times(mut self) -> Self {
        self.version = VERSION_32;
        self
    }

    /// The FullBox version (0: 32-bit times, 1: 64-bit times).
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags (reserved).
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `FragmentAbsoluteTime`.
    #[must_use]
    pub const fn fragment_absolute_time(&self) -> u64 {
        self.time.absolute_time
    }

    /// `FragmentDuration`.
    #[must_use]
    pub const fn fragment_duration(&self) -> u64 {
        self.time.duration
    }

    /// The `VendorExtensionUUIDBox` children, as read.
    #[must_use]
    pub fn children(&self) -> &[OpaqueBox] {
        &self.children
    }

    /// Bytes after the children that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for TfxdBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "tfxd";
        let full = uuid_full_box(bytes, &TFXD_UUID, what)?;
        check_version(full.version, what)?;
        let mut cursor = Reader::new(full.body);
        let time = FragmentTime::read(&mut cursor, full.version, what)?;
        let (children, trailing) = capture_children(cursor.rest()).into_parts();
        Ok(Self {
            version: full.version,
            flags: full.flags,
            time,
            children,
            trailing,
            largesize: full.largesize,
        })
    }
}

impl Serialize for TfxdBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        uuid_full_box_len(
            FragmentTime::len(self.version) + children_len(&self.children, &self.trailing),
            self.largesize,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        check_version(self.version, "tfxd")?;
        let need = self.serialized_len();
        need_out(buf, need, "TfxdBox")?;
        let mut cursor = write_uuid_full_box_header(
            buf,
            &TFXD_UUID,
            need,
            self.largesize,
            self.version,
            self.flags,
        )?;
        self.time.write(buf, &mut cursor, self.version)?;
        write_children(buf, &mut cursor, &self.children, &self.trailing)?;
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// tfrf — 2.2.4.5
// ---------------------------------------------------------------------------

/// The `TfrfBox` (2.2.4.5): the absolute start times and durations of the
/// fragments after this one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TfrfBox {
    version: u8,
    flags: u32,
    fragments: Vec<FragmentTime>,
    children: Vec<OpaqueBox>,
    trailing: Vec<u8>,
    largesize: bool,
}

impl TfrfBox {
    /// Build a version-1 (64-bit) box.
    #[must_use]
    pub fn new(fragments: Vec<FragmentTime>) -> Self {
        Self {
            version: VERSION_64,
            flags: 0,
            fragments,
            children: Vec::new(),
            trailing: Vec::new(),
            largesize: false,
        }
    }

    /// Write the times as 32-bit fields (version 0) instead.
    #[must_use]
    pub fn with_32_bit_times(mut self) -> Self {
        self.version = VERSION_32;
        self
    }

    /// The FullBox version (0: 32-bit times, 1: 64-bit times).
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags (reserved).
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// One time and duration per following fragment, in order.
    #[must_use]
    pub fn fragments(&self) -> &[FragmentTime] {
        &self.fragments
    }

    /// The `VendorExtensionUUIDBox` children, as read.
    #[must_use]
    pub fn children(&self) -> &[OpaqueBox] {
        &self.children
    }

    /// Bytes after the children that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for TfrfBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "tfrf";
        let full = uuid_full_box(bytes, &TFRF_UUID, what)?;
        check_version(full.version, what)?;
        let body = full.body;
        let mut cursor = Reader::new(body);
        let count = usize::from(cursor.u8(what)?);
        let fragments = (0..count)
            .map(|_| FragmentTime::read(&mut cursor, full.version, what))
            .collect::<Result<Vec<_>>>()?;
        let (children, trailing) = capture_children(cursor.rest()).into_parts();
        Ok(Self {
            version: full.version,
            flags: full.flags,
            fragments,
            children,
            trailing,
            largesize: full.largesize,
        })
    }
}

impl Serialize for TfrfBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        uuid_full_box_len(
            COUNT_LEN
                + self.fragments.len() * FragmentTime::len(self.version)
                + children_len(&self.children, &self.trailing),
            self.largesize,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        check_version(self.version, "tfrf")?;
        let need = self.serialized_len();
        need_out(buf, need, "TfrfBox")?;
        let mut cursor = write_uuid_full_box_header(
            buf,
            &TFRF_UUID,
            need,
            self.largesize,
            self.version,
            self.flags,
        )?;
        put(
            buf,
            &mut cursor,
            &[fit_u8(self.fragments.len(), "FragmentCount")?],
        );
        for fragment in &self.fragments {
            fragment.write(buf, &mut cursor, self.version)?;
        }
        write_children(buf, &mut cursor, &self.children, &self.trailing)?;
        Ok(cursor)
    }
}

/// How [`fragment_state`]'s box walk classified a Smooth fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FragmentState {
    /// No encryption box anywhere; safe to demux.
    Clear,
    /// A `senc`/`saiz`/`saio` (or PIFF `uuid`) box inside a `moof`/`traf`.
    Encrypted,
    /// A malformed or truncated `moof`, a top-level box that does not parse,
    /// or a byte run with no `moof` at all: it cannot be proven clear and is
    /// not provably encrypted either.
    Undetermined,
}

impl FragmentState {
    /// Stable label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Encrypted => "encrypted",
            Self::Undetermined => "undetermined",
        }
    }
}

broadcast_core::impl_spec_display!(FragmentState);

/// Classify a fetched fragment (MS-SSTR 2.2.4: `moof( mfhd traf( tfhd trun
/// tfxd [tfrf] ) ) mdat`), distinguishing a genuinely encrypted one from a
/// malformed or truncated one so the caller's error is accurate.
///
/// Only the `moof` box and its `traf` children are inspected (`senc`/`saiz`/
/// `saio` and the PIFF sample-encryption `uuid` can only legitimately sit
/// there); a byte scan of the whole fragment would trip on a four-byte run in
/// clear `mdat` payload. The walk reads every box header through
/// [`BoxIter`], so a `moof` in the 64-bit `largesize` form or the `size == 0`
/// to-end form is walked like any other. A fragment that cannot be walked to
/// the end after a `moof` was seen, or without ever seeing one, fails closed
/// as [`FragmentState::Undetermined`].
#[must_use]
pub fn fragment_state(bytes: &[u8]) -> FragmentState {
    let mut saw_moof = false;
    for item in BoxIter::new(bytes) {
        let Ok(item) = item else {
            return FragmentState::Undetermined;
        };
        if !item.header.box_type.is(&MOOF) {
            continue;
        }
        saw_moof = true;
        match moof_is_encrypted(item.body) {
            Some(true) => return FragmentState::Encrypted,
            None => return FragmentState::Undetermined,
            Some(false) => {}
        }
    }
    if saw_moof {
        FragmentState::Clear
    } else {
        FragmentState::Undetermined
    }
}

fn moof_is_encrypted(moof_body: &[u8]) -> Option<bool> {
    for child in BoxIter::new(moof_body) {
        let child = child.ok()?;
        if !child.header.box_type.is(&TRAF) {
            continue;
        }
        for grandchild in BoxIter::new(child.body) {
            let grandchild = grandchild.ok()?;
            let box_type = grandchild.header.box_type;
            if box_type.is(&SENC) || box_type.is(&SAIZ) || box_type.is(&SAIO) {
                return Some(true);
            }
            if box_type.is(&UUID)
                && grandchild.header.usertype.as_ref() == Some(&PIFF_SAMPLE_ENCRYPTION_UUID)
            {
                return Some(true);
            }
        }
    }
    Some(false)
}

/// The wire `tfhd@track_ID` of a fragment's first `traf`, read without any
/// `moov`.
///
/// A Smooth manifest carries no track id, yet every fragment's `tfhd` must
/// match a `trak` of the init segment the client synthesises, so the id is
/// taken from the first fragment fetched.
///
/// # Errors
/// [`Error::UnexpectedBox`] when the fragment has no `moof`, a short-input error when its `moof` has no
/// `traf`; the box parser's own error for a malformed box.
pub fn fragment_track_id(fragment: &[u8]) -> Result<broadcast_core::ids::TrackId> {
    for item in BoxIter::new(fragment) {
        let item = item?;
        if item.header.box_type.is(&MOOF) {
            for child in BoxIter::new(item.body) {
                let child = child?;
                if !child.header.box_type.is(&TRAF) {
                    continue;
                }
                for grandchild in BoxIter::new(child.body) {
                    let grandchild = grandchild?;
                    if grandchild.header.box_type.is(&TFHD) {
                        return Ok(TrackFragmentHeaderBox::parse_body(grandchild.body)?.track_id);
                    }
                }
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    1,
                    0,
                    "traf missing tfhd",
                )));
            }
            return Err(Error::BufferTooShort(BufferTooShort::new(
                1,
                0,
                "moof missing traf",
            )));
        }
    }
    Err(Error::UnexpectedBox { expected: "moof" })
}

/// The `tfxd` box (MS-SSTR 2.2.4.4) of a fragment's first `traf`, `None` when
/// the fragment carries none (a server may omit it; the request's own start
/// time then stands in) or the `moof` cannot be walked.
#[must_use]
pub fn fragment_tfxd(fragment: &[u8]) -> Option<TfxdBox> {
    let moof = BoxIter::new(fragment)
        .map(|item| item.ok())
        .find(|item| item.as_ref().is_none_or(|bx| bx.header.box_type.is(&MOOF)))??;
    let traf = BoxIter::new(moof.body)
        .map(|item| item.ok())
        .find(|item| item.as_ref().is_none_or(|bx| bx.header.box_type.is(&TRAF)))??;
    for grandchild in BoxIter::new(traf.body) {
        let grandchild = grandchild.ok()?;
        if grandchild.header.box_type.is(&UUID)
            && grandchild.header.usertype.as_ref() == Some(&TFXD_UUID)
        {
            return TfxdBox::parse(grandchild.bytes).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    fn compact_box(box_type: &[u8; 4], body: &[u8]) -> alloc::vec::Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(box_type);
        out.extend_from_slice(body);
        out
    }

    fn wide_box(box_type: &[u8; 4], body: &[u8]) -> alloc::vec::Vec<u8> {
        let mut out = 1u32.to_be_bytes().to_vec();
        out.extend_from_slice(box_type);
        out.extend_from_slice(&((body.len() + 16) as u64).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn an_encrypted_fragment_is_encrypted_in_either_box_size_form() {
        let senc = compact_box(b"senc", &[0, 0, 0, 0, 0, 0, 0, 0]);
        let traf = compact_box(b"traf", &senc);
        let compact = compact_box(b"moof", &traf);
        let wide = wide_box(b"moof", &traf);
        assert_eq!(fragment_state(&compact), FragmentState::Encrypted);
        assert_eq!(fragment_state(&wide), FragmentState::Encrypted);
        let clear = wide_box(
            b"moof",
            &compact_box(b"traf", &compact_box(b"tfhd", &[0; 8])),
        );
        assert_eq!(fragment_state(&clear), FragmentState::Clear);
    }

    #[test]
    fn a_walk_that_cannot_frame_a_box_or_reaches_the_end_without_a_moof_is_undetermined() {
        assert_eq!(fragment_state(&[0, 0, 0]), FragmentState::Undetermined);
        assert_eq!(
            fragment_state(&compact_box(b"mdat", &[1, 2, 3])),
            FragmentState::Undetermined
        );
    }

    #[test]
    fn fragment_state_labels_are_stable() {
        for (state, label) in [
            (FragmentState::Clear, "clear"),
            (FragmentState::Encrypted, "encrypted"),
            (FragmentState::Undetermined, "undetermined"),
        ] {
            assert_eq!(state.name(), label);
            assert_eq!(alloc::format!("{state}"), label);
        }
    }

    use super::*;

    fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
        let mut out = alloc::vec![0u8; value.serialized_len()];
        let n = value.serialize_into(&mut out).unwrap();
        assert_eq!(n, out.len());
        out
    }

    #[test]
    fn tfxd_serialize_reports_the_full_box_length() {
        let t = TfxdBox::new(0x0011_2233_4455_6677, 0x0089_ABCD);
        let mut buf = alloc::vec![0u8; t.serialized_len()];
        let n = t.serialize_into(&mut buf).unwrap();
        assert_eq!(n, t.serialized_len());
        assert_eq!(
            n,
            8 + 16 + 4 + 16,
            "header, usertype, full box, two 64-bit times"
        );
        assert_eq!(TfxdBox::parse(&buf).unwrap(), t);
    }

    /// Constructed from MS-SSTR 2.2.4.4: no installed tool writes version 0.
    #[test]
    fn tfxd_version_0_writes_32_bit_times() {
        let built = TfxdBox::new(7, 9).with_32_bit_times();
        let bytes = bytes_of(&built);
        assert_eq!(bytes.len(), 8 + 16 + 4 + 8);
        assert_eq!(&bytes[28..], &[0, 0, 0, 7, 0, 0, 0, 9]);
        assert_eq!(TfxdBox::parse(&bytes).unwrap(), built);
        assert!(
            TfxdBox::new(u64::from(u32::MAX) + 1, 0)
                .with_32_bit_times()
                .serialize_into(&mut [0u8; 64])
                .is_err()
        );
    }

    /// Constructed from MS-SSTR 2.2.4.5 with the real-file one-byte count.
    #[test]
    fn tfrf_version_0_and_a_vendor_child_round_trip() {
        let mut built = TfrfBox::new(alloc::vec![
            FragmentTime::new(1, 2),
            FragmentTime::new(3, 4)
        ])
        .with_32_bit_times();
        built
            .children
            .push(OpaqueBox::new(*b"uuid", alloc::vec![0x5A; 16]));
        let bytes = bytes_of(&built);
        assert_eq!(bytes.len(), 8 + 16 + 4 + 1 + 2 * 8 + 24);
        assert_eq!(bytes[28], 2);
        assert_eq!(TfrfBox::parse(&bytes).unwrap(), built);
    }

    #[test]
    fn an_unknown_version_is_refused() {
        let mut bytes = bytes_of(&TfxdBox::new(1, 2));
        bytes[24] = 2;
        assert!(TfxdBox::parse(&bytes).is_err());
    }
}
