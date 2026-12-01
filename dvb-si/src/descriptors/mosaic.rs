//! Mosaic Descriptor — ETSI EN 300 468 §6.2.21 (tag 0x51).
//!
//! Table 71 (PDF p. 91, verified against the vendored PDF). Describes a mosaic
//! service: a grid of elementary cells, each logical cell grouping one or more
//! elementary cells and optionally linking to a bouquet / service / event.
//!
//! Wire layout:
//!   header byte: mosaic_entry_point(1) | num_horizontal_cells(3)
//!                | reserved(1) | num_vertical_cells(3)
//!   for each logical cell:
//!     2 bytes: logical_cell_id(6) | reserved(7) | logical_cell_presentation_info(3)
//!     elementary_cell_field_length(8)
//!     elementary_cell_field_length × { reserved(2) | elementary_cell_id(6) }
//!     cell_linkage_info(8)
//!     conditional linkage payload (see CellLinkage)
//!
//! The first loop level (logical cells) is typed. Within each cell, the
//! elementary_cell_id list is exposed as `Vec<u8>` of 6-bit ids and the
//! linkage payload as the typed `CellLinkage` enum.

use super::descriptor_body;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for mosaic_descriptor.
pub const TAG: u8 = 0x51;
const HEADER_LEN: usize = 2;
const GRID_HEADER_LEN: usize = 1;
const CELL_FIXED_LEN: usize = 3; // 2 id/presentation bytes + elementary_cell_field_length
/// Maximum body length expressible in the 8-bit `descriptor_length` field.
const MAX_BODY_LEN: usize = u8::MAX as usize;
const ENTRY_POINT_MASK: u8 = 0x80; // header bit 7
const ELEM_CELL_ID_MASK: u8 = 0x3F; // low 6 bits
const ELEM_RESERVED_SHIFT: u8 = 6; // top 2 bits of an elementary-cell byte
const GRID_RESERVED_MASK: u8 = 0x08; // header bit 3
const GRID_RESERVED_SHIFT: u8 = 3;
/// 7-bit `reserved_future_use` spans the low 2 bits of cell byte 0 and the
/// high 5 bits of cell byte 1.
const CELL_RESERVED_HI_MASK: u8 = 0x03;
const CELL_RESERVED_LO_SHIFT: u8 = 3;
const CELL_RESERVED_HI_SHIFT: u8 = 5;
const CELL_PRESENTATION_MASK: u8 = 0x07;
/// Shift of `num_horizontal_cells` in the grid header byte.
const NUM_HORIZONTAL_CELLS_SHIFT: u8 = 4;
/// Mask of the 3-bit `num_horizontal_cells` / `num_vertical_cells`.
const NUM_CELLS_MASK: u8 = 0x07;
/// Shift of `logical_cell_id` in its packed byte.
const LOGICAL_CELL_ID_SHIFT: u8 = 2;
/// Mask of the 6-bit `logical_cell_id`.
const LOGICAL_CELL_ID_MASK: u8 = 0x3F;
/// Offset of `elementary_cell_field_length` in a logical-cell header.
const ELEMENTARY_CELL_FIELD_LENGTH_OFFSET: usize = 2;
/// Wire width of one cell identifier.
const CELL_ID_LEN: usize = 2;
/// Offset of `transport_stream_id` in a service linkage payload.
const TRANSPORT_STREAM_ID_OFFSET: usize = CELL_ID_LEN;
/// Offset of `service_id` in a service linkage payload.
const SERVICE_ID_OFFSET: usize = 2 * CELL_ID_LEN;
/// Offset of `event_id` in an event linkage payload.
const EVENT_ID_OFFSET: usize = 3 * CELL_ID_LEN;
/// Wire width of a service linkage payload.
const SERVICE_LINKAGE_LEN: usize = 3 * CELL_ID_LEN;
/// Wire width of an event linkage payload.
const EVENT_LINKAGE_LEN: usize = 4 * CELL_ID_LEN;
/// `cell_linkage_info` value of a service linkage (Table 75).
const LINKAGE_SERVICE: u8 = 0x02;
/// Spec default of the grid header `reserved_future_use`(1): `1` (EN 300 468
/// V1.3.1-V1.20.1 Table 71; audit `private/specs-verified/dvb/dvb-si/reserved-bits-edition-audit.md`
/// §6.1, class A: stable in every edition).
pub const GRID_RESERVED_FUTURE_USE_DEFAULT: ReservedOnes<GRID_RESERVED_BITS> =
    ReservedOnes::<GRID_RESERVED_BITS>::FILL;
