//! Region compositing into straight RGBA8 bitmaps — ETSI EN 300 743 §5.4,
//! §7.2.5, §8.4, §9 and §10
//! (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`
//! `05-subtitle-decoder-model-and-8-3-8-4.md`, `09-0-depth-reduction-9-1-to-9-3.md`,
//! `17-object-data-segment.md`, `20-pixel-data-sub-block.md`).
//!
//! A region's pixel buffer holds one **pixel code** per pixel at the region's
//! depth (§5.2.1: `region_bits = region_width * region_height * region_depth`).
//! Colours are applied when the page is output (§5.4.4: a new CLUT definition
//! re-colours without rendering work): each region keeps its buffer as codes
//! and [`RegionBuffer::rgba`] resolves them through the region's CLUT family
//! at the region depth.
//!
//! An object referenced by a region is drawn by walking its pixel-data runs
//! (`PixelDataSubBlock::runs`) and translating each code into the region's
//! depth as it arrives:
//!
//! - equal depth: the code as it is;
//! - lower object depth: the ODS's map table for the pair, else the §10
//!   default map table (Tables 39-41): 2-to-4, 2-to-8, 4-to-8 (Table 20,
//!   `data_type` 0x20-0x22);
//! - higher object depth: the §9 reduction for the pair — §9.1 `reduce_4_to_2`,
//!   §9.2 `reduce_8_to_2`, §9.3 `reduce_8_to_4`.
//!
//! `non_modifying_colour_flag` (§7.2.5): when set, a code 1 pixel leaves the
//! region pixel untouched. An interlaced object's top field lines go to
//! region rows `y0 + 0, y0 + 2, ...` and the bottom field's to `y0 + 1, y0 + 3,
//! ...`; a `bottom_field_data_block_length` of 0 repeats the top field
//! (`InterlacedPixelsData::bottom_field_sub_blocks`). Pixels after a line's
//! `end_of_object_line_code` are left untouched (§5.4.5).

use alloc::vec::Vec;

use crate::segments::clut_definition::RGBA_CHANNELS;
use crate::segments::default_clut::ResolvedClut;
use crate::segments::map_table::{
    MapTable, MapTable2To4, MapTable2To8, MapTable4To8, reduce_4_to_2, reduce_8_to_2, reduce_8_to_4,
};
use crate::segments::object_data::{
    InterlacedPixelsData, PixelDataSubBlock, PixelDepth, PixelRunIter,
};

/// Rows one top-field line spans: the bottom-field line of the same index
/// follows on the next row.
const INTERLACED_ROW_STEP: usize = 2;

/// `non_modifying_colour_flag`: the code that leaves the region pixel
/// untouched (§7.2.5: "the CLUT entry value '1' is a non modifying colour").
const NON_MODIFYING_CODE: u8 = 1;

/// A region's pixel buffer: one code per pixel at the region's depth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RegionBuffer {
    /// Region width in pixels.
    pub(crate) width: u16,
    /// Region height in pixels.
    pub(crate) height: u16,
    /// Region depth (`region_depth`, Table 13).
    pub(crate) depth: PixelDepth,
    /// CLUT family identifier (`CLUT_id`, Table 11).
    pub(crate) clut_id: u8,
    /// One code per pixel, row-major.
    pub(crate) codes: Vec<u8>,
}

impl RegionBuffer {
    /// A new buffer of `width * height` codes, every pixel code 0. §5.1.5
    /// and §5.4.3: a region introduced at the start of an epoch is not filled
    /// unless `region_fill_flag` is set.
    ///
    /// `None` when `width * height` exceeds `max_region_bytes`.
    pub(crate) fn new(
        width: u16,
        height: u16,
        depth: PixelDepth,
        clut_id: u8,
        max_region_bytes: usize,
    ) -> Option<Self> {
        let len = usize::from(width).checked_mul(usize::from(height))?;
        if len > max_region_bytes {
            return None;
        }
        Some(Self {
            width,
            height,
            depth,
            clut_id,
            codes: alloc::vec![0; len],
        })
    }

    /// Fill every pixel with `code` (`region_fill_flag`, §5.1.5, §5.4.3).
    pub(crate) fn fill(&mut self, code: u8) {
        self.codes.fill(code);
    }

    /// Write `code` at `(x, y)`; pixels outside the buffer are ignored.
    pub(crate) fn set(&mut self, x: u16, y: u16, code: u8) {
        if x < self.width && y < self.height {
            let idx = usize::from(y) * usize::from(self.width) + usize::from(x);
            self.codes[idx] = code;
        }
    }

    /// Resolve every code through `clut` at this region's depth into straight
    /// RGBA8, row-major (`ClutEntry::rgba` convention).
    pub(crate) fn rgba(&self, clut: &ResolvedClut) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.codes.len() * RGBA_CHANNELS);
        for &code in &self.codes {
            out.extend_from_slice(&clut.rgba(self.depth, code));
        }
        out
    }
}

