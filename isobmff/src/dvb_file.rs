//! The DVB File Format boxes and index sample entries — ETSI TS 102 833
//! V1.2.1 (2011-03), the normative publication of DVB BlueBook A121.
//!
//! Parallel indexing: the DVB sample to group box `dstg` (5.3.4.2) and the DVB
//! sample group description box `dsgd` (5.3.4.3), both built on the index
//! configuration (5.3.2.2), index characteristics (5.3.2.3) and index
//! inaccuracy (5.3.2.4) structures. Serial indexing: the track-level `ixse`
//! and movie-level `mlix` index sample entries (5.3.3.2). Content protection:
//! the System Renewability Message container `srmc` and message `srmb` boxes
//! (5.4.6.2, 5.4.6.3).
//!
//! Source: `private/specs/mp4-registered/dvb/etsi_ts_102_833_v01.02.01_dvb_file_format.pdf`.
//!
//! An index element's payload, a group description entry and a System
//! Renewability Message are defined by the index type or the copy protection
//! system, not by these boxes, so each is carried as its bytes. Every reserved
//! field, unspecified trailing byte and additional box is carried as read, so
//! a rewritten box is byte-identical.

use alloc::vec::Vec;

use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::error::InvalidValue;
use broadcast_core::len::{fit_u8, fit_u16, fit_u32, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, ParsePrefix, Serialize};

use crate::box_support::{
    OpaqueBox, bounded_entry_count, capture_children, check_entry_count, full_box_body, put,
    same_bytes,
};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box, write_box_header,
    write_full_box_header,
};
use crate::error::{Error, Result};

/// `dstg`, the DVB sample to group box (5.3.4.2).
pub const DSTG: [u8; BOX_TYPE_SIZE] = *b"dstg";
/// `dsgd`, the DVB sample group description box (5.3.4.3).
pub const DSGD: [u8; BOX_TYPE_SIZE] = *b"dsgd";
/// `srmc`, the System Renewability Message container box (5.4.6.2).
pub const SRMC: [u8; BOX_TYPE_SIZE] = *b"srmc";
/// `srmb`, the System Renewability Message box (5.4.6.3).
pub const SRMB: [u8; BOX_TYPE_SIZE] = *b"srmb";
/// `ixse`, the DVB track-level index sample entry (5.3.3.2).
pub const IXSE: [u8; BOX_TYPE_SIZE] = *b"ixse";
/// `mlix`, the DVB movie-level index sample entry (5.3.3.2).
pub const MLIX: [u8; BOX_TYPE_SIZE] = *b"mlix";
/// The `index_type` that a 16-byte UUID qualifies (5.3.2.3).
pub const UUID_INDEX_TYPE: [u8; BOX_TYPE_SIZE] = *b"uuid";

const U8_LEN: usize = 1;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U24_LEN: usize = 3;
const U32_LEN: usize = core::mem::size_of::<u32>();
const UUID_LEN: usize = 16;
const SAMPLE_ENTRY_RESERVED_LEN: usize = 6;
const SAMPLE_ENTRY_FIXED_LEN: usize = SAMPLE_ENTRY_RESERVED_LEN + U16_LEN;
/// `sample_number` and `sample_count`: the header of a `dstg` index element.
const ELEMENT_HEADER_LEN: usize = 2 * U32_LEN;
/// `dstg`'s fixed fields: `index_type`, `instance_info`, `entry_count`.
const DSTG_FIXED_LEN: usize = 3 * U32_LEN;
/// `dsgd`'s fields after the index configuration: `default_length`,
/// `entry_count`.
const DSGD_COUNTS_LEN: usize = 2 * U32_LEN;
/// `CP_system_id`.
const CP_SYSTEM_ID_LEN: usize = U16_LEN;

/// `reserved(13)` ahead of the three index configuration flags.
const CONFIG_RESERVED_BITS: u32 = 13;
/// `reserved(7)` ahead of `any_instance_info_flag`.
const CHARACTERISTICS_RESERVED_BITS: u32 = 7;
/// Each accuracy field is four bits.
const ACCURACY_BITS: u32 = 4;
/// Bits in a flag.
const FLAG_BITS: u32 = 1;
/// An accuracy value at or above this provides a maximum inaccuracy.
const MAXIMUM_PROVIDED_FROM: u8 = 8;
const ACCURATE: u8 = 0;
const UNSPECIFIED: u8 = 1;
const HEURISTIC: u8 = 2;
const RESERVED_NO_MAXIMUM: u8 = 3;
const APPLICATION_NO_MAXIMUM_FIRST: u8 = 4;
const APPLICATION_NO_MAXIMUM_LAST: u8 = 7;
const MAXIMUM_SPECIFIED: u8 = 8;
const RESERVED_WITH_MAXIMUM: u8 = 9;
const APPLICATION_WITH_MAXIMUM_FIRST: u8 = 10;
/// The widest accuracy value.
const ACCURACY_MAX: u8 = (1 << ACCURACY_BITS) - 1;
/// `max_sample_inaccuracy` is 24 bits.
const MAX_SAMPLE_INACCURACY_MAX: u32 = (1 << (U24_LEN as u32 * u8::BITS)) - 1;

fn bit_error(what: &'static str) -> impl Fn(broadcast_core::bits::BitError) -> Error {
    move |_| Error::InvalidInput(what)
}

// ---------------------------------------------------------------------------
// Index inaccuracy — 5.3.2.4
// ---------------------------------------------------------------------------

/// An application-specific accuracy value, confined to the range one class of
/// table 7 allocates (`FIRST..=LAST`), so an [`Accuracy`] arm cannot hold a
/// value that belongs to the other class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct ApplicationValue<const FIRST: u8, const LAST: u8>(u8);

impl<const FIRST: u8, const LAST: u8> ApplicationValue<FIRST, LAST> {
    /// The value, or [`Error::InvalidValue`] when it lies outside `FIRST..=LAST`.
    pub fn new(value: u8) -> Result<Self> {
        if value < FIRST || value > LAST {
            return Err(Error::InvalidValue(InvalidValue::new(
                "accuracy",
                value as u64,
                "outside the range of this class of application-specific accuracy",
            )));
        }
        Ok(Self(value))
    }

    /// The four-bit wire value, within `FIRST..=LAST`.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl<const FIRST: u8, const LAST: u8> core::fmt::UpperHex for ApplicationValue<FIRST, LAST> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::UpperHex::fmt(&self.0, f)
    }
}

/// An application-specific accuracy of values `4..=7`, no maximum provided.
pub type ApplicationNoMaximumValue =
    ApplicationValue<APPLICATION_NO_MAXIMUM_FIRST, APPLICATION_NO_MAXIMUM_LAST>;