/// Width of the grid header `reserved_future_use` (1 bit).
pub const GRID_RESERVED_BITS: u32 = 1;
/// Spec default of the per-logical-cell `reserved_future_use`(7): all ones.
pub const CELL_RESERVED_FUTURE_USE_DEFAULT: ReservedOnes<CELL_RESERVED_BITS> =
    ReservedOnes::<CELL_RESERVED_BITS>::FILL;
/// Width of the per-logical-cell `reserved_future_use` (7 bits).
pub const CELL_RESERVED_BITS: u32 = 7;
/// Spec default of the per-elementary-cell `reserved_future_use`(2): all ones.
pub const ELEMENTARY_CELL_RESERVED_FUTURE_USE_DEFAULT: ReservedOnes<ELEM_RESERVED_BITS> =
    ReservedOnes::<ELEM_RESERVED_BITS>::FILL;
/// Width of the per-elementary-cell `reserved_future_use` (2 bits).
pub const ELEM_RESERVED_BITS: u32 = 2;

/// Conditional linkage payload selected by `cell_linkage_info` (Table 75).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CellLinkage {
    /// 0x00 — undefined (no payload).
    Undefined,
    /// 0x01 — bouquet related.
    Bouquet {
        /// Linked bouquet_id.
        bouquet_id: u16,
    },
    /// 0x02 — service related.
    Service {
        /// Linked original_network_id.
        original_network_id: u16,
        /// Linked transport_stream_id.
        transport_stream_id: u16,
        /// Linked service_id.
        service_id: u16,
    },
    /// 0x03 — other mosaic related.
    OtherMosaic {
        /// Linked original_network_id.
        original_network_id: u16,
        /// Linked transport_stream_id.
        transport_stream_id: u16,
        /// Linked service_id.
        service_id: u16,
    },
    /// 0x04 — event related.
    Event {
        /// Linked original_network_id.
        original_network_id: u16,
        /// Linked transport_stream_id.
        transport_stream_id: u16,
        /// Linked service_id.
        service_id: u16,
        /// Linked event_id.
        event_id: u16,
    },
    /// 0x05..=0xFF — reserved; the raw byte is preserved so unknown linkage
    /// values round-trip (they carry no further payload per Table 75).
    Reserved {
        /// The raw cell_linkage_info byte.
        value: u8,
    },
}

impl CellLinkage {
    /// The cell_linkage_info byte this variant serializes to.
    fn info_byte(&self) -> u8 {
        match self {
            CellLinkage::Undefined => 0x00,
            CellLinkage::Bouquet { .. } => 0x01,
            CellLinkage::Service { .. } => 0x02,
            CellLinkage::OtherMosaic { .. } => 0x03,
            CellLinkage::Event { .. } => 0x04,
            CellLinkage::Reserved { value } => *value,
        }
    }

    /// Length of the conditional payload (excluding the info byte).
    fn payload_len(&self) -> usize {
        match self {
            CellLinkage::Undefined | CellLinkage::Reserved { .. } => 0,
            CellLinkage::Bouquet { .. } => 2,
            CellLinkage::Service { .. } | CellLinkage::OtherMosaic { .. } => 6,
            CellLinkage::Event { .. } => 8,
        }
    }
}

/// One elementary cell entry: `reserved_future_use`(2) + `elementary_cell_id`(6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ElementaryCell {
    /// `reserved_future_use`(2) ahead of the id (2 bits). Captured on parse,
    /// re-emitted verbatim; [`ElementaryCell::new`] defaults to
    /// [`ELEMENTARY_CELL_RESERVED_FUTURE_USE_DEFAULT`].
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_future_use: ReservedOnes<ELEM_RESERVED_BITS>,
    /// 6-bit elementary_cell_id.
    pub elementary_cell_id: u8,
}