/// The map tables an ODS carries in its pixel-data sub-blocks (Table 20,
/// `data_type` 0x20-0x22), falling back to the §10.4-§10.6 defaults
/// (Tables 39-41) per depth pair.
#[derive(Debug, Clone, Copy)]
struct ObjectMapTables {
    two_to_four: MapTable2To4,
    two_to_eight: MapTable2To8,
    four_to_eight: MapTable4To8,
}

impl ObjectMapTables {
    fn new(blocks: &[PixelDataSubBlock<'_>]) -> Self {
        let mut tables = Self {
            two_to_four: MapTable2To4::default_table(),
            two_to_eight: MapTable2To8::default_table(),
            four_to_eight: MapTable4To8::default_table(),
        };
        for block in blocks {
            match MapTable::from_sub_block(block) {
                Some(MapTable::TwoToFour(t)) => tables.two_to_four = t,
                Some(MapTable::TwoToEight(t)) => tables.two_to_eight = t,
                Some(MapTable::FourToEight(t)) => tables.four_to_eight = t,
                _ => {}
            }
        }
        tables
    }

    /// Translate one object pixel code of `object_depth` into a code of
    /// `region_depth` (Figure 8, §9.1-§9.3, §10.4-§10.6).
    fn translate(&self, code: u8, object_depth: PixelDepth, region_depth: PixelDepth) -> u8 {
        use PixelDepth::{Eight, Four, Two};
        match (object_depth, region_depth) {
            (Two, Two) | (Four, Four) | (Eight, Eight) => code,
            (Two, Four) => self.two_to_four.map(code).unwrap_or(code),
            (Two, Eight) => self.two_to_eight.map(code).unwrap_or(code),
            (Four, Eight) => self.four_to_eight.map(code).unwrap_or(code),
            (Four, Two) => reduce_4_to_2(code),
            (Eight, Two) => reduce_8_to_2(code),
            (Eight, Four) => reduce_8_to_4(code),
        }
    }
}

/// The code-string lines of an interlaced object's two fields, as run
/// iterators: one line per code-string sub-block (`encode_field` writes each
/// line as one sub-block followed by the `0xF0` end-of-object-line sub-block,
/// Table 21).
pub(crate) struct ObjectFields<'a> {
    top: &'a [PixelDataSubBlock<'a>],
    bottom: &'a [PixelDataSubBlock<'a>],
    object_depth: PixelDepth,
    tables: ObjectMapTables,
}

impl<'a> ObjectFields<'a> {
    /// The fields of an interlaced object (`coding method 0`), `None` when
    /// no sub-block carries a code string of some depth.
    pub(crate) fn new(interlaced: &'a InterlacedPixelsData<'a>) -> Option<Self> {
        let object_depth = interlaced
            .top_sub_blocks
            .iter()
            .chain(interlaced.bottom_field_sub_blocks())
            .find_map(PixelDataSubBlock::depth)?;
        Some(Self {
            top: &interlaced.top_sub_blocks,
            bottom: interlaced.bottom_field_sub_blocks(),
            object_depth,
            tables: ObjectMapTables::new(&interlaced.top_sub_blocks),
        })
    }

    /// Draw the object with its top-left corner at `(x0, y0)` in `buffer`,
    /// top field line `n` on region row `y0 + 2n` and bottom field line `n`
    /// on `y0 + 2n + 1`.
    pub(crate) fn draw(&self, buffer: &mut RegionBuffer, x0: u16, y0: u16, non_modifying: bool) {
        let top: Vec<&PixelDataSubBlock<'_>> =
            self.top.iter().filter(|b| b.runs().is_some()).collect();
        let bottom: Vec<&PixelDataSubBlock<'_>> =
            self.bottom.iter().filter(|b| b.runs().is_some()).collect();
        for i in 0..top.len().max(bottom.len()) {
            // Interlaced lines: top field line i on scan line 2i, bottom
            // field line i on scan line 2i + 1 (Table 17 fields).
            let step = u16::try_from(i.saturating_mul(INTERLACED_ROW_STEP)).unwrap_or(u16::MAX);
            let base = y0.saturating_add(step);
            if let Some(runs) = top.get(i).and_then(|block| block.runs()) {
                self.draw_line(buffer, runs, base, x0, non_modifying);
            }
            if let Some(runs) = bottom.get(i).and_then(|block| block.runs()) {
                self.draw_line(buffer, runs, base.saturating_add(1), x0, non_modifying);
            }
            if base >= buffer.height {
                break;
            }
        }
    }

    fn draw_line(
        &self,
        buffer: &mut RegionBuffer,
        runs: PixelRunIter<'_>,
        row: u16,
        x0: u16,
        non_modifying: bool,
    ) {
        let mut offset: u32 = 0;
        for run in runs {
            let code = self
                .tables
                .translate(run.pixel_code, self.object_depth, buffer.depth);
            if non_modifying && code == NON_MODIFYING_CODE {
                offset = offset.saturating_add(run.run_length);
                continue;
            }
            for _ in 0..run.run_length {
                if let Ok(dx) = u16::try_from(offset) {
                    buffer.set(x0.saturating_add(dx), row, code);
                }
                offset = offset.saturating_add(1);
            }
        }
    }
}