/// An application-specific accuracy of values `10..=15`, maximum provided.
pub type ApplicationWithMaximumValue =
    ApplicationValue<APPLICATION_WITH_MAXIMUM_FIRST, ACCURACY_MAX>;

/// An accuracy value of the index inaccuracy structure (5.3.2.4, table 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Accuracy {
    /// `0`: accurate.
    Accurate,
    /// `1`: unspecified.
    Unspecified,
    /// `2`: heuristic.
    Heuristic,
    /// `3`: reserved, no maximum provided.
    ReservedNoMaximum,
    /// `4` to `7`: application-specific, no maximum provided.
    ApplicationNoMaximum(ApplicationNoMaximumValue),
    /// `8`: maximum inaccuracy specified.
    MaximumSpecified,
    /// `9`: reserved, maximum inaccuracy provided.
    ReservedWithMaximum,
    /// `10` to `15`: application-specific, maximum inaccuracy provided.
    ApplicationWithMaximum(ApplicationWithMaximumValue),
}

impl Accuracy {
    /// The accuracy a four-bit value names; the value is masked to four bits.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value & ACCURACY_MAX {
            ACCURATE => Self::Accurate,
            UNSPECIFIED => Self::Unspecified,
            HEURISTIC => Self::Heuristic,
            RESERVED_NO_MAXIMUM => Self::ReservedNoMaximum,
            v @ APPLICATION_NO_MAXIMUM_FIRST..=APPLICATION_NO_MAXIMUM_LAST => {
                Self::ApplicationNoMaximum(ApplicationValue(v))
            }
            MAXIMUM_SPECIFIED => Self::MaximumSpecified,
            RESERVED_WITH_MAXIMUM => Self::ReservedWithMaximum,
            v => Self::ApplicationWithMaximum(ApplicationValue(v)),
        }
    }

    /// The four-bit wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::Accurate => ACCURATE,
            Self::Unspecified => UNSPECIFIED,
            Self::Heuristic => HEURISTIC,
            Self::ReservedNoMaximum => RESERVED_NO_MAXIMUM,
            Self::MaximumSpecified => MAXIMUM_SPECIFIED,
            Self::ReservedWithMaximum => RESERVED_WITH_MAXIMUM,
            Self::ApplicationNoMaximum(v) => v.get(),
            Self::ApplicationWithMaximum(v) => v.get(),
        }
    }

    /// Whether a maximum inaccuracy field follows this value.
    #[must_use]
    pub const fn provides_maximum(self) -> bool {
        self.value() >= MAXIMUM_PROVIDED_FROM
    }

    /// The table 7 label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Accurate => "accurate",
            Self::Unspecified => "unspecified",
            Self::Heuristic => "heuristic",
            Self::ReservedNoMaximum | Self::ReservedWithMaximum => "reserved",
            Self::ApplicationNoMaximum(_) | Self::ApplicationWithMaximum(_) => {
                "application-specific"
            }
            Self::MaximumSpecified => "maximum inaccuracy specified",
        }
    }
}

broadcast_core::impl_spec_display!(Accuracy, ApplicationNoMaximum, ApplicationWithMaximum);

/// The index inaccuracy structure (5.3.2.4): how closely an index's sample
/// number and time match the event's real occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IndexInaccuracy {
    sample_accuracy: Accuracy,
    time_accuracy: Accuracy,
    max_sample_inaccuracy: Option<u32>,
    max_timing_inaccuracy: Option<u32>,
}

impl IndexInaccuracy {
    /// Build one; a maximum is written only when its accuracy value provides
    /// one, and `max_sample_inaccuracy` must fit 24 bits.
    #[must_use]
    pub const fn new(
        sample_accuracy: Accuracy,
        time_accuracy: Accuracy,
        max_sample_inaccuracy: Option<u32>,
        max_timing_inaccuracy: Option<u32>,
    ) -> Self {
        Self {
            sample_accuracy,
            time_accuracy,
            max_sample_inaccuracy,
            max_timing_inaccuracy,
        }
    }

    /// `sample_accuracy`.
    #[must_use]
    pub const fn sample_accuracy(&self) -> Accuracy {
        self.sample_accuracy
    }

    /// `time_accuracy`.
    #[must_use]
    pub const fn time_accuracy(&self) -> Accuracy {
        self.time_accuracy
    }

    /// `max_sample_inaccuracy`, present when `sample_accuracy` provides it.
    #[must_use]
    pub const fn max_sample_inaccuracy(&self) -> Option<u32> {
        self.max_sample_inaccuracy
    }

    /// `max_timing_inaccuracy`, present when `time_accuracy` provides it.
    #[must_use]
    pub const fn max_timing_inaccuracy(&self) -> Option<u32> {
        self.max_timing_inaccuracy
    }

    fn len(&self) -> usize {
        U8_LEN
            + if self.sample_accuracy.provides_maximum() {
                U24_LEN
            } else {
                0
            }
            + if self.time_accuracy.provides_maximum() {
                U32_LEN
            } else {
                0
            }
    }

    fn write(&self, buf: &mut [u8], cursor: &mut usize) -> Result<()> {
        let what = "IndexInaccuracy";
        put(
            buf,
            cursor,
            &[(self.sample_accuracy.value() << ACCURACY_BITS) | self.time_accuracy.value()],
        );
        if self.sample_accuracy.provides_maximum() {
            let value = self
                .max_sample_inaccuracy
                .ok_or(Error::InvalidInput(what))?;
            if value > MAX_SAMPLE_INACCURACY_MAX {
                return Err(Error::InvalidInput(
                    "max_sample_inaccuracy wider than 24 bits",
                ));
            }
            put(buf, cursor, &value.to_be_bytes()[U8_LEN..]);
        }
        if self.time_accuracy.provides_maximum() {
            let value = self
                .max_timing_inaccuracy
                .ok_or(Error::InvalidInput(what))?;
            put(buf, cursor, &value.to_be_bytes());
        }
        Ok(())
    }
}

impl<'a> ParsePrefix<'a> for IndexInaccuracy {
    type Error = Error;

    /// Parse the structure from the front of `bytes`, returning it and the
    /// bytes it used.
    fn parse_prefix(bytes: &'a [u8]) -> Result<(Self, usize)> {
        let what = "IndexInaccuracy";
        let first = *bytes.first().ok_or(Error::InvalidInput(what))?;
        let sample_accuracy = Accuracy::from_value(first >> ACCURACY_BITS);
        let time_accuracy = Accuracy::from_value(first);
        let mut cursor = U8_LEN;
        let max_sample_inaccuracy = if sample_accuracy.provides_maximum() {
            let value = Reader::at(bytes, cursor).u24(what)?;
            cursor += U24_LEN;
            Some(value)
        } else {
            None
        };
        let max_timing_inaccuracy = if time_accuracy.provides_maximum() {
            let value = Reader::at(bytes, cursor).u32(what)?;
            cursor += U32_LEN;
            Some(value)
        } else {
            None
        };
        Ok((
            Self {
                sample_accuracy,
                time_accuracy,
                max_sample_inaccuracy,
                max_timing_inaccuracy,
            },
            cursor,
        ))
    }
}