impl ElementaryCell {
    /// Build an entry with the spec-default reserved bits (all ones).
    #[must_use]
    pub const fn new(elementary_cell_id: u8) -> Self {
        Self {
            reserved_future_use: ELEMENTARY_CELL_RESERVED_FUTURE_USE_DEFAULT,
            elementary_cell_id,
        }
    }
}

/// One logical cell within the mosaic.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MosaicLogicalCell {
    /// `reserved_future_use`(7) between `logical_cell_id` and
    /// `logical_cell_presentation_info` (7 bits). Captured on parse, re-emitted
    /// verbatim; [`MosaicLogicalCell::new`] defaults to
    /// [`CELL_RESERVED_FUTURE_USE_DEFAULT`].
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_future_use: ReservedOnes<CELL_RESERVED_BITS>,
    /// 6-bit logical_cell_id.
    pub logical_cell_id: u8,
    /// 3-bit logical_cell_presentation_info (Table 74): 1 = video,
    /// 2 = still picture, 3 = graphics/text.
    pub presentation_info: u8,
    /// Elementary cells (each `reserved_future_use`(2) + 6-bit id) composing
    /// this logical cell.
    pub elementary_cells: Vec<ElementaryCell>,
    /// Linkage of this logical cell to a bouquet / service / event.
    pub linkage: CellLinkage,
}

impl MosaicLogicalCell {
    /// Build a logical cell with the spec-default reserved bits (all ones).
    #[must_use]
    pub const fn new(
        logical_cell_id: u8,
        presentation_info: u8,
        elementary_cells: Vec<ElementaryCell>,
        linkage: CellLinkage,
    ) -> Self {
        Self {
            reserved_future_use: CELL_RESERVED_FUTURE_USE_DEFAULT,
            logical_cell_id,
            presentation_info,
            elementary_cells,
            linkage,
        }
    }
}

/// Mosaic Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MosaicDescriptor {
    /// `reserved_future_use`(1) between the horizontal and vertical cell
    /// counts (1 bit). Captured on parse, re-emitted verbatim;
    /// [`MosaicDescriptor::new`] defaults to
    /// [`GRID_RESERVED_FUTURE_USE_DEFAULT`].
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_future_use: ReservedOnes<GRID_RESERVED_BITS>,
    /// mosaic_entry_point: set when this mosaic is the top of a hierarchy.
    pub mosaic_entry_point: bool,
    /// 3-bit number_of_horizontal_elementary_cells (Table 72; 0 = one cell).
    pub num_horizontal_cells: u8,
    /// 3-bit number_of_vertical_elementary_cells (Table 73; 0 = one cell).
    pub num_vertical_cells: u8,
    /// Logical cells in wire order.
    pub logical_cells: Vec<MosaicLogicalCell>,
}

impl MosaicDescriptor {
    /// Build a descriptor with the spec-default reserved bit.
    #[must_use]
    pub const fn new(
        mosaic_entry_point: bool,
        num_horizontal_cells: u8,
        num_vertical_cells: u8,
        logical_cells: Vec<MosaicLogicalCell>,
    ) -> Self {
        Self {
            reserved_future_use: GRID_RESERVED_FUTURE_USE_DEFAULT,
            mosaic_entry_point,
            num_horizontal_cells,
            num_vertical_cells,
            logical_cells,
        }
    }
}

fn read_u16(b: &[u8], at: usize) -> Result<u16> {
    crate::wire::be_u16(b, at, "mosaic")
}

