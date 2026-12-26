//! Muxcode Descriptor — Rec. ITU-T H.222.0 (08/2023) | ISO/IEC 13818-1
//! §2.6.48, Table 2-79 (tag 0x21).
//!
//! Carries `MuxCodeTableEntry()` structures, ISO/IEC 14496-1:2010 §7.4.2.5
//! (`private/specs-verified/dvb/dvb-si/descriptors/iso_14496_1/7.4.2-m4mux-configuration.md`):
//! templates that say how one M4Mux (formerly FlexMux) packet is shared between
//! channels. [`MuxcodeDescriptor::typed_entries`] reads them.
//!
//! No broadcast capture carries the descriptor; the layout is checked against
//! the standard and against descriptors encoded by TSDuck.

use super::descriptor_body;
use crate::error::{Error, Result};
use crate::wire::sized_run;
use alloc::vec::Vec;
use broadcast_core::len::{fit_mask, fit_u8, need_out};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for Muxcode_descriptor.
pub const TAG: u8 = 0x21;
const HEADER_LEN: usize = 2;
/// Width of a one-byte field.
const BYTE_LEN: usize = 1;
/// Bytes of one slot: `m4MuxChannel` and `numberOfBytes`.
const SLOT_LEN: usize = 2;
/// Mask of the 4-bit `MuxCode` and `version`.
const NIBBLE_MASK: u8 = 0x0F;
const MUX_CODE_SHIFT: u8 = 4;
/// Mask of the 5-bit `slotCount`.
const SLOT_COUNT_MASK: u8 = 0x1F;
const SLOT_COUNT_SHIFT: u8 = 3;
/// Mask of the 3-bit `repetitionCount`.
const REPETITION_COUNT_MASK: u8 = 0x07;

/// One slot of a [`MuxCodeSubstructure`]: a run of bytes for one channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MuxCodeSlot {
    /// `m4MuxChannel` the bytes belong to.
    pub channel: u8,
    /// `numberOfBytes` in the slot.
    pub number_of_bytes: u8,
}

impl MuxCodeSlot {
    /// `number_of_bytes` bytes for `channel`.
    #[must_use]
    pub const fn new(channel: u8, number_of_bytes: u8) -> Self {
        Self {
            channel,
            number_of_bytes,
        }
    }
}

/// One substructure of a [`MuxCodeTableEntry`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MuxCodeSubstructure {
    /// `repetitionCount` (3 bits); 0 repeats the substructure without end and
    /// is meant for the last substructure of an entry.
    pub repetition_count: u8,
    /// The slots (`slotCount` is 5 bits: at most 31), in wire order.
    pub slots: Vec<MuxCodeSlot>,
}

impl MuxCodeSubstructure {
    /// `slots`, repeated `repetition_count` times.
    #[must_use]
    pub const fn new(repetition_count: u8, slots: Vec<MuxCodeSlot>) -> Self {
        Self {
            repetition_count,
            slots,
        }
    }
}

/// `MuxCodeTableEntry()` — ISO/IEC 14496-1:2010 §7.4.2.5.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MuxCodeTableEntry<'a> {
    /// `MuxCode` (4 bits): the number packets refer to the entry by.
    pub mux_code: u8,
    /// `version` (4 bits) of the entry.
    pub version: u8,
    /// The substructures, in wire order.
    pub substructures: Vec<MuxCodeSubstructure>,
    /// Bytes inside `length` after the last substructure, preserved verbatim.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub trailing: &'a [u8],
}

impl MuxCodeTableEntry<'_> {
    /// Entry `mux_code` at `version`.
    #[must_use]
    pub const fn new(mux_code: u8, version: u8, substructures: Vec<MuxCodeSubstructure>) -> Self {
        Self {
            mux_code,
            version,
            substructures,
            trailing: &[],
        }
    }

    /// The value of the `length` field: every byte after it.
    fn body_len(&self) -> usize {
        BYTE_LEN
            + BYTE_LEN
            + self
                .substructures
                .iter()
                .map(|s| BYTE_LEN + s.slots.len() * SLOT_LEN)
                .sum::<usize>()
            + self.trailing.len()
    }
}