/// The `static_index_info` of an index characteristics structure (5.3.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum StaticIndexInfo {
    /// The index inaccuracy structure the clause specifies, and the bytes a
    /// later release may append after it (to be ignored, carried as read).
    Inaccuracy {
        /// The inaccuracy.
        inaccuracy: IndexInaccuracy,
        /// Bytes past the structure.
        extension: Vec<u8>,
    },
    /// Static information that does not hold a complete index inaccuracy
    /// structure (an empty field or a proprietary index type's own data).
    Other(Vec<u8>),
}

impl StaticIndexInfo {
    /// Which form the static information takes.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Inaccuracy { .. } => "IndexInaccuracy",
            Self::Other(_) => "other",
        }
    }

    fn parse(bytes: &[u8]) -> Self {
        match IndexInaccuracy::parse_prefix(bytes) {
            Ok((inaccuracy, used)) => Self::Inaccuracy {
                inaccuracy,
                extension: bytes[used..].to_vec(),
            },
            Err(_) => Self::Other(bytes.to_vec()),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Inaccuracy {
                inaccuracy,
                extension,
            } => inaccuracy.len() + extension.len(),
            Self::Other(bytes) => bytes.len(),
        }
    }

    fn write(&self, buf: &mut [u8], cursor: &mut usize) -> Result<()> {
        match self {
            Self::Inaccuracy {
                inaccuracy,
                extension,
            } => {
                inaccuracy.write(buf, cursor)?;
                put(buf, cursor, extension);
            }
            Self::Other(bytes) => put(buf, cursor, bytes),
        }
        Ok(())
    }
}

broadcast_core::impl_spec_display!(StaticIndexInfo);

// ---------------------------------------------------------------------------
// Index characteristics — 5.3.2.3
// ---------------------------------------------------------------------------

/// The index characteristics structure (5.3.2.3): one index type, its
/// instance information and the static information valid for all its
/// indexes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IndexCharacteristics {
    index_type: [u8; BOX_TYPE_SIZE],
    uuid: Option<[u8; UUID_LEN]>,
    instance_info: u32,
    reserved: u8,
    any_instance_info: bool,
    version: u8,
    event_payload_length: u16,
    static_index_info: StaticIndexInfo,
}

impl IndexCharacteristics {
    /// Build one for `index_type`; a `uuid` index type is qualified by
    /// [`IndexCharacteristics::with_uuid`].
    #[must_use]
    pub fn new(
        index_type: [u8; BOX_TYPE_SIZE],
        instance_info: u32,
        event_payload_length: u16,
        static_index_info: StaticIndexInfo,
    ) -> Self {
        Self {
            index_type,
            uuid: None,
            instance_info,
            reserved: 0,
            any_instance_info: false,
            version: 0,
            event_payload_length,
            static_index_info,
        }
    }

    /// Qualify a `uuid` index type.
    #[must_use]
    pub fn with_uuid(mut self, uuid: [u8; UUID_LEN]) -> Self {
        self.uuid = Some(uuid);
        self
    }

    /// Set `any_instance_info_flag`.
    #[must_use]
    pub fn with_any_instance_info(mut self, any: bool) -> Self {
        self.any_instance_info = any;
        self
    }

    /// `index_type`.
    #[must_use]
    pub const fn index_type(&self) -> [u8; BOX_TYPE_SIZE] {
        self.index_type
    }

    /// The UUID qualifying a `uuid` index type.
    #[must_use]
    pub const fn uuid(&self) -> Option<[u8; UUID_LEN]> {
        self.uuid
    }

    /// `instance_info`.
    #[must_use]
    pub const fn instance_info(&self) -> u32 {
        self.instance_info
    }

    /// The 7 reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `any_instance_info_flag`.
    #[must_use]
    pub const fn any_instance_info(&self) -> bool {
        self.any_instance_info
    }

    /// `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// `event_payload_length`; `0xFFFF` marks a varying length.
    #[must_use]
    pub const fn event_payload_length(&self) -> u16 {
        self.event_payload_length
    }

    /// `static_index_info`.
    #[must_use]
    pub const fn static_index_info(&self) -> &StaticIndexInfo {
        &self.static_index_info
    }

    fn len(&self) -> usize {
        U32_LEN
            + self.uuid.map_or(0, |_| UUID_LEN)
            + U32_LEN
            + U8_LEN
            + U8_LEN
            + U16_LEN
            + U8_LEN
            + self.static_index_info.len()
    }

    fn parse_prefix(bytes: &[u8]) -> Result<(Self, usize)> {
        let what = "IndexCharacteristics";
        let mut r = Reader::at(bytes, 0usize);
        let mut index_type = [0u8; BOX_TYPE_SIZE];
        index_type.copy_from_slice(r.bytes(BOX_TYPE_SIZE, what)?);
        let uuid = if index_type == UUID_INDEX_TYPE {
            let mut uuid = [0u8; UUID_LEN];
            uuid.copy_from_slice(r.bytes(UUID_LEN, what)?);
            Some(uuid)
        } else {
            None
        };
        let instance_info = r.u32(what)?;
        let flags = r.bytes(U8_LEN, what)?;
        let mut reader = BitReader::new(flags);
        let reserved = u8::try_from(
            reader
                .read_bits(CHARACTERISTICS_RESERVED_BITS, "reserved")
                .map_err(bit_error(what))?,
        )
        .map_err(|_| Error::InvalidInput(what))?;
        let any_instance_info = reader
            .read_bool("any_instance_info")
            .map_err(bit_error(what))?;
        let version = r.u8(what)?;
        let event_payload_length = r.u16(what)?;
        let static_length = usize::from(r.u8(what)?);
        let static_index_info = StaticIndexInfo::parse(r.bytes(static_length, what)?);
        Ok((
            Self {
                index_type,
                uuid,
                instance_info,
                reserved,
                any_instance_info,
                version,
                event_payload_length,
                static_index_info,
            },
            r.position(),
        ))
    }

