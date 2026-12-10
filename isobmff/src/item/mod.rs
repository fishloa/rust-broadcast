//! Item boxes of a file-level `MetaBox` — ISO/IEC 14496-12:2026 §8.11.
//!
//! A still image file has no movie: its content is *items* listed by the
//! file-level `meta` box (§8.11.1). This module types the boxes that describe
//! them: [`ItemLocationBox`] (`iloc`, §8.11.3), [`ItemInfoBox`] (`iinf`,
//! §8.11.6), [`PrimaryItemBox`] (`pitm`, §8.11.4), [`ItemReferenceBox`]
//! (`iref`, §8.11.12), [`ItemPropertiesBox`] (`iprp`/`ipco`/`ipma`, §8.11.14),
//! [`ItemDataBox`] (`idat`, §8.11.11), [`ItemProtectionBox`] (`ipro`,
//! §8.11.5), [`GroupsListBox`] (`grpl`, §8.15.2) with its
//! [`EntityToGroupBox`] (§8.15.3), and the two properties §8.11 itself defines:
//! [`BrandProperty`] (`brnd`, §8.11.15) and [`HandlerProperty`] (`hdlp`,
//! §8.11.16).
//!
//! Image item properties and derived image item bodies are in
//! [`crate::image`]; the streaming reader and the writer are
//! [`crate::item_reader`] and [`crate::item_writer`].
//!
//! Sources: `private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md`
//! §8.11 and §8.15. Every type is private-field with a builder and accessors,
//! and a parse → serialize round trip is byte-identical.

use alloc::vec::Vec;

use broadcast_core::error::{BufferTooShort, InvalidValue};
use broadcast_core::len::{fit_mask, fit_u32, need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::OpaqueBox;
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_OFFSET, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, FULLBOX_FLAGS_MASK,
    box_len, write_box_header, write_full_box_header,
};
use crate::error::{Error, Result};
use crate::segments::FileTypeBox;

/// Four-CC of the Item Location Box (§8.11.3).
pub const ILOC: [u8; BOX_TYPE_SIZE] = *b"iloc";
/// Four-CC of the Item Information Box (§8.11.6).
pub const IINF: [u8; BOX_TYPE_SIZE] = *b"iinf";
/// Four-CC of an Item Information Entry (§8.11.6).
pub const INFE: [u8; BOX_TYPE_SIZE] = *b"infe";
/// Four-CC of the Primary Item Box (§8.11.4).
pub const PITM: [u8; BOX_TYPE_SIZE] = *b"pitm";
/// Four-CC of the Item Reference Box (§8.11.12).
pub const IREF: [u8; BOX_TYPE_SIZE] = *b"iref";
/// Four-CC of the Item Properties Box (§8.11.14).
pub const IPRP: [u8; BOX_TYPE_SIZE] = *b"iprp";
/// Four-CC of the Item Property Container Box (§8.11.14).
pub const IPCO: [u8; BOX_TYPE_SIZE] = *b"ipco";
/// Four-CC of the Item Property Association Box (§8.11.14).
pub const IPMA: [u8; BOX_TYPE_SIZE] = *b"ipma";
/// Four-CC of the Item Data Box (§8.11.11).
pub const IDAT: [u8; BOX_TYPE_SIZE] = *b"idat";
/// Four-CC of the Item Protection Box (§8.11.5).
pub const IPRO: [u8; BOX_TYPE_SIZE] = *b"ipro";
/// Four-CC of the Groups List Box (§8.15.2).
pub const GRPL: [u8; BOX_TYPE_SIZE] = *b"grpl";
/// Four-CC of the Brand Property (§8.11.15).
pub const BRND: [u8; BOX_TYPE_SIZE] = *b"brnd";
/// Four-CC of the Handler Property (§8.11.16).
pub const HDLP: [u8; BOX_TYPE_SIZE] = *b"hdlp";