impl<'a> MuxCodeTableEntry<'a> {
    fn read(r: &mut Reader<'a>) -> Result<Self> {
        let mut entry = sized_run(r, "MuxCodeTableEntry length", "MuxCodeTableEntry")?;
        let head = entry.u8("MuxCode")?;
        let substructure_count = entry.u8("substructureCount")?;
        let mut substructures = Vec::new();
        for _ in 0..substructure_count {
            let counts = entry.u8("slotCount")?;
            let slot_run = usize::from(counts >> SLOT_COUNT_SHIFT) * SLOT_LEN;
            let slots = entry
                .bytes(slot_run, "MuxCodeTableEntry slots")?
                .chunks_exact(SLOT_LEN)
                .map(|slot| MuxCodeSlot::new(slot[0], slot[1]))
                .collect();
            substructures.push(MuxCodeSubstructure {
                repetition_count: counts & REPETITION_COUNT_MASK,
                slots,
            });
        }
        Ok(Self {
            mux_code: head >> MUX_CODE_SHIFT,
            version: head & NIBBLE_MASK,
            substructures,
            trailing: entry.rest(),
        })
    }
}

impl Serialize for MuxCodeTableEntry<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BYTE_LEN + self.body_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "MuxCodeTableEntry")?;
        let mut w = Writer::new(buf);
        w.u8(
            fit_u8(self.body_len(), "MuxCodeTableEntry length")?,
            "MuxCodeTableEntry length",
        )?;
        w.u8(
            (fit_mask(self.mux_code, NIBBLE_MASK, "MuxCode")? << MUX_CODE_SHIFT)
                | fit_mask(self.version, NIBBLE_MASK, "version")?,
            "MuxCode",
        )?;
        w.u8(
            fit_u8(self.substructures.len(), "substructureCount")?,
            "substructureCount",
        )?;
        for s in &self.substructures {
            let slot_count = fit_mask(
                fit_u8(s.slots.len(), "slotCount")?,
                SLOT_COUNT_MASK,
                "slotCount",
            )?;
            w.u8(
                (slot_count << SLOT_COUNT_SHIFT)
                    | fit_mask(s.repetition_count, REPETITION_COUNT_MASK, "repetitionCount")?,
                "slotCount",
            )?;
            for slot in &s.slots {
                w.u8(slot.channel, "m4MuxChannel")?;
                w.u8(slot.number_of_bytes, "numberOfBytes")?;
            }
        }
        w.bytes(self.trailing, "trailing")?;
        Ok(w.position())
    }
}

/// The entries of a [`MuxcodeDescriptor`], typed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MuxCodeTable<'a> {
    /// Every entry, in wire order.
    Entries(#[cfg_attr(feature = "serde", serde(borrow))] Vec<MuxCodeTableEntry<'a>>),
    /// The bytes do not follow `MuxCodeTableEntry()`.
    Unparsed {
        /// The descriptor body as carried.
        bytes: &'a [u8],
        /// Why it is not typed.
        #[cfg_attr(
            feature = "serde",
            serde(serialize_with = "crate::descriptors::serialize_display")
        )]
        error: Error,
    },
}

/// Fields of the JSON form of [`MuxcodeDescriptor`].
#[cfg(feature = "serde")]
const JSON_FIELDS: usize = 2;

/// Muxcode Descriptor.
///
/// ```
/// use broadcast_core::{Parse, Serialize};
/// use dvb_si::descriptors::muxcode::{
///     MuxCodeSlot, MuxCodeSubstructure, MuxCodeTable, MuxCodeTableEntry, MuxcodeDescriptor,
/// };
///
/// let entries = vec![MuxCodeTableEntry::new(
///     4,
///     1,
///     vec![MuxCodeSubstructure::new(7, vec![MuxCodeSlot::new(1, 253)])],
/// )];
/// let mut storage = Vec::new();
/// let bytes = MuxcodeDescriptor::with_entries(&entries, &mut storage)
///     .and_then(|d| d.try_to_bytes())
///     .unwrap();
/// let read = MuxcodeDescriptor::parse(&bytes).unwrap();
/// assert_eq!(read.typed_entries(), MuxCodeTable::Entries(entries));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct MuxcodeDescriptor<'a> {
    /// The `MuxCodeTableEntry()` run (wire bytes, unchanged on round-trip).
    ///
    /// **Deprecated:** read it through [`Self::typed_entries`]
    /// ([`MuxCodeTable::Unparsed`] carries bytes that do not parse) and build
    /// with [`Self::with_entries`]. The field is removed in the next breaking
    /// version (#5270).
    #[deprecated(
        since = "17.5.0",
        note = "read through `typed_entries`, build with `with_entries`; the field is removed in the next breaking version (#5270)"
    )]
    pub mux_code_table_entries: &'a [u8],
}