    fn write(&self, buf: &mut [u8], cursor: &mut usize) -> Result<()> {
        let what = "IndexCharacteristics";
        if (self.index_type == UUID_INDEX_TYPE) != self.uuid.is_some() {
            return Err(Error::InvalidInput("a uuid index type carries its UUID"));
        }
        put(buf, cursor, &self.index_type);
        if let Some(uuid) = &self.uuid {
            put(buf, cursor, uuid);
        }
        put(buf, cursor, &self.instance_info.to_be_bytes());
        let mut flags = [0u8; U8_LEN];
        let mut writer = BitWriter::new(&mut flags);
        writer
            .write_bits(
                u64::from(self.reserved),
                CHARACTERISTICS_RESERVED_BITS,
                "reserved",
            )
            .map_err(bit_error(what))?;
        writer
            .write_bool(self.any_instance_info, "any_instance_info")
            .map_err(bit_error(what))?;
        put(buf, cursor, &flags);
        put(buf, cursor, &[self.version]);
        put(buf, cursor, &self.event_payload_length.to_be_bytes());
        put(
            buf,
            cursor,
            &[fit_u8(self.static_index_info.len(), "static_length")?],
        );
        self.static_index_info.write(buf, cursor)
    }
}

// ---------------------------------------------------------------------------
// Index configuration — 5.3.2.2
// ---------------------------------------------------------------------------

/// The index configuration structure (5.3.2.2) a `dsgd` box or an index
/// sample entry carries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IndexConfiguration {
    index_characteristics: IndexCharacteristics,
    reserved: u16,
    instance_info_in_event: bool,
    grouping_index_in_event: bool,
    multi_element_event: bool,
    index_element_length: u16,
    more_index_characteristics: Vec<IndexCharacteristics>,
    additional_boxes: Vec<OpaqueBox>,
    trailing: Vec<u8>,
}

impl IndexConfiguration {
    /// Build one from its first index characteristics structure and
    /// `ic_index_element_length`.
    #[must_use]
    pub fn new(index_characteristics: IndexCharacteristics, index_element_length: u16) -> Self {
        Self {
            index_characteristics,
            reserved: 0,
            instance_info_in_event: false,
            grouping_index_in_event: false,
            multi_element_event: false,
            index_element_length,
            more_index_characteristics: Vec::new(),
            additional_boxes: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// Set the three `ic_*_flag` fields.
    #[must_use]
    pub fn with_flags(
        mut self,
        instance_info_in_event: bool,
        grouping_index_in_event: bool,
        multi_element_event: bool,
    ) -> Self {
        self.instance_info_in_event = instance_info_in_event;
        self.grouping_index_in_event = grouping_index_in_event;
        self.multi_element_event = multi_element_event;
        self
    }

    /// Append a `more_index_characteristics` entry.
    #[must_use]
    pub fn with_more(mut self, characteristics: IndexCharacteristics) -> Self {
        self.more_index_characteristics.push(characteristics);
        self
    }

    /// `index_characteristics`.
    #[must_use]
    pub const fn index_characteristics(&self) -> &IndexCharacteristics {
        &self.index_characteristics
    }

    /// The 13 reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u16 {
        self.reserved
    }

    /// `ic_instance_info_in_event_flag`.
    #[must_use]
    pub const fn instance_info_in_event(&self) -> bool {
        self.instance_info_in_event
    }

    /// `ic_grouping_index_in_event_flag`.
    #[must_use]
    pub const fn grouping_index_in_event(&self) -> bool {
        self.grouping_index_in_event
    }

    /// `ic_multi_element_event_flag`.
    #[must_use]
    pub const fn multi_element_event(&self) -> bool {
        self.multi_element_event
    }

    /// `ic_index_element_length`.
    #[must_use]
    pub const fn index_element_length(&self) -> u16 {
        self.index_element_length
    }

    /// `more_index_characteristics`, in wire order.
    #[must_use]
    pub fn more_index_characteristics(&self) -> &[IndexCharacteristics] {
        &self.more_index_characteristics
    }

    /// `additional_box[]` (unspecified, carried as read), in wire order.
    #[must_use]
    pub fn additional_boxes(&self) -> &[OpaqueBox] {
        &self.additional_boxes
    }

    /// Bytes after the additional boxes that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn fields_len(&self) -> usize {
        self.index_characteristics.len()
            + U16_LEN
            + U16_LEN
            + U16_LEN
            + self
                .more_index_characteristics
                .iter()
                .map(IndexCharacteristics::len)
                .sum::<usize>()
    }

    fn len(&self) -> usize {
        self.fields_len()
            + self
                .additional_boxes
                .iter()
                .map(Serialize::serialized_len)
                .sum::<usize>()
            + self.trailing.len()
    }

    /// Parse the declared fields from the front of `bytes`, without the
    /// additional boxes, returning the bytes used.
    fn parse_fields(bytes: &[u8]) -> Result<(Self, usize)> {
        let what = "IndexConfiguration";
        let (index_characteristics, used) = IndexCharacteristics::parse_prefix(bytes)?;
        let mut cursor = Reader::at(bytes, used);
        let word = cursor.bytes(U16_LEN, what)?;
        let mut reader = BitReader::new(word);
        let reserved = u16::try_from(
            reader
                .read_bits(CONFIG_RESERVED_BITS, "reserved")
                .map_err(bit_error(what))?,
        )
        .map_err(|_| Error::InvalidInput(what))?;
        let instance_info_in_event = reader
            .read_bool("instance_info_in_event")
            .map_err(bit_error(what))?;
        let grouping_index_in_event = reader
            .read_bool("grouping_index_in_event")
            .map_err(bit_error(what))?;
        let multi_element_event = reader
            .read_bool("multi_element_event")
            .map_err(bit_error(what))?;
        let index_element_length = cursor.u16(what)?;
        let count = usize::from(cursor.u16(what)?);
        let remaining = cursor.remaining();
        let mut more_index_characteristics =
            Vec::with_capacity(bounded_entry_count(remaining, U32_LEN, count));
        for _ in 0..count {
            let (entry, used) = IndexCharacteristics::parse_prefix(cursor.clone().rest())?;
            cursor.skip(used, what)?;
            more_index_characteristics.push(entry);
        }
        Ok((
            Self {
                index_characteristics,
                reserved,
                instance_info_in_event,
                grouping_index_in_event,
                multi_element_event,
                index_element_length,
                more_index_characteristics,
                additional_boxes: Vec::new(),
                trailing: Vec::new(),
            },
            cursor.position(),
        ))
    }

    /// Parse a whole structure that ends with its additional boxes, as the
    /// index sample entries carry it.
    pub fn parse_with_boxes(bytes: &[u8]) -> Result<Self> {
        let (mut config, used) = Self::parse_fields(bytes)?;
        let (boxes, trailing) = capture_children(&bytes[used..]).into_parts();
        config.additional_boxes = boxes;
        config.trailing = trailing;
        Ok(config)
    }