impl<'a> Parse<'a> for MosaicDescriptor {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "MosaicDescriptor",
            "unexpected tag for mosaic_descriptor",
        )?;
        if body.len() < GRID_HEADER_LEN {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "mosaic_descriptor missing grid header byte",
            });
        }
        let mosaic_entry_point = body[0] & ENTRY_POINT_MASK != 0;
        let num_horizontal_cells = (body[0] >> NUM_HORIZONTAL_CELLS_SHIFT) & NUM_CELLS_MASK;
        let num_vertical_cells = body[0] & NUM_CELLS_MASK;

        let mut logical_cells = Vec::new();
        let mut pos = GRID_HEADER_LEN;
        while pos < body.len() {
            if pos + CELL_FIXED_LEN > body.len() {
                return Err(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "truncated mosaic logical cell header",
                });
            }
            // logical_cell_id(6) | reserved(7) | presentation_info(3)
            let logical_cell_id = (body[pos] >> LOGICAL_CELL_ID_SHIFT) & LOGICAL_CELL_ID_MASK;
            let presentation_info = body[pos + 1] & CELL_PRESENTATION_MASK;
            let cell_reserved = ReservedOnes::from_bits(u64::from(
                ((body[pos] & CELL_RESERVED_HI_MASK) << CELL_RESERVED_HI_SHIFT)
                    | (body[pos + 1] >> CELL_RESERVED_LO_SHIFT),
            ));
            let elem_field_len = body[pos + ELEMENTARY_CELL_FIELD_LENGTH_OFFSET] as usize;
            pos += CELL_FIXED_LEN;
            if pos + elem_field_len > body.len() {
                return Err(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "elementary_cell_field_length exceeds descriptor body",
                });
            }
            let mut elementary_cells = Vec::with_capacity(elem_field_len);
            for &b in &body[pos..pos + elem_field_len] {
                elementary_cells.push(ElementaryCell {
                    reserved_future_use: ReservedOnes::from_bits(u64::from(
                        b >> ELEM_RESERVED_SHIFT,
                    )),
                    elementary_cell_id: b & ELEM_CELL_ID_MASK,
                });
            }
            pos += elem_field_len;
            if pos >= body.len() {
                return Err(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "missing cell_linkage_info byte",
                });
            }
            let info = body[pos];
            pos += 1;
            let linkage = match info {
                0x00 => CellLinkage::Undefined,
                0x01 => {
                    if pos + CELL_ID_LEN > body.len() {
                        return Err(Error::InvalidDescriptor {
                            tag: TAG,
                            reason: "truncated bouquet linkage payload",
                        });
                    }
                    let l = CellLinkage::Bouquet {
                        bouquet_id: read_u16(body, pos)?,
                    };
                    pos += CELL_ID_LEN;
                    l
                }
                0x02 | 0x03 => {
                    if pos + SERVICE_LINKAGE_LEN > body.len() {
                        return Err(Error::InvalidDescriptor {
                            tag: TAG,
                            reason: "truncated service/mosaic linkage payload",
                        });
                    }
                    let original_network_id = read_u16(body, pos)?;
                    let transport_stream_id = read_u16(body, pos + TRANSPORT_STREAM_ID_OFFSET)?;
                    let service_id = read_u16(body, pos + SERVICE_ID_OFFSET)?;
                    pos += SERVICE_LINKAGE_LEN;
                    if info == LINKAGE_SERVICE {
                        CellLinkage::Service {
                            original_network_id,
                            transport_stream_id,
                            service_id,
                        }
                    } else {
                        CellLinkage::OtherMosaic {
                            original_network_id,
                            transport_stream_id,
                            service_id,
                        }
                    }
                }
                0x04 => {
                    if pos + EVENT_LINKAGE_LEN > body.len() {
                        return Err(Error::InvalidDescriptor {
                            tag: TAG,
                            reason: "truncated event linkage payload",
                        });
                    }
                    let l = CellLinkage::Event {
                        original_network_id: read_u16(body, pos)?,
                        transport_stream_id: read_u16(body, pos + TRANSPORT_STREAM_ID_OFFSET)?,
                        service_id: read_u16(body, pos + SERVICE_ID_OFFSET)?,
                        event_id: read_u16(body, pos + EVENT_ID_OFFSET)?,
                    };
                    pos += EVENT_LINKAGE_LEN;
                    l
                }
                // 0x05..=0xFF reserved: no defined payload (Table 75).
                other => CellLinkage::Reserved { value: other },
            };
            logical_cells.push(MosaicLogicalCell {
                reserved_future_use: cell_reserved,
                logical_cell_id,
                presentation_info,
                elementary_cells,
                linkage,
            });
        }
        Ok(Self {
            reserved_future_use: ReservedOnes::from_bits(u64::from(
                (body[0] & GRID_RESERVED_MASK) >> GRID_RESERVED_SHIFT,
            )),
            mosaic_entry_point,
            num_horizontal_cells,
            num_vertical_cells,
            logical_cells,
        })
    }
}