impl<'a> MuxcodeDescriptor<'a> {
    #[expect(deprecated)]
    const fn from_body(mux_code_table_entries: &'a [u8]) -> Self {
        Self {
            mux_code_table_entries,
        }
    }

    #[expect(deprecated)]
    const fn body(&self) -> &'a [u8] {
        self.mux_code_table_entries
    }

    /// Build a descriptor that carries `entries`, whose wire form is written
    /// to `storage` (cleared first) and borrowed from it.
    ///
    /// # Errors
    /// Those of serializing an entry.
    pub fn with_entries(
        entries: &[MuxCodeTableEntry<'_>],
        storage: &'a mut Vec<u8>,
    ) -> Result<Self> {
        storage.clear();
        for entry in entries {
            entry.serialize_append(storage)?;
        }
        Ok(Self::from_body(storage))
    }

    /// The entries, typed. Bytes that do not parse are
    /// [`MuxCodeTable::Unparsed`] and never fail the descriptor.
    #[must_use]
    pub fn typed_entries(&self) -> MuxCodeTable<'a> {
        let bytes = self.body();
        let mut r = Reader::new(bytes);
        let mut entries = Vec::new();
        while r.remaining() > 0 {
            match MuxCodeTableEntry::read(&mut r) {
                Ok(entry) => entries.push(entry),
                Err(error) => return MuxCodeTable::Unparsed { bytes, error },
            }
        }
        MuxCodeTable::Entries(entries)
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for MuxcodeDescriptor<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = serializer.serialize_struct("MuxcodeDescriptor", JSON_FIELDS)?;
        st.serialize_field("mux_code_table_entries", &self.body())?;
        st.serialize_field("typed_entries", &self.typed_entries())?;
        st.end()
    }
}

impl<'a> Parse<'a> for MuxcodeDescriptor<'a> {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "MuxcodeDescriptor",
            "unexpected tag for Muxcode_descriptor",
        )?;
        Ok(Self::from_body(body))
    }
}