    fn write(&self, buf: &mut [u8], cursor: &mut usize) -> Result<()> {
        let what = "IndexConfiguration";
        self.index_characteristics.write(buf, cursor)?;
        let mut word = [0u8; U16_LEN];
        let mut writer = BitWriter::new(&mut word);
        writer
            .write_bits(u64::from(self.reserved), CONFIG_RESERVED_BITS, "reserved")
            .map_err(bit_error(what))?;
        for flag in [
            self.instance_info_in_event,
            self.grouping_index_in_event,
            self.multi_element_event,
        ] {
            writer
                .write_bits(u64::from(flag), FLAG_BITS, what)
                .map_err(bit_error(what))?;
        }
        put(buf, cursor, &word);
        put(buf, cursor, &self.index_element_length.to_be_bytes());
        put(
            buf,
            cursor,
            &fit_u16(self.more_index_characteristics.len(), "entry_count")?.to_be_bytes(),
        );
        for entry in &self.more_index_characteristics {
            entry.write(buf, cursor)?;
        }
        for child in &self.additional_boxes {
            *cursor += child.serialize_into(&mut buf[*cursor..])?;
        }
        put(buf, cursor, &self.trailing);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// dstg — 5.3.4.2
// ---------------------------------------------------------------------------

/// One loop entry of a `dstg` box: an index element applying to
/// `sample_count` samples from `sample_number`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DvbIndexRecord {
    sample_number: u32,
    sample_count: u32,
    element_payload: Vec<u8>,
}

impl DvbIndexRecord {
    /// Build one; every element of a box has the same payload length.
    #[must_use]
    pub fn new(sample_number: u32, sample_count: u32, element_payload: Vec<u8>) -> Self {
        Self {
            sample_number,
            sample_count,
            element_payload,
        }
    }

    /// `sample_number`, counted from 1 in the containing track or fragment.
    #[must_use]
    pub const fn sample_number(&self) -> u32 {
        self.sample_number
    }

    /// `sample_count`; 0 leaves the persistence to the index type.
    #[must_use]
    pub const fn sample_count(&self) -> u32 {
        self.sample_count
    }

    /// The `IndexElementPayload` (5.3.2.6), whose layout the matching `dsgd`
    /// box's index configuration and the index type define.
    #[must_use]
    pub fn element_payload(&self) -> &[u8] {
        &self.element_payload
    }

    /// The payload split as 5.3.2.6 lays it out, given the matching
    /// configuration's `ic_multi_element_event_flag`.
    #[must_use]
    pub fn payload(&self, multi_element_event: bool) -> Option<IndexRecordPayload<'_>> {
        IndexRecordPayload::split(&self.element_payload, multi_element_event)
    }
}

/// An index element payload (5.3.2.6) read through its configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct IndexRecordPayload<'a> {
    /// `cont_number` and `last_cont_number`, when the configuration sets
    /// `ic_multi_element_event_flag`.
    pub continuation: Option<(u8, u8)>,
    /// `index_event_data`.
    pub index_event_data: &'a [u8],
}

impl<'a> IndexRecordPayload<'a> {
    /// Split an element payload; `None` when a multi-element payload is too
    /// short for its two continuation bytes.
    #[must_use]
    pub fn split(bytes: &'a [u8], multi_element_event: bool) -> Option<Self> {
        if multi_element_event {
            let (head, index_event_data) = bytes.split_at_checked(U16_LEN)?;
            Some(Self {
                continuation: Some((head[0], head[1])),
                index_event_data,
            })
        } else {
            Some(Self {
                continuation: None,
                index_event_data: bytes,
            })
        }
    }
}

/// `dstg`, the DVB sample to group box (5.3.4.2).
///
/// Every index element of the box has the same length
/// (`ic_index_element_length` of the matching `dsgd`, 5.3.2.1.2), so the
/// element stride is the loop's bytes divided by `entry_count`; a loop that
/// does not divide evenly is not this box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DvbSampleToGroupBox {
    version: u8,
    flags: u32,
    index_type: [u8; BOX_TYPE_SIZE],
    instance_info: u32,
    entries: Vec<DvbIndexRecord>,
    trailing: Vec<u8>,
}

impl DvbSampleToGroupBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(
        index_type: [u8; BOX_TYPE_SIZE],
        instance_info: u32,
        entries: Vec<DvbIndexRecord>,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            index_type,
            instance_info,
            entries,
            trailing: Vec::new(),
        }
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

    /// `index_type`.
    #[must_use]
    pub const fn index_type(&self) -> [u8; BOX_TYPE_SIZE] {
        self.index_type
    }

    /// `instance_info`.
    #[must_use]
    pub const fn instance_info(&self) -> u32 {
        self.instance_info
    }

    /// The index elements, in wire order.
    #[must_use]
    pub fn entries(&self) -> &[DvbIndexRecord] {
        &self.entries
    }

    /// Bytes after an empty loop, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn body_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE
            + DSTG_FIXED_LEN
            + self
                .entries
                .iter()
                .map(|e| ELEMENT_HEADER_LEN + e.element_payload.len())
                .sum::<usize>()
            + self.trailing.len()
    }
}

impl<'a> Parse<'a> for DvbSampleToGroupBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "dstg";
        let (version, flags, body) = full_box_body(bytes, &DSTG, what)?;
        let mut r = Reader::at(body, 0usize);
        let mut index_type = [0u8; BOX_TYPE_SIZE];
        index_type.copy_from_slice(r.bytes(BOX_TYPE_SIZE, what)?);
        let instance_info = r.u32(what)?;
        let count = r.u32(what)? as usize;
        let rest = &body[r.position()..];
        if count == 0 {
            return Ok(Self {
                version,
                flags,
                index_type,
                instance_info,
                entries: Vec::new(),
                trailing: rest.to_vec(),
            });
        }
        check_entry_count(rest.len(), ELEMENT_HEADER_LEN, count, "dstg entry_count")?;
        if !rest.len().is_multiple_of(count) {
            return Err(Error::InvalidInput(
                "dstg index elements are not of one length",
            ));
        }
        let stride = rest.len() / count;
        let entries = rest
            .chunks_exact(stride)
            .map(|chunk| {
                let mut head = Reader::new(chunk);
                Ok(DvbIndexRecord {
                    sample_number: head.u32("dstg sample_number")?,
                    sample_count: head.u32("dstg sample_count")?,
                    element_payload: chunk[ELEMENT_HEADER_LEN..].to_vec(),
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            version,
            flags,
            index_type,
            instance_info,
            entries,
            trailing: Vec::new(),
        })
    }
}