/// Bits in a wire byte.
const BITS_PER_BYTE: u32 = 8;
/// Width of one 4-bit field-size nibble.
const NIBBLE_BITS: u32 = 4;
/// Mask of one 4-bit field-size nibble.
const NIBBLE_MASK: u8 = 0x0f;
/// Width of `construction_method` (§8.11.3.3).
const CONSTRUCTION_METHOD_BITS: u32 = 4;
/// The only field sizes §8.11.3.2.1 allows.
const FIELD_SIZES: [u8; 3] = [0, 4, 8];
/// Width of the `offset_size` byte pair.
const FIELD_SIZE_NIBBLES_LEN: usize = 2;
/// Width of a 16-bit `item_ID` / count.
const U16_LEN: usize = core::mem::size_of::<u16>();
/// Width of a 32-bit `item_ID` / count.
const U32_LEN: usize = core::mem::size_of::<u32>();
/// Width of a 64-bit field.
const U64_LEN: usize = core::mem::size_of::<u64>();
/// Value of `construction_method` naming an absolute file offset (§8.11.3.2.2).
const CONSTRUCTION_FILE: u8 = 0;
/// Value of `construction_method` naming an `idat` offset (§8.11.3.2.2).
const CONSTRUCTION_IDAT: u8 = 1;
/// Value of `construction_method` naming another item's data (§8.11.3.2.2).
const CONSTRUCTION_ITEM: u8 = 2;
/// The `(flags & 1)` bit that marks an item hidden (§8.11.6.1).
const ITEM_FLAG_HIDDEN: u32 = 1;
/// The `(flags & 1)` bit that widens an `ipma` property index to 15 bits.
const IPMA_WIDE_INDEX: u32 = 1;
/// Bits of the `ipma` `essential` flag.
const IPMA_ESSENTIAL_BITS: u32 = 1;
/// Bits of the narrow `ipma` `property_index`.
const IPMA_NARROW_INDEX_BITS: u32 = 7;
/// Bits of the wide `ipma` `property_index`.
const IPMA_WIDE_INDEX_BITS: u32 = 15;
/// The `iloc` version that may widen `item_ID` to 32 bits (§8.11.3.3).
pub const ILOC_VERSION_WIDE_ID: u8 = 2;
/// `iloc` versions 1 and 2 carry `construction_method` and `index_size`.
const ILOC_VERSION_CONSTRUCTION: u8 = 1;
/// `iinf`/`infe` version from which `item_ID` may be 32 bits (§8.11.6.2).
const INFE_VERSION_WIDE_ID: u8 = 3;
/// `iinf`/`infe` version from which `item_type` is present (§8.11.6.2).
const INFE_VERSION_TYPED: u8 = 2;
/// `iref` version carrying 32-bit item IDs (§8.11.12.2).
const IREF_VERSION_WIDE_ID: u8 = 1;
/// `ipma` version carrying 32-bit item IDs (§8.11.14.2).
const IPMA_VERSION_WIDE_ID: u8 = 1;
/// Bytes of an entity group's `group_id` and `num_entities_in_group`.
const ENTITY_GROUP_FIXED_LEN: usize = U32_LEN * 2;
/// Four-CC of the `mime` item type (§8.11.6.3).
pub const ITEM_TYPE_MIME: [u8; BOX_TYPE_SIZE] = *b"mime";
/// Four-CC of the `uri ` item type (§8.11.6.3).
pub const ITEM_TYPE_URI: [u8; BOX_TYPE_SIZE] = *b"uri ";

/// Parse a whole box's body after its header, borrowing nothing.
fn body_of<'a>(bytes: &'a [u8], min_body: usize, what: &'static str) -> Result<&'a [u8]> {
    crate::box_types::box_body(bytes, min_body, what)
}

/// Check that a whole box carries `fourcc` at `[4:8]`.
fn expect_type(bytes: &[u8], fourcc: &[u8; BOX_TYPE_SIZE], what: &'static str) -> Result<()> {
    need_in(bytes, BOX_HEADER_MIN_SIZE, what)?;
    if Reader::at(bytes, BOX_TYPE_OFFSET).u32("box_type")? != u32::from_be_bytes(*fourcc) {
        return Err(Error::InvalidInput(what));
    }
    Ok(())
}

/// Bytes a field of the declared `size` occupies, refusing anything but the
/// §8.11.3.2.1 set.
fn field_width(size: u8, what: &'static str) -> Result<usize> {
    if FIELD_SIZES.contains(&size) {
        Ok(usize::from(size))
    } else {
        Err(Error::InvalidValue(InvalidValue::new(
            what,
            u64::from(size),
            "field size shall be 0, 4 or 8",
        )))
    }
}

/// Read one `size`-byte big-endian field at `*cursor` (0 bytes reads 0).
fn read_sized(bytes: &[u8], cursor: &mut usize, size: usize, what: &'static str) -> Result<u64> {
    let width = checked_width(size, what)?;
    let value = match width {
        0 => 0,
        U32_LEN => u64::from(Reader::at(bytes, *cursor).u32(what)?),
        U64_LEN => Reader::at(bytes, *cursor).u64(what)?,
        _ => return Err(Error::InvalidInput(what)),
    };
    *cursor += width;
    Ok(value)
}


/// Validate a byte width already read as a `usize`, without round-tripping it
/// through the on-wire nibble.
fn checked_width(size: usize, what: &'static str) -> Result<usize> {
    match size {
        0 | U32_LEN | U64_LEN => Ok(size),
        _ => Err(Error::InvalidValue(InvalidValue::new(
            what,
            size as u64,
            "field size shall be 0, 4 or 8",
        ))),
    }
}

/// Write one `size`-byte big-endian field at `*cursor`.
fn write_sized(
    buf: &mut [u8],
    cursor: &mut usize,
    size: usize,
    value: u64,
    what: &'static str,
) -> Result<()> {
    let width = checked_width(size, what)?;
    if width == 0 {
        if value != 0 {
            return Err(Error::InvalidInput(what));
        }
        return Ok(());
    }
    broadcast_core::len::fit_bits(value, (width as u32) * BITS_PER_BYTE, what)?;
    need_out(buf, *cursor + width, "write_sized")?;
    match width {
        U32_LEN => {
            let narrow = u32::try_from(value).map_err(|_| Error::InvalidInput(what))?;
            buf[*cursor..*cursor + U32_LEN].copy_from_slice(&narrow.to_be_bytes());
        }
        U64_LEN => buf[*cursor..*cursor + U64_LEN].copy_from_slice(&value.to_be_bytes()),
        _ => {}
    }
    *cursor += width;
    Ok(())
}

mod ids;
mod location;
mod info;
mod reference;
mod groups;
mod properties;
pub use ids::*;
pub use location::*;
pub use info::*;
pub use reference::*;
pub use groups::*;
pub use properties::*;
#[cfg(test)]
mod tests;