impl Serialize for MuxcodeDescriptor<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN + self.body().len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "MuxcodeDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, self.body().len())?;
        buf[HEADER_LEN..len].copy_from_slice(self.body());
        Ok(len)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for MuxcodeDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "MUXCODE";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_empty() {
        let d = MuxcodeDescriptor::parse(&[TAG, 0]).unwrap();
        assert!(d.body().is_empty());
    }

    #[test]
    fn parse_with_data() {
        let bytes = [TAG, 3, 0xAA, 0xBB, 0xCC];
        let d = MuxcodeDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.body(), &[0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = MuxcodeDescriptor::parse(&[0x02, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x02, .. }));
    }

    #[test]
    fn serialize_round_trip() {
        let d = MuxcodeDescriptor::from_body(&[0x11, 0x22, 0x33]);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let reparsed = MuxcodeDescriptor::parse(&buf).unwrap();
        assert_eq!(d, reparsed);
    }

    #[test]
    fn serialize_rejects_small_buffer() {
        let d = MuxcodeDescriptor::from_body(&[1, 2]);
        let mut tiny = vec![0u8; 2];
        let err = d.serialize_into(&mut tiny).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(..)));
    }

    fn cases() -> Vec<(Vec<MuxCodeTableEntry<'static>>, Vec<u8>)> {
        let mut odd = MuxCodeTableEntry::new(15, 12, vec![]);
        odd.trailing = &[0xAA];
        vec![
            (vec![], vec![]),
            (vec![odd], vec![3, 0xFC, 0, 0xAA]),
            (
                vec![
                    MuxCodeTableEntry::new(
                        6,
                        7,
                        vec![
                            MuxCodeSubstructure::new(4, vec![]),
                            MuxCodeSubstructure::new(
                                0,
                                vec![MuxCodeSlot::new(0xF0, 0x10), MuxCodeSlot::new(1, 0xFD)],
                            ),
                        ],
                    ),
                    MuxCodeTableEntry::new(0, 0, vec![]),
                ],
                vec![8, 0x67, 2, 0x04, 0x10, 0xF0, 0x10, 0x01, 0xFD, 2, 0, 0],
            ),
        ]
    }

    #[test]
    fn typed_entries_round_trip() {
        for (entries, body) in cases() {
            let mut storage = vec![0xFF];
            let d = MuxcodeDescriptor::with_entries(&entries, &mut storage).unwrap();
            assert_eq!(d.body(), body);
            assert_eq!(d.typed_entries(), MuxCodeTable::Entries(entries));
        }
    }

    /// Any cut or replaced byte leaves a descriptor that parses, and entries
    /// that are either `Unparsed` with every byte or write the same bytes.
    #[test]
    fn hostile_entries_keep_their_bytes() {
        let rewrite = |body: &[u8]| {
            let mut wire = vec![TAG, body.len() as u8];
            wire.extend_from_slice(body);
            let d = MuxcodeDescriptor::parse(&wire).unwrap();
            match d.typed_entries() {
                MuxCodeTable::Entries(entries) => {
                    let mut storage = Vec::new();
                    let built = MuxcodeDescriptor::with_entries(&entries, &mut storage).unwrap();
                    assert_eq!(built.body(), body);
                }
                MuxCodeTable::Unparsed { bytes, .. } => assert_eq!(bytes, body),
            }
        };
        for (_, body) in cases() {
            for cut in 0..=body.len() {
                rewrite(&body[..cut]);
            }
            for i in 0..body.len() {
                for v in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
                    let mut b = body.clone();
                    b[i] = v;
                    rewrite(&b);
                }
            }
        }
        assert!(matches!(
            MuxcodeDescriptor::from_body(&[1, 0]).typed_entries(),
            MuxCodeTable::Unparsed {
                bytes: [1, 0],
                error: Error::BufferTooShort(_)
            }
        ));
    }

    #[test]
    fn changing_any_field_changes_the_bytes() {
        let bytes = |change: fn(&mut MuxCodeTableEntry<'_>)| {
            let slots = vec![MuxCodeSlot::new(1, 2)];
            let mut e = MuxCodeTableEntry::new(1, 1, vec![MuxCodeSubstructure::new(1, slots)]);
            change(&mut e);
            e.try_to_bytes().unwrap()
        };
        let base = bytes(|_| {});
        let changes: [fn(&mut MuxCodeTableEntry<'_>); 6] = [
            |e| e.mux_code = 2,
            |e| e.version = 2,
            |e| e.substructures[0].repetition_count = 2,
            |e| e.substructures[0].slots[0].channel = 2,
            |e| e.substructures[0].slots[0].number_of_bytes = 3,
            |e| e.trailing = &[0],
        ];
        for (i, change) in changes.into_iter().enumerate() {
            assert_ne!(bytes(change), base, "change {i}");
        }
    }

    #[test]
    fn values_the_syntax_cannot_carry_are_refused() {
        let slots = vec![MuxCodeSlot::new(1, 1); 32];
        for entry in [
            MuxCodeTableEntry::new(16, 0, vec![]),
            MuxCodeTableEntry::new(0, 16, vec![]),
            MuxCodeTableEntry::new(0, 0, vec![MuxCodeSubstructure::new(8, vec![])]),
            MuxCodeTableEntry::new(0, 0, vec![MuxCodeSubstructure::new(1, slots)]),
        ] {
            assert!(matches!(entry.try_to_bytes(), Err(Error::FieldOverflow(_))));
        }
    }
}