impl Serialize for DvbSampleToGroupBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DvbSampleToGroupBox")?;
        if let Some(first) = self.entries.first()
            && self
                .entries
                .iter()
                .any(|e| e.element_payload.len() != first.element_payload.len())
        {
            return Err(Error::InvalidInput(
                "dstg index elements are not of one length",
            ));
        }
        if !self.entries.is_empty() && !self.trailing.is_empty() {
            return Err(Error::InvalidInput("dstg trailing bytes after its loop"));
        }
        let mut cursor = write_full_box_header(buf, &DSTG, need, self.version, self.flags, false)?;
        put(buf, &mut cursor, &self.index_type);
        put(buf, &mut cursor, &self.instance_info.to_be_bytes());
        put(
            buf,
            &mut cursor,
            &fit_u32(self.entries.len(), "dstg entry_count")?.to_be_bytes(),
        );
        for entry in &self.entries {
            put(buf, &mut cursor, &entry.sample_number.to_be_bytes());
            put(buf, &mut cursor, &entry.sample_count.to_be_bytes());
            put(buf, &mut cursor, &entry.element_payload);
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// dsgd — 5.3.4.3
// ---------------------------------------------------------------------------

/// `dsgd`, the DVB sample group description box (5.3.4.3).
///
/// The configuration's unspecified `additional_box[]` has no delimiter inside
/// this box, so the configuration is read as its declared fields and the
/// group entries follow it. Each group entry's syntax depends on the index
/// type and the track's handler, so the entries are carried as their bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DvbSampleGroupDescriptionBox {
    version: u8,
    flags: u32,
    index_configuration: IndexConfiguration,
    default_length: u32,
    entries: Vec<Vec<u8>>,
    trailing: Vec<u8>,
}

impl DvbSampleGroupDescriptionBox {
    /// Build a version-0 box; a non-zero `default_length` requires every
    /// entry to be that long.
    #[must_use]
    pub fn new(
        index_configuration: IndexConfiguration,
        default_length: u32,
        entries: Vec<Vec<u8>>,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            index_configuration,
            default_length,
            entries,
            trailing: Vec::new(),
        }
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

    /// `index_configuration`.
    #[must_use]
    pub const fn index_configuration(&self) -> &IndexConfiguration {
        &self.index_configuration
    }

    /// `default_length`; 0 means every entry states its own length.
    #[must_use]
    pub const fn default_length(&self) -> u32 {
        self.default_length
    }

    /// The group description entries, in wire order.
    #[must_use]
    pub fn entries(&self) -> &[Vec<u8>] {
        &self.entries
    }

    /// Bytes after the entry loop, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn body_len(&self) -> usize {
        let per_entry = if self.default_length == 0 { U32_LEN } else { 0 };
        FULLBOX_EXTRA_SIZE
            + self.index_configuration.fields_len()
            + DSGD_COUNTS_LEN
            + self
                .entries
                .iter()
                .map(|e| per_entry + e.len())
                .sum::<usize>()
            + self.trailing.len()
    }
}

impl<'a> Parse<'a> for DvbSampleGroupDescriptionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "dsgd";
        let (version, flags, body) = full_box_body(bytes, &DSGD, what)?;
        let (index_configuration, used) = IndexConfiguration::parse_fields(body)?;
        let mut cursor = Reader::at(body, used);
        let default_length = cursor.u32(what)?;
        let count = cursor.u32(what)? as usize;
        let fixed = usize::try_from(default_length).map_err(|_| Error::InvalidInput(what))?;
        let stride = if fixed == 0 { U32_LEN } else { fixed };
        let remaining = cursor.remaining();
        check_entry_count(remaining, stride, count, "dsgd entry_count")?;
        let mut entries = Vec::with_capacity(bounded_entry_count(remaining, stride, count));
        for _ in 0..count {
            let len = if fixed == 0 {
                cursor.u32(what)? as usize
            } else {
                fixed
            };
            entries.push(cursor.bytes(len, what)?.to_vec());
        }
        Ok(Self {
            version,
            flags,
            index_configuration,
            default_length,
            entries,
            trailing: cursor.rest().to_vec(),
        })
    }
}

impl Serialize for DvbSampleGroupDescriptionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DvbSampleGroupDescriptionBox")?;
        if !self.index_configuration.additional_boxes.is_empty()
            || !self.index_configuration.trailing.is_empty()
        {
            return Err(Error::InvalidInput(
                "dsgd configuration carries no additional boxes",
            ));
        }
        if self.default_length != 0
            && self
                .entries
                .iter()
                .any(|e| e.len() as u64 != u64::from(self.default_length))
        {
            return Err(Error::InvalidInput(
                "dsgd entry differs from default_length",
            ));
        }
        let mut cursor = write_full_box_header(buf, &DSGD, need, self.version, self.flags, false)?;
        self.index_configuration.write(buf, &mut cursor)?;
        put(buf, &mut cursor, &self.default_length.to_be_bytes());
        put(
            buf,
            &mut cursor,
            &fit_u32(self.entries.len(), "dsgd entry_count")?.to_be_bytes(),
        );
        for entry in &self.entries {
            if self.default_length == 0 {
                put(
                    buf,
                    &mut cursor,
                    &fit_u32(entry.len(), "description_length")?.to_be_bytes(),
                );
            }
            put(buf, &mut cursor, entry);
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// srmb / srmc — 5.4.6
// ---------------------------------------------------------------------------

/// `srmb`, one System Renewability Message (5.4.6.3). The message's format is
/// defined by the copy protection system `CP_system_id` names, so it is
/// carried as its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SrmBox {
    version: u8,
    flags: u32,
    cp_system_id: u16,
    message: Vec<u8>,
}

impl SrmBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(cp_system_id: u16, message: Vec<u8>) -> Self {
        Self {
            version: 0,
            flags: 0,
            cp_system_id,
            message,
        }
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

    /// `CP_system_id` (ETSI TS 101 162).
    #[must_use]
    pub const fn cp_system_id(&self) -> u16 {
        self.cp_system_id
    }

    /// `SystemRenewabilityMessage`.
    #[must_use]
    pub fn message(&self) -> &[u8] {
        &self.message
    }
}

impl<'a> Parse<'a> for SrmBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "srmb";
        let (version, flags, body) = full_box_body(bytes, &SRMB, what)?;
        let cp_system_id = Reader::at(body, 0).u16(what)?;
        Ok(Self {
            version,
            flags,
            cp_system_id,
            message: body[CP_SYSTEM_ID_LEN..].to_vec(),
        })
    }
}

impl Serialize for SrmBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + CP_SYSTEM_ID_LEN + self.message.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SrmBox")?;
        let mut cursor = write_full_box_header(buf, &SRMB, need, self.version, self.flags, false)?;
        put(buf, &mut cursor, &self.cp_system_id.to_be_bytes());
        put(buf, &mut cursor, &self.message);
        Ok(cursor)
    }
}