impl Serialize for MosaicDescriptor {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        let cells: usize = self
            .logical_cells
            .iter()
            .map(|c| CELL_FIXED_LEN + c.elementary_cells.len() + 1 + c.linkage.payload_len())
            .sum();
        HEADER_LEN + GRID_HEADER_LEN + cells
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "MosaicDescriptor")?;
        let body_len = len - HEADER_LEN;
        // 8-bit descriptor_length field: error rather than silently truncate.
        if body_len > MAX_BODY_LEN {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "mosaic_descriptor body exceeds 255 bytes",
            });
        }
        crate::descriptors::write_descriptor_header(buf, TAG, body_len)?;
        // grid header: reserved_future_use (bit 3) preserved from parse.
        buf[HEADER_LEN] = if self.mosaic_entry_point {
            ENTRY_POINT_MASK
        } else {
            0
        } | (broadcast_core::len::fit_mask(
            self.num_horizontal_cells,
            NUM_CELLS_MASK,
            "num_horizontal_cells",
        )? << NUM_HORIZONTAL_CELLS_SHIFT)
            | ((self.reserved_future_use.get() as u8) << GRID_RESERVED_SHIFT)
            | broadcast_core::len::fit_mask(
                self.num_vertical_cells,
                NUM_CELLS_MASK,
                "num_vertical_cells",
            )?;
        let mut pos = HEADER_LEN + GRID_HEADER_LEN;
        for cell in &self.logical_cells {
            // byte0: logical_cell_id(6) | high 2 bits of reserved_future_use(7).
            buf[pos] = (broadcast_core::len::fit_mask(
                cell.logical_cell_id,
                LOGICAL_CELL_ID_MASK,
                "logical_cell_id",
            )? << LOGICAL_CELL_ID_SHIFT)
                | (((cell.reserved_future_use.get() as u8) >> CELL_RESERVED_HI_SHIFT)
                    & CELL_RESERVED_HI_MASK);
            // byte1: low 5 bits of reserved_future_use(7) | presentation_info(3).
            buf[pos + 1] = ((cell.reserved_future_use.get() as u8) << CELL_RESERVED_LO_SHIFT)
                | broadcast_core::len::fit_mask(
                    cell.presentation_info,
                    CELL_PRESENTATION_MASK,
                    "presentation_info",
                )?;
            buf[pos + ELEMENTARY_CELL_FIELD_LENGTH_OFFSET] = broadcast_core::len::fit_u8(
                cell.elementary_cells.len(),
                "elementary_cell_field_length",
            )?;
            pos += CELL_FIXED_LEN;
            for ec in &cell.elementary_cells {
                // reserved_future_use(2) preserved | elementary_cell_id(6).
                buf[pos] = ((ec.reserved_future_use.get() as u8) << ELEM_RESERVED_SHIFT)
                    | broadcast_core::len::fit_mask(
                        ec.elementary_cell_id,
                        ELEM_CELL_ID_MASK,
                        "elementary_cell_id",
                    )?;
                pos += 1;
            }
            buf[pos] = cell.linkage.info_byte();
            pos += 1;
            match &cell.linkage {
                CellLinkage::Undefined | CellLinkage::Reserved { .. } => {}
                CellLinkage::Bouquet { bouquet_id } => {
                    buf[pos..pos + CELL_ID_LEN].copy_from_slice(&bouquet_id.to_be_bytes());
                    pos += CELL_ID_LEN;
                }
                CellLinkage::Service {
                    original_network_id,
                    transport_stream_id,
                    service_id,
                }
                | CellLinkage::OtherMosaic {
                    original_network_id,
                    transport_stream_id,
                    service_id,
                } => {
                    buf[pos..pos + CELL_ID_LEN].copy_from_slice(&original_network_id.to_be_bytes());
                    buf[pos + TRANSPORT_STREAM_ID_OFFSET..pos + SERVICE_ID_OFFSET]
                        .copy_from_slice(&transport_stream_id.to_be_bytes());
                    buf[pos + SERVICE_ID_OFFSET..pos + SERVICE_LINKAGE_LEN]
                        .copy_from_slice(&service_id.to_be_bytes());
                    pos += SERVICE_LINKAGE_LEN;
                }
                CellLinkage::Event {
                    original_network_id,
                    transport_stream_id,
                    service_id,
                    event_id,
                } => {
                    buf[pos..pos + CELL_ID_LEN].copy_from_slice(&original_network_id.to_be_bytes());
                    buf[pos + TRANSPORT_STREAM_ID_OFFSET..pos + SERVICE_ID_OFFSET]
                        .copy_from_slice(&transport_stream_id.to_be_bytes());
                    buf[pos + SERVICE_ID_OFFSET..pos + EVENT_ID_OFFSET]
                        .copy_from_slice(&service_id.to_be_bytes());
                    buf[pos + EVENT_ID_OFFSET..pos + EVENT_LINKAGE_LEN]
                        .copy_from_slice(&event_id.to_be_bytes());
                    pos += EVENT_LINKAGE_LEN;
                }
            }
        }
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for MosaicDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "MOSAIC";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_single_cell_undefined_linkage() {
        // grid header 0x80|0x08 (entry point + reserved), 2x2 grid coded as 1,1
        // logical cell: id=5, presentation=1, 2 elem cells [3,7], linkage 0x00
        let bytes = [
            TAG,
            0x07,
            0x80 | (1 << 4) | 0x08 | 1, // header
            (5 << 2) | 0x03,            // logical_cell_id=5
            0xF8 | 1,                   // presentation_info=1
            0x02,                       // elementary_cell_field_length=2
            0xC0 | 3,
            0xC0 | 7,
            0x00, // cell_linkage_info = undefined
        ];
        let d = MosaicDescriptor::parse(&bytes).unwrap();
        assert!(d.mosaic_entry_point);
        assert_eq!(d.num_horizontal_cells, 1);
        assert_eq!(d.num_vertical_cells, 1);
        assert_eq!(d.logical_cells.len(), 1);
        let c = &d.logical_cells[0];
        assert_eq!(c.logical_cell_id, 5);
        assert_eq!(c.presentation_info, 1);
        assert_eq!(
            c.elementary_cells,
            vec![ElementaryCell::new(3), ElementaryCell::new(7)]
        );
        assert_eq!(c.linkage, CellLinkage::Undefined);
    }

    #[test]
    fn parse_service_linkage() {
        let d = MosaicDescriptor::new(
            false,
            0,
            0,
            vec![MosaicLogicalCell::new(
                1,
                2,
                vec![ElementaryCell::new(0)],
                CellLinkage::Service {
                    original_network_id: 0x1111,
                    transport_stream_id: 0x2222,
                    service_id: 0x3333,
                },
            )],
        );
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let p = MosaicDescriptor::parse(&buf).unwrap();
        assert_eq!(p, d);
        assert!(matches!(
            p.logical_cells[0].linkage,
            CellLinkage::Service {
                original_network_id: 0x1111,
                transport_stream_id: 0x2222,
                service_id: 0x3333,
            }
        ));
    }

    #[test]
    fn parse_event_linkage_round_trip() {
        let d = MosaicDescriptor::new(
            true,
            3,
            2,
            vec![MosaicLogicalCell::new(
                10,
                3,
                vec![
                    ElementaryCell::new(1),
                    ElementaryCell::new(2),
                    ElementaryCell::new(3),
                ],
                CellLinkage::Event {
                    original_network_id: 0xAAAA,
                    transport_stream_id: 0xBBBB,
                    service_id: 0xCCCC,
                    event_id: 0xDDDD,
                },
            )],
        );
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(MosaicDescriptor::parse(&buf).unwrap(), d);
    }

    #[test]
    fn parse_reserved_linkage_round_trips() {
        let bytes = [
            TAG,
            0x05,
            0x08, // grid header, no entry point, grid 0,0
            (1 << 2) | 0x03,
            0xF8,
            0x00, // no elementary cells
            0x42, // reserved linkage value
        ];
        let d = MosaicDescriptor::parse(&bytes).unwrap();
        assert_eq!(
            d.logical_cells[0].linkage,
            CellLinkage::Reserved { value: 0x42 }
        );
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(MosaicDescriptor::parse(&buf).unwrap(), d);
    }

    #[test]
    fn parse_multiple_cells() {
        let d = MosaicDescriptor::new(
            false,
            1,
            1,
            vec![
                MosaicLogicalCell::new(
                    0,
                    1,
                    vec![ElementaryCell::new(0)],
                    CellLinkage::Bouquet { bouquet_id: 0x1234 },
                ),
                MosaicLogicalCell::new(1, 1, vec![ElementaryCell::new(1)], CellLinkage::Undefined),
            ],
        );
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let p = MosaicDescriptor::parse(&buf).unwrap();
        assert_eq!(p.logical_cells.len(), 2);
        assert_eq!(p, d);
    }

    /// Service, Event and OtherMosaic linkages each followed by another cell:
    /// the payload length must advance the cursor by exactly its own size.
    #[test]
    fn service_event_and_mosaic_cells_round_trip_in_a_row() {
        let d = MosaicDescriptor::new(
            true,
            1,
            1,
            vec![
                MosaicLogicalCell::new(
                    1,
                    1,
                    vec![ElementaryCell::new(3)],
                    CellLinkage::Service {
                        original_network_id: 0x0001,
                        transport_stream_id: 0x0002,
                        service_id: 0x0003,
                    },
                ),
                MosaicLogicalCell::new(
                    2,
                    2,
                    vec![ElementaryCell::new(4)],
                    CellLinkage::Event {
                        original_network_id: 0x0004,
                        transport_stream_id: 0x0005,
                        service_id: 0x0006,
                        event_id: 0x0007,
                    },
                ),
                MosaicLogicalCell::new(
                    3,
                    3,
                    vec![ElementaryCell::new(5)],
                    CellLinkage::OtherMosaic {
                        original_network_id: 0x0007,
                        transport_stream_id: 0x0008,
                        service_id: 0x0009,
                    },
                ),
            ],
        );
        #[rustfmt::skip]
        let expected: &[u8] = &[
            TAG, 36, 0x99,                         // grid header: entry point + 1x1 + reserved
            0x07, 0xF9, 0x01, 0xC3, 0x02,          // cell 1: Service header + 1 elem cell
            0x00, 0x01, 0x00, 0x02, 0x00, 0x03,    //   onid/tsid/sid
            0x0B, 0xFA, 0x01, 0xC4, 0x04,          // cell 2: Event header + 1 elem cell
            0x00, 0x04, 0x00, 0x05, 0x00, 0x06, 0x00, 0x07, //   onid/tsid/sid/event
            0x0F, 0xFB, 0x01, 0xC5, 0x03,          // cell 3: OtherMosaic header + 1 elem cell
            0x00, 0x07, 0x00, 0x08, 0x00, 0x09,    //   onid/tsid/sid
        ];
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, expected);
        assert_eq!(MosaicDescriptor::parse(&buf).unwrap(), d);
    }

    /// A linkage payload cut short is an `InvalidDescriptor`, not a panic and
    /// not a `BufferTooShort` from the following read.
    #[test]
    fn parse_rejects_truncated_linkage_payloads() {
        // grid header + empty cell header + linkage info + too few payload bytes.
        for (info, payload) in [(0x01u8, 1usize), (0x02, 5), (0x03, 5), (0x04, 7)] {
            let mut body = vec![0x00u8, 0x07, 0xF9, 0x00, info];
            body.extend(core::iter::repeat_n(0x00u8, payload));
            let mut bytes = vec![TAG, body.len() as u8];
            bytes.extend_from_slice(&body);
            assert!(
                matches!(
                    MosaicDescriptor::parse(&bytes).unwrap_err(),
                    Error::InvalidDescriptor { .. }
                ),
                "linkage {info:#04x} with {payload} payload bytes"
            );
        }
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        assert!(matches!(
            MosaicDescriptor::parse(&[0x52, 1, 0x08]).unwrap_err(),
            Error::InvalidDescriptor { tag: 0x52, .. }
        ));
    }

    #[test]
    fn parse_rejects_short_buffer() {
        // declares 5 body bytes, only 2 present
        let bytes = [TAG, 5, 0x08, 0x00];
        assert!(matches!(
            MosaicDescriptor::parse(&bytes).unwrap_err(),
            Error::BufferTooShort(..)
        ));
    }

    #[test]
    fn parse_rejects_elem_field_overrun() {
        // elementary_cell_field_length=10 but body has no room
        let bytes = [TAG, 4, 0x08, (1 << 2) | 0x03, 0xF8, 0x0A];
        assert!(matches!(
            MosaicDescriptor::parse(&bytes).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }

    #[test]
    fn parse_rejects_missing_linkage_byte() {
        // cell header present, elem_field_len=0, but no cell_linkage_info byte
        let bytes = [TAG, 4, 0x08, (1 << 2) | 0x03, 0xF8, 0x00];
        // length=4 means body is [0x08, hdr0, hdr1, 0x00]; after the 3 fixed
        // cell bytes pos == body.len() so the linkage byte is missing.
        assert!(matches!(
            MosaicDescriptor::parse(&bytes).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }

    #[test]
    fn parse_rejects_zero_length() {
        assert!(matches!(
            MosaicDescriptor::parse(&[TAG, 0]).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }

    /// Reserved regions of all three levels (grid 1 bit, logical cell 7 bits
    /// spanning two bytes, elementary cell 2 bits) re-serialize verbatim for
    /// non-default and default values.
    #[test]
    fn reserved_preserved() {
        for g in 0u8..=1 {
            for c in [0u8, 0x01, 0x2A, 0x55, 0x7F] {
                for e in 0u8..=3 {
                    let bytes = [
                        TAG,
                        0x08,
                        0x80 | (1 << 4) | (g << 3) | 1,
                        (5 << 2) | (c >> 5),
                        ((c & 0x1F) << 3) | 1,
                        0x02,
                        (e << 6) | 3,
                        ((3 - e) << 6) | 7,
                        0x01,
                        0x12,
                        0x34,
                    ];
                    // body length: 1 + 3 + 2 + 1 + 2 = 9
                    let mut b = bytes.to_vec();
                    b[1] = 9;
                    let d = MosaicDescriptor::parse(&b).unwrap();
                    assert_eq!(d.reserved_future_use, ReservedOnes::from_bits(u64::from(g)));
                    assert_eq!(
                        d.logical_cells[0].reserved_future_use,
                        ReservedOnes::from_bits(u64::from(c))
                    );
                    assert_eq!(
                        d.logical_cells[0].elementary_cells[0].reserved_future_use,
                        ReservedOnes::from_bits(u64::from(e))
                    );
                    let mut buf = vec![0u8; d.serialized_len()];
                    d.serialize_into(&mut buf).unwrap();
                    assert_eq!(buf, b);
                }
            }
        }
    }

    #[test]
    fn default_is_spec_value() {
        let d = MosaicDescriptor::new(
            false,
            0,
            0,
            vec![MosaicLogicalCell::new(
                1,
                1,
                vec![ElementaryCell::new(2)],
                CellLinkage::Undefined,
            )],
        );
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, [TAG, 6, 0x08, (1 << 2) | 0x03, 0xF9, 0x01, 0xC2, 0x00]);
    }

    #[test]
    fn serialize_emits_reserved_ones() {
        let d = MosaicDescriptor::new(false, 0, 0, vec![]);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        // grid header reserved bit (bit 3) set
        assert_eq!(buf[2] & 0x08, 0x08);
    }

    #[test]
    fn serialize_round_trip_empty_grid() {
        let d = MosaicDescriptor::new(true, 7, 7, vec![]);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(MosaicDescriptor::parse(&buf).unwrap(), d);
    }

    /// Each reserved field is width-limited by its type, so a wider value is
    /// unrepresentable and cannot spill into the adjacent id/flags bits.
    #[test]
    fn reserved_fields_cannot_hold_more_than_their_width() {
        let d = MosaicDescriptor::new(
            false,
            0,
            0,
            vec![MosaicLogicalCell {
                reserved_future_use: ReservedOnes::from_bits(0xFF),
                logical_cell_id: 1,
                presentation_info: 1,
                elementary_cells: vec![ElementaryCell {
                    reserved_future_use: ReservedOnes::from_bits(0xFF),
                    elementary_cell_id: 2,
                }],
                linkage: CellLinkage::Undefined,
            }],
        );
        assert_eq!(d.reserved_future_use.get(), 1);
        assert_eq!(d.logical_cells[0].reserved_future_use.get(), 0x7F);
        assert_eq!(
            d.logical_cells[0].elementary_cells[0]
                .reserved_future_use
                .get(),
            0x03
        );
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, [TAG, 6, 0x08, (1 << 2) | 0x03, 0xF9, 0x01, 0xC2, 0x00]);
    }
}