/// `srmc`, the System Renewability Message container (5.4.6.2), a top-level
/// box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SrmContainerBox {
    version: u8,
    flags: u32,
    messages: Vec<SrmBox>,
    trailing: Vec<u8>,
}

impl SrmContainerBox {
    /// Build a version-0 container.
    #[must_use]
    pub fn new(messages: Vec<SrmBox>) -> Self {
        Self {
            version: 0,
            flags: 0,
            messages,
            trailing: Vec::new(),
        }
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

    /// The messages, in wire order.
    #[must_use]
    pub fn messages(&self) -> &[SrmBox] {
        &self.messages
    }

    /// Bytes after the declared messages, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for SrmContainerBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "srmc";
        let (version, flags, body) = full_box_body(bytes, &SRMC, what)?;
        let mut cursor = Reader::new(body);
        let count = cursor.u32(what)? as usize;
        let minimum = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + CP_SYSTEM_ID_LEN;
        let remaining = cursor.remaining();
        check_entry_count(remaining, minimum, count, "srmc entry_count")?;
        let mut messages = Vec::with_capacity(bounded_entry_count(remaining, minimum, count));
        for _ in 0..count {
            let (item, used) = parse_box(cursor.clone().rest())?;
            let message = SrmBox::parse(item.bytes)?;
            if !same_bytes(&message, item.bytes) {
                return Err(Error::InvalidInput("srmb does not write back to its bytes"));
            }
            messages.push(message);
            cursor.skip(used, what)?;
        }
        Ok(Self {
            version,
            flags,
            messages,
            trailing: cursor.rest().to_vec(),
        })
    }
}

impl Serialize for SrmContainerBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + U32_LEN
                + self
                    .messages
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SrmContainerBox")?;
        let mut cursor = write_full_box_header(buf, &SRMC, need, self.version, self.flags, false)?;
        put(
            buf,
            &mut cursor,
            &fit_u32(self.messages.len(), "srmc entry_count")?.to_be_bytes(),
        );
        for message in &self.messages {
            cursor += message.serialize_into(&mut buf[cursor..])?;
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// ixse / mlix — 5.3.3.2
// ---------------------------------------------------------------------------

/// Which index sample entry a [`DvbIndexSampleEntry`] is (5.3.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum DvbIndexLevel {
    /// `ixse`: a track-level index track.
    Track,
    /// `mlix`: the movie-level index track.
    Movie,
}

impl DvbIndexLevel {
    /// The sample entry four-CC.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Track => IXSE,
            Self::Movie => MLIX,
        }
    }

    /// The level a sample entry four-CC names.
    #[must_use]
    pub fn from_fourcc(fourcc: &[u8; BOX_TYPE_SIZE]) -> Option<Self> {
        match fourcc {
            b"ixse" => Some(Self::Track),
            b"mlix" => Some(Self::Movie),
            _ => None,
        }
    }

    /// The sample entry four-CC as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Track => "ixse",
            Self::Movie => "mlix",
        }
    }
}

broadcast_core::impl_spec_display!(DvbIndexLevel);

/// `DVBTrackLevelIndexSampleEntry` (`ixse`) or
/// `DVBMovieLevelIndexSampleEntry` (`mlix`), both extending
/// `MetadataSampleEntry` (5.3.3.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DvbIndexSampleEntry {
    level: DvbIndexLevel,
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    sample_number_offset: i32,
    index_configuration: IndexConfiguration,
}

impl DvbIndexSampleEntry {
    /// Bytes of the fixed part before the index configuration's additional
    /// boxes.
    pub(crate) fn fixed_len(&self) -> usize {
        SAMPLE_ENTRY_FIXED_LEN + U32_LEN + self.index_configuration.fields_len()
    }

    /// Build one.
    #[must_use]
    pub fn new(
        level: DvbIndexLevel,
        sample_number_offset: i32,
        index_configuration: IndexConfiguration,
    ) -> Self {
        Self {
            level,
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            sample_number_offset,
            index_configuration,
        }
    }

    /// Track-level (`ixse`) or movie-level (`mlix`).
    #[must_use]
    pub const fn level(&self) -> DvbIndexLevel {
        self.level
    }

    /// The SampleEntry `reserved[6]`, as read.
    #[must_use]
    pub const fn reserved(&self) -> [u8; SAMPLE_ENTRY_RESERVED_LEN] {
        self.reserved
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// `sample_number_offset`.
    #[must_use]
    pub const fn sample_number_offset(&self) -> i32 {
        self.sample_number_offset
    }

    /// `index_configuration`, with the entry's further boxes as its
    /// `additional_box[]`.
    #[must_use]
    pub const fn index_configuration(&self) -> &IndexConfiguration {
        &self.index_configuration
    }

    /// Parse the complete box, header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let what = "DVB index sample entry";
        let item = parse_box(bytes)?.0;
        let level = DvbIndexLevel::from_fourcc(&item.four_cc()).ok_or(Error::InvalidInput(what))?;
        let body = item.body;
        let mut r = Reader::at(body, 0usize);
        let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
        reserved.copy_from_slice(r.bytes(SAMPLE_ENTRY_RESERVED_LEN, what)?);
        let data_reference_index = r.u16(what)?;
        let sample_number_offset = Reader::at(r.bytes(U32_LEN, what)?, 0).i32("i32 field")?;
        let index_configuration = IndexConfiguration::parse_with_boxes(&body[r.position()..])?;
        Ok(Self {
            level,
            reserved,
            data_reference_index,
            sample_number_offset,
            index_configuration,
        })
    }
}

impl<'a> Parse<'a> for DvbIndexSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for DvbIndexSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_FIXED_LEN + U32_LEN + self.index_configuration.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DvbIndexSampleEntry")?;
        let mut cursor = write_box_header(buf, &self.level.fourcc(), need)?;
        put(buf, &mut cursor, &self.reserved);
        put(buf, &mut cursor, &self.data_reference_index.to_be_bytes());
        put(buf, &mut cursor, &self.sample_number_offset.to_be_bytes());
        self.index_configuration.write(buf, &mut cursor)?;
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
        let mut out = alloc::vec![0u8; value.serialized_len()];
        let n = value.serialize_into(&mut out).unwrap();
        out.truncate(n);
        out
    }

    fn inaccuracy() -> StaticIndexInfo {
        StaticIndexInfo::Inaccuracy {
            inaccuracy: IndexInaccuracy::new(
                Accuracy::MaximumSpecified,
                Accuracy::from_value(12),
                Some(0x00AB_CDEF),
                Some(0x1234_5678),
            ),
            extension: alloc::vec![0xEE],
        }
    }

    fn config() -> IndexConfiguration {
        IndexConfiguration::new(
            IndexCharacteristics::new(*b"pcr ", 7, 0xFFFF, inaccuracy()),
            20,
        )
        .with_flags(true, false, true)
        .with_more(
            IndexCharacteristics::new(*b"uuid", 1, 4, StaticIndexInfo::Other(alloc::vec![]))
                .with_uuid([0x5A; 16])
                .with_any_instance_info(true),
        )
    }

    #[test]
    fn an_application_accuracy_holds_only_its_own_range() {
        for value in 0..=ACCURACY_MAX {
            assert_eq!(
                ApplicationNoMaximumValue::new(value).is_ok(),
                (APPLICATION_NO_MAXIMUM_FIRST..=APPLICATION_NO_MAXIMUM_LAST).contains(&value),
                "{value}"
            );
            assert_eq!(
                ApplicationWithMaximumValue::new(value).is_ok(),
                value >= APPLICATION_WITH_MAXIMUM_FIRST,
                "{value}"
            );
        }
        let wrong_class = ApplicationNoMaximumValue::new(12);
        assert!(matches!(wrong_class, Err(Error::InvalidValue(_))));
        let built = Accuracy::ApplicationNoMaximum(ApplicationNoMaximumValue::new(5).unwrap());
        assert_eq!(Accuracy::from_value(built.value()), built);
    }

    #[test]
    fn accuracy_values_round_trip_through_every_class() {
        for value in 0..=15u8 {
            let accuracy = Accuracy::from_value(value);
            assert_eq!(accuracy.value(), value);
            assert_eq!(accuracy.provides_maximum(), value >= 8);
        }
        assert_eq!(Accuracy::from_value(5).value(), 5);
        assert_eq!(Accuracy::from_value(3), Accuracy::ReservedNoMaximum);
        assert_eq!(
            Accuracy::from_value(11).to_string(),
            "application-specific(0x0B)"
        );
    }

    #[test]
    fn index_sample_entry_round_trips_and_keeps_additional_boxes() {
        let entry = DvbIndexSampleEntry::new(DvbIndexLevel::Movie, -3, config());
        let mut bytes = bytes_of(&entry);
        let extra = [0, 0, 0, 9, b'f', b'r', b'e', b'e', 0x42];
        bytes.extend_from_slice(&extra);
        let size = u32::try_from(bytes.len()).unwrap();
        bytes[..4].copy_from_slice(&size.to_be_bytes());
        let parsed = DvbIndexSampleEntry::parse(&bytes).unwrap();
        assert_eq!(parsed.level(), DvbIndexLevel::Movie);
        assert_eq!(parsed.sample_number_offset(), -3);
        let config = parsed.index_configuration();
        assert!(config.instance_info_in_event());
        assert!(!config.grouping_index_in_event());
        assert!(config.multi_element_event());
        assert_eq!(config.index_element_length(), 20);
        assert_eq!(config.additional_boxes().len(), 1);
        let more = &config.more_index_characteristics()[0];
        assert_eq!(more.uuid(), Some([0x5A; 16]));
        assert!(more.any_instance_info());
        match config.index_characteristics().static_index_info() {
            StaticIndexInfo::Inaccuracy {
                inaccuracy,
                extension,
            } => {
                assert_eq!(inaccuracy.max_sample_inaccuracy(), Some(0x00AB_CDEF));
                assert_eq!(inaccuracy.max_timing_inaccuracy(), Some(0x1234_5678));
                assert_eq!(extension, &[0xEE]);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(bytes_of(&parsed), bytes);
    }

    #[test]
    fn reserved_bits_survive_the_round_trip() {
        let entry = DvbIndexSampleEntry::new(DvbIndexLevel::Track, 0, config());
        let mut bytes = bytes_of(&entry);
        let flags_at = BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_FIXED_LEN + U32_LEN + 2 * U32_LEN;
        bytes[flags_at] |= 0xFE;
        let parsed = DvbIndexSampleEntry::parse(&bytes).unwrap();
        assert_eq!(
            parsed
                .index_configuration()
                .index_characteristics()
                .reserved(),
            0x7F
        );
        assert_eq!(bytes_of(&parsed), bytes);
    }

    #[test]
    fn dstg_splits_elements_by_stride_and_refuses_ragged_loops() {
        let value = DvbSampleToGroupBox::new(
            *b"pcr ",
            9,
            alloc::vec![
                DvbIndexRecord::new(1, 2, alloc::vec![0, 1, 0xAA, 0xBB]),
                DvbIndexRecord::new(5, 0, alloc::vec![1, 1, 0xCC, 0xDD]),
            ],
        );
        let bytes = bytes_of(&value);
        let parsed = DvbSampleToGroupBox::parse(&bytes).unwrap();
        assert_eq!(parsed, value);
        let payload = parsed.entries()[1].payload(true).unwrap();
        assert_eq!(payload.continuation, Some((1, 1)));
        assert_eq!(payload.index_event_data, &[0xCC, 0xDD]);
        let mut ragged = bytes.clone();
        ragged.push(0);
        let size = u32::try_from(ragged.len()).unwrap();
        ragged[..4].copy_from_slice(&size.to_be_bytes());
        assert!(DvbSampleToGroupBox::parse(&ragged).is_err());
    }

    #[test]
    fn dsgd_reads_variable_and_fixed_entries() {
        let config =
            IndexConfiguration::new(IndexCharacteristics::new(*b"bmrk", 0, 0, inaccuracy()), 12);
        for (default_length, entries) in [
            (0, alloc::vec![alloc::vec![1, 2, 3], alloc::vec![]]),
            (2, alloc::vec![alloc::vec![1, 2], alloc::vec![3, 4]]),
        ] {
            let value = DvbSampleGroupDescriptionBox::new(config.clone(), default_length, entries);
            let bytes = bytes_of(&value);
            assert_eq!(DvbSampleGroupDescriptionBox::parse(&bytes).unwrap(), value);
        }
    }

    #[test]
    fn srm_container_carries_each_message() {
        let value = SrmContainerBox::new(alloc::vec![
            SrmBox::new(0x0001, alloc::vec![1, 2, 3]),
            SrmBox::new(0x4000, alloc::vec![]),
        ]);
        let bytes = bytes_of(&value);
        let parsed = SrmContainerBox::parse(&bytes).unwrap();
        assert_eq!(parsed.messages()[0].cp_system_id(), 1);
        assert_eq!(parsed.messages()[0].message(), &[1, 2, 3]);
        assert_eq!(parsed, value);
    }
}
