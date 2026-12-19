//! Subtitle epoch state machine — ETSI EN 300 743 §5.1-§5.2
//! (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`
//! `05-subtitle-decoder-model-and-8-3-8-4.md`, `10-page-state.md`).
//!
//! The decoder is fed owned display sets ([`OwnedDisplaySet`]) collected by
//! [`DisplaySetCollector`](crate::decoder::DisplaySetCollector) and applies
//! each one according to its page state (Table 10, §5.1.0-§5.1.6):
//!
//! - **mode change** (§5.1.0, §5.2.0): every region, CLUT family and pixel
//!   buffer of the previous epoch is dropped, then the set is applied. This
//!   is the acquisition point for a decoder that has not yet acquired.
//! - **acquisition point** (§5.1.1): a decoder that has not acquired treats
//!   it as a mode change; an acquired decoder refreshes the region and CLUT
//!   definitions it carries without changing the epoch's memory (the regions
//!   keep their buffers; a region never introduced in this epoch is omitted
//!   as damage).
//! - **normal case** (§5.1.1): a page update; before acquisition it produces
//!   no page and no damage.
//! - **no PCS** (§5.1.1): a page update; likewise no page before acquisition.
//!
//! Region introduction (§5.1.5): an RCS introduces a region with a buffer of
//! `region_width * region_height` codes at `region_depth`; `region_fill_flag`
//! fills it with the region's depth pixel code before its objects are drawn
//! (§5.4.3). Objects are drawn into the region at every RCS object reference
//! (§5.4.5, §8.4.3), leaving untouched pixels after the object line's end and
//! code 1 pixels when `non_modifying_colour_flag` is set (§7.2.5). Region
//! modifications accumulate in the pixel buffer during the epoch (§5.3).
//!
//! The page output is the PCS region list in order, each region resolved at
//! the region's depth through the CLUT family of its `CLUT_id` (§5.1.4); a
//! region not listed in the PCS is not shown. `page_time_out` (§7.2.2) is
//! kept from the last PCS until a PCS redefines it. The display is the DDS
//! `display_width + 1` by `display_height + 1` of the display set, else
//! 720 by 576 (§5.1.3); a DDS display window adds its minimum to each
//! region's position (§5.1.3, Table 8).
//!
//! Best effort: a missing region, CLUT or object, a region past the display,
//! an over-limit allocation or an object the decoder does not draw (character
//! object, Table 35) is reported as `broadcast_core::damage::Damage` and only
//! the affected item is omitted.

use alloc::vec::Vec;
use core::time::Duration;

use broadcast_core::damage::{Damage, DamageKind, Severity};

use crate::segments::default_clut::ResolvedClut;
use crate::segments::display_definition::DisplayWindow;
use crate::segments::object_data::{ObjectDataPayload, ObjectDataSegment, PixelDepth};
use crate::{
    AnySegment, ClutDefinitionSegment, ObjectCodingMethod, ObjectProviderFlag, ObjectType,
    PageRegionEntry, PageState, RegionCompositionSegment, RegionDepth,
};

use super::display_set::{OwnedDisplaySet, ServicePages};
use super::render::{ObjectFields, RegionBuffer};

/// Seconds in the 90 kHz PTS timescale, for [`Page::pts`] duration helpers:
/// `pts` is a 90 kHz count, `time_out` seconds.
const PTS_HZ: u64 = 90_000;

/// PNG row filter type 0 (None), the only filter Table 27's pixel-code rows use.
#[cfg(feature = "std")]
const PROGRESSIVE_FILTER_NONE: u8 = 0;
/// Bytes read from the inflater at a time.
#[cfg(feature = "std")]
const PROGRESSIVE_READ_BUF: usize = 1024;

/// Screen resolution assumed when a display set has no DDS (§5.1.3: "the
/// decoder shall assume a screen resolution of 720 by 576 pixels").
const NO_DDS_DISPLAY_WIDTH: u16 = 720;
const NO_DDS_DISPLAY_HEIGHT: u16 = 576;

/// The caller's bounds for one decoder's allocations. No default: every bound
/// is the caller's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DecoderLimits {
    /// Largest region buffer in pixels (region width × region height); a
    /// larger region is omitted as damage and no buffer is allocated for it.
    pub max_region_bytes: usize,
    /// Largest number of regions one epoch may introduce.
    pub max_regions: usize,
    /// Largest number of CLUT families one epoch may hold.
    pub max_cluts: usize,
}

// Presets per profile. `max_region_bytes` is the §5.2.1 pixel-buffer size
// of a decoder that handles a display definition segment (320 kbytes; 80
// kbytes for a legacy decoder without one), which bounds every epoch's
// regions, so the preset never has to exceed it (§4 of the design's
// no-library-limits rule: the figures are the specification's own).
/// Embedded: 80 kbytes of region pixel buffer (§5.2.1 legacy decoder).
const REGION_BYTES_EMBEDDED: usize = 80 * 1024;
/// Device: 320 kbytes of region pixel buffer (§5.2.1 decoder with a DDS).
const REGION_BYTES_DEVICE: usize = 320 * 1024;
/// Server: 320 kbytes of region pixel buffer (§5.2.1).
const REGION_BYTES_SERVER: usize = 320 * 1024;
/// Headend: 320 kbytes of region pixel buffer (§5.2.1).
const REGION_BYTES_HEADEND: usize = 320 * 1024;
/// Embedded: regions per epoch, room for two full lines of regions.
const REGIONS_EMBEDDED: usize = 4;
/// Device: regions per epoch.
const REGIONS_DEVICE: usize = 8;
/// Server: regions per epoch.
const REGIONS_SERVER: usize = 16;
/// Headend: regions per epoch.
const REGIONS_HEADEND: usize = 32;
/// Embedded: CLUT families per epoch, a 2-, 4- and 8-bit-entry CLUT at most.
const CLUTS_EMBEDDED: usize = 4;
/// Device: CLUT families per epoch.
const CLUTS_DEVICE: usize = 8;
/// Server: CLUT families per epoch.
const CLUTS_SERVER: usize = 16;
/// Headend: CLUT families per epoch.
const CLUTS_HEADEND: usize = 32;

impl DecoderLimits {
    /// The [`broadcast_core::Profile`] preset; replace any field with its
    /// `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_region_bytes: profile.select(
                REGION_BYTES_EMBEDDED,
                REGION_BYTES_DEVICE,
                REGION_BYTES_SERVER,
                REGION_BYTES_HEADEND,
            ),
            max_regions: profile.select(
                REGIONS_EMBEDDED,
                REGIONS_DEVICE,
                REGIONS_SERVER,
                REGIONS_HEADEND,
            ),
            max_cluts: profile.select(CLUTS_EMBEDDED, CLUTS_DEVICE, CLUTS_SERVER, CLUTS_HEADEND),
        }
    }

    /// Replace `max_region_bytes`.
    #[must_use]
    pub const fn with_max_region_bytes(mut self, max_region_bytes: usize) -> Self {
        self.max_region_bytes = max_region_bytes;
        self
    }

    /// Replace `max_regions`.
    #[must_use]
    pub const fn with_max_regions(mut self, max_regions: usize) -> Self {
        self.max_regions = max_regions;
        self
    }

    /// Replace `max_cluts`.
    #[must_use]
    pub const fn with_max_cluts(mut self, max_cluts: usize) -> Self {
        self.max_cluts = max_cluts;
        self
    }
}

/// The display a page is composed on (§5.1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayGeometry {
    /// Display width in pixels (DDS `display_width + 1`, else 720).
    pub width: u16,
    /// Display height in lines (DDS `display_height + 1`, else 576).
    pub height: u16,
}

/// One visible region of a [`Page`]: its absolute rectangle on the display
/// (the DDS window minimum added) and its straight RGBA8 pixels, row-major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRegion {
    /// Absolute horizontal position of the region's top-left pixel.
    pub x: u16,
    /// Absolute vertical position of the region's top line.
    pub y: u16,
    /// Width in pixels.
    pub width: u16,
    /// Height in lines.
    pub height: u16,
    /// Straight RGBA8 (`ClutEntry::rgba` convention), `width * height * 4`
    /// bytes, row-major.
    pub rgba: Vec<u8>,
}

/// One decoded page instance: what is on screen at [`Page::pts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// The PTS of the display set that produced this page (90 kHz).
    pub pts: u64,
    /// `page_time_out` in seconds (§7.2.2), from the last PCS.
    pub time_out: Duration,
    /// The display geometry of the page (§5.1.3).
    pub display: DisplayGeometry,
    /// The visible regions in PCS list order (§5.1.4).
    pub regions: Vec<PageRegion>,
}

impl Page {
    /// `time_out` as 90 kHz PTS ticks, for comparing against a 33-bit PTS.
    #[must_use]
    pub fn time_out_pts(&self) -> u64 {
        self.time_out.as_secs().saturating_mul(PTS_HZ)
    }
}

/// `what` strings of the decoder's damage reports.
const WHAT_REGION_TOO_LARGE: &str =
    "decoder: region exceeds the caller's region byte limit, omitted (limit)";
const WHAT_TOO_MANY_REGIONS: &str =
    "decoder: region count exceeds the caller's limit, omitted (limit)";
const WHAT_TOO_MANY_CLUTS: &str = "decoder: CLUT count exceeds the caller's limit, omitted (limit)";
const WHAT_INVALID_REGION_SIZE: &str =
    "decoder: region with zero width or height, omitted (Table 11)";
const WHAT_INVALID_REGION_DEPTH: &str = "decoder: region with a reserved depth, omitted (Table 13)";
const WHAT_MISSING_REGION: &str = "decoder: region listed by the PCS is not composed, omitted";
const WHAT_REGION_OUTSIDE_DISPLAY: &str =
    "decoder: region extends past the display, omitted (§5.1.3, §7.2.2)";
const WHAT_MISSING_OBJECT: &str = "decoder: object referenced by a region is not defined, omitted";
const WHAT_CHARACTER: &str =
    "decoder: character object (coding method 1) is not rendered (Table 35), omitted";
const WHAT_RESERVED_CODING: &str =
    "decoder: object with a reserved coding method, omitted (Table 18)";
const WHAT_INVALID_OBJECT_POSITION: &str =
    "decoder: object position outside its region, omitted (Table 11)";
const WHAT_RESERVED_PAGE_STATE: &str =
    "decoder: reserved page_state, the display set produces no page (Table 10)";
#[cfg(not(feature = "std"))]
const WHAT_NO_STD: &str =
    "decoder: progressive object (coding method 2) needs the std feature (flate2), omitted";
#[cfg(feature = "std")]
const WHAT_PROGRESSIVE_INVALID: &str = "decoder: progressive object does not inflate to bitmap_width * bitmap_height codes, omitted (Table 27)";
#[cfg(feature = "std")]
const WHAT_PROGRESSIVE_TOO_LARGE: &str =
    "decoder: progressive object exceeds the caller's region byte limit, omitted (limit)";

/// The subtitle decoder for one service: the epoch's regions, CLUT families
/// and page state.
#[derive(Debug, Clone)]
pub struct Decoder {
    pages: ServicePages,
    limits: DecoderLimits,
    acquired: bool,
    regions: Vec<Option<RegionState>>,
    cluts: Vec<Option<ResolvedClut>>,
    time_out: Duration,
    display: DisplayGeometry,
    damage: Vec<Damage>,
    omitted_regions: Vec<u8>,
}

/// The regions of one epoch, by `region_id`.
#[derive(Debug, Clone)]
struct RegionState {
    id: u8,
    buffer: RegionBuffer,
}

impl Decoder {
    /// A decoder for the service with `pages`, bounded by `limits`. It has
    /// not acquired the service until its first mode change or acquisition
    /// point (§5.1.1).
    #[must_use]
    pub fn new(pages: ServicePages, limits: &DecoderLimits) -> Self {
        Self {
            pages,
            limits: *limits,
            acquired: false,
            regions: Vec::new(),
            cluts: Vec::new(),
            time_out: Duration::ZERO,
            display: DisplayGeometry {
                width: NO_DDS_DISPLAY_WIDTH,
                height: NO_DDS_DISPLAY_HEIGHT,
            },
            damage: Vec::new(),
            omitted_regions: Vec::new(),
        }
    }

    /// Whether the service has been acquired.
    #[must_use]
    pub fn is_acquired(&self) -> bool {
        self.acquired
    }

    /// Apply one display set; returns the page it produces, if any.
    ///
    /// `None` before acquisition (normal case or no PCS): §5.1.1. After
    /// acquisition every display set produces a page instance — one with no
    /// visible regions when its PCS lists none.
    pub fn apply(&mut self, set: &OwnedDisplaySet) -> Option<Page> {
        let segments = set.segments();
        let pcs = segments.iter().find_map(|s| match s {
            AnySegment::PageComposition(p) if self.is_service_page(p.page_id) => Some(p),
            _ => None,
        });
        let state = match pcs {
            Some(p) => p.page_state,
            None => {
                if !self.acquired {
                    return None;
                }
                PageState::Normal
            }
        };
        if matches!(state, PageState::Reserved(_)) {
            self.report(WHAT_RESERVED_PAGE_STATE);
            if !self.acquired {
                return None;
            }
        }
        match state {
            PageState::ModeChange => {
                self.reset_epoch();
                self.acquired = true;
            }
            PageState::AcquisitionPoint => {
                if !self.acquired {
                    self.reset_epoch();
                    self.acquired = true;
                }
            }
            PageState::Normal | PageState::Reserved(_) => {
                if !self.acquired {
                    return None;
                }
            }
        }

        self.display = DisplayGeometry {
            width: NO_DDS_DISPLAY_WIDTH,
            height: NO_DDS_DISPLAY_HEIGHT,
        };
        let mut window_offset = (0u16, 0u16);
        for segment in &segments {
            match segment {
                AnySegment::DisplayDefinition(dds) if self.is_service_page(dds.page_id) => {
                    self.display = DisplayGeometry {
                        width: dds.display_width.saturating_add(1),
                        height: dds.display_height.saturating_add(1),
                    };
                    window_offset = window_minimum(dds.window);
                }
                _ => {}
            }
        }

        for segment in &segments {
            match segment {
                AnySegment::ClutDefinition(cds) if self.is_service_page(cds.page_id) => {
                    self.apply_cds(cds);
                }
                AnySegment::RegionComposition(rcs) if self.is_service_page(rcs.page_id) => {
                    self.apply_rcs(rcs, &segments);
                }
                _ => {}
            }
        }

        if let Some(p) = pcs {
            self.time_out = Duration::from_secs(u64::from(p.page_time_out));
        }

        let list: &[PageRegionEntry] = pcs.map_or(&[], |p| &p.regions);
        let mut out = Vec::new();
        for entry in list {
            let Some(region) = self
                .regions
                .iter()
                .flatten()
                .find(|r| r.id == entry.region_id)
            else {
                if !self.omitted_regions.contains(&entry.region_id) {
                    self.report(WHAT_MISSING_REGION);
                }
                continue;
            };
            // §10.0: the default contents apply to every CLUT family until a
            // CLUT_definition_segment redefines them (7.2.4 NOTE 5: every
            // CLUT has default contents), so a family with no CDS renders
            // its §10 defaults at the region's depth.
            let default_clut;
            let clut = match self
                .cluts
                .get(usize::from(region.buffer.clut_id))
                .and_then(Option::as_ref)
            {
                Some(clut) => clut,
                None => {
                    default_clut = ResolvedClut::new(region.buffer.clut_id);
                    &default_clut
                }
            };
            let horizontal = entry
                .region_horizontal_address
                .saturating_add(window_offset.0);
            let vertical = entry
                .region_vertical_address
                .saturating_add(window_offset.1);
            let right = u32::from(horizontal) + u32::from(region.buffer.width);
            let bottom = u32::from(vertical) + u32::from(region.buffer.height);
            if right > u32::from(self.display.width) || bottom > u32::from(self.display.height) {
                self.report(WHAT_REGION_OUTSIDE_DISPLAY);
                continue;
            }
            out.push(PageRegion {
                x: horizontal,
                y: vertical,
                width: region.buffer.width,
                height: region.buffer.height,
                rgba: region.buffer.rgba(clut),
            });
        }

        Some(Page {
            pts: set.pts,
            time_out: self.time_out,
            display: self.display,
            regions: out,
        })
    }

    /// Move the damage reports since the last call into `out`.
    pub fn take_damage(&mut self, out: &mut Vec<Damage>) {
        out.append(&mut self.damage);
    }

    fn report(&mut self, what: &'static str) {
        self.damage.push(Damage::new(
            DamageKind::MetadataUninterpreted,
            Severity::Degraded,
            what,
        ));
    }

    /// §5.1.0, §5.2.0: a mode change discards every region, CLUT and pixel
    /// buffer of the previous epoch.
    fn is_service_page(&self, page_id: u16) -> bool {
        page_id == self.pages.composition_page_id || page_id == self.pages.ancillary_page_id
    }

    fn reset_epoch(&mut self) {
        self.regions.clear();
        self.cluts.clear();
        self.omitted_regions.clear();
    }

    fn apply_cds(&mut self, cds: &ClutDefinitionSegment) {
        let id = usize::from(cds.clut_id);
        if self.cluts.len() <= id {
            self.cluts.resize(id + 1, None);
        }
        if id >= self.limits.max_cluts {
            self.report(WHAT_TOO_MANY_CLUTS);
            return;
        }
        let slot = &mut self.cluts[id];
        let clut = slot.get_or_insert_with(|| ResolvedClut::new(cds.clut_id));
        clut.apply(cds);
    }

    fn apply_rcs(&mut self, rcs: &RegionCompositionSegment, segments: &[AnySegment<'_>]) {
        if rcs.region_width == 0 || rcs.region_height == 0 {
            self.report(WHAT_INVALID_REGION_SIZE);
            self.omitted_regions.push(rcs.region_id);
            return;
        }
        let width = rcs.region_width;
        let height = rcs.region_height;
        let Some(depth) = region_depth(rcs.region_depth) else {
            self.report(WHAT_INVALID_REGION_DEPTH);
            self.omitted_regions.push(rcs.region_id);
            return;
        };
        let existing = self
            .regions
            .iter()
            .position(|r| r.as_ref().is_some_and(|r| r.id == rcs.region_id));
        if existing.is_none() && self.regions.len() >= self.limits.max_regions {
            self.report(WHAT_TOO_MANY_REGIONS);
            self.omitted_regions.push(rcs.region_id);
            return;
        }
        if existing.is_none() {
            let Some(buffer) = RegionBuffer::new(
                width,
                height,
                depth,
                rcs.clut_id,
                self.limits.max_region_bytes,
            ) else {
                self.report(WHAT_REGION_TOO_LARGE);
                self.omitted_regions.push(rcs.region_id);
                return;
            };
            self.regions.push(Some(RegionState {
                id: rcs.region_id,
                buffer,
            }));
        }
        let Some(index) = self
            .regions
            .iter()
            .position(|r| r.as_ref().is_some_and(|r| r.id == rcs.region_id))
        else {
            return;
        };
        let placeholder = swap_buffer();
        let Some(slot) = self.regions[index].as_mut() else {
            return;
        };
        let mut buffer = core::mem::replace(&mut slot.buffer, placeholder);
        let _ = (width, height, buffer.depth);
        if rcs.region_fill_flag {
            buffer.fill(fill_code(rcs, depth));
        }
        for reference in &rcs.objects {
            if reference.object_horizontal_position >= width
                || reference.object_vertical_position >= height
            {
                self.report(WHAT_INVALID_OBJECT_POSITION);
                continue;
            }
            if !matches!(reference.object_provider_flag, ObjectProviderFlag::InStream) {
                continue;
            }
            if !matches!(reference.object_type, ObjectType::BasicBitmap) {
                if matches!(
                    reference.object_type,
                    ObjectType::BasicCharacter | ObjectType::CompositeString
                ) {
                    self.report(WHAT_CHARACTER);
                }
                continue;
            }
            let Some(ods) = segments.iter().find_map(|s| match s {
                AnySegment::ObjectData(o)
                    if self.is_service_page(o.page_id) && o.object_id == reference.object_id =>
                {
                    Some(o)
                }
                _ => None,
            }) else {
                self.report(WHAT_MISSING_OBJECT);
                continue;
            };
            let _ = reference.object_id;
            self.draw_object(
                &mut buffer,
                ods,
                reference.object_horizontal_position,
                reference.object_vertical_position,
            );
        }
        if let Some(slot) = self.regions[index].as_mut() {
            slot.buffer = buffer;
        }
    }

    fn draw_object(
        &mut self,
        buffer: &mut RegionBuffer,
        ods: &ObjectDataSegment<'_>,
        x: u16,
        y: u16,
    ) {
        match ods.object_coding_method {
            ObjectCodingMethod::Pixels => {
                let ObjectDataPayload::InterlacedPixels(interlaced) = &ods.payload else {
                    self.report(WHAT_RESERVED_CODING);
                    return;
                };
                let Some(fields) = ObjectFields::new(interlaced) else {
                    return;
                };
                fields.draw(buffer, x, y, ods.non_modifying_colour_flag);
            }
            ObjectCodingMethod::Characters => self.report(WHAT_CHARACTER),
            ObjectCodingMethod::ProgressivePixels => {
                let ObjectDataPayload::ProgressivePixels(block) = &ods.payload else {
                    return;
                };
                self.draw_progressive(buffer, ods, block, x, y);
            }
            ObjectCodingMethod::Reserved(_) => self.report(WHAT_RESERVED_CODING),
        }
    }

    #[cfg(feature = "std")]
    fn draw_progressive(
        &mut self,
        buffer: &mut RegionBuffer,
        ods: &ObjectDataSegment<'_>,
        block: &crate::ProgressivePixelBlock<'_>,
        x: u16,
        y: u16,
    ) {
        let width = usize::from(block.bitmap_width);
        let height = usize::from(block.bitmap_height);
        let Some(codes_len) = width.checked_mul(height) else {
            self.report(WHAT_PROGRESSIVE_TOO_LARGE);
            return;
        };
        if width == 0 || height == 0 {
            self.report(WHAT_PROGRESSIVE_INVALID);
            return;
        }
        if codes_len > self.limits.max_region_bytes {
            self.report(WHAT_PROGRESSIVE_TOO_LARGE);
            return;
        }
        // Table 27: the compressed stream is the PNG row-filtered zlib stream
        // without chunk headers: each row is a filter-type byte followed by
        // `bitmap_width` bytes, one pixel code per byte (PNG bit depth 8).
        let row_len = width.saturating_add(1);
        let Some(expected_len) = row_len.checked_mul(height) else {
            self.report(WHAT_PROGRESSIVE_TOO_LARGE);
            return;
        };
        let mut inflated = Vec::new();
        let mut zlib = flate2::read::ZlibDecoder::new(block.compressed_data);
        let mut buf = [0u8; PROGRESSIVE_READ_BUF];
        loop {
            use std::io::Read;
            match zlib.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if inflated.len() + n > expected_len {
                        self.report(WHAT_PROGRESSIVE_INVALID);
                        return;
                    }
                    inflated.extend_from_slice(&buf[..n]);
                }
                Err(_) => {
                    self.report(WHAT_PROGRESSIVE_INVALID);
                    return;
                }
            }
        }
        if inflated.len() != expected_len {
            self.report(WHAT_PROGRESSIVE_INVALID);
            return;
        }
        for (dy, row) in inflated.chunks(row_len).enumerate() {
            // Filter type 0 (None) is the only one defined for the raw pixel
            // codes; other filters would produce different codes.
            if row[0] != PROGRESSIVE_FILTER_NONE {
                self.report(WHAT_PROGRESSIVE_INVALID);
                return;
            }
            for (dx, &code) in row[1..].iter().enumerate() {
                if ods.non_modifying_colour_flag && code == NON_MODIFYING_CODE {
                    continue;
                }
                if let (Ok(dx), Ok(dy)) = (u16::try_from(dx), u16::try_from(dy)) {
                    buffer.set(x.saturating_add(dx), y.saturating_add(dy), code);
                }
            }
        }
    }

    #[cfg(not(feature = "std"))]
    fn draw_progressive(
        &mut self,
        _buffer: &mut RegionBuffer,
        _ods: &ObjectDataSegment<'_>,
        _block: &crate::ProgressivePixelBlock<'_>,
        _x: u16,
        _y: u16,
    ) {
        self.report(WHAT_NO_STD);
    }
}

/// The code 1 of the region's depth, for `non_modifying_colour_flag`
/// (progressive blocks carry region-depth codes directly).
#[cfg(feature = "std")]
const NON_MODIFYING_CODE: u8 = 1;

/// The placeholder buffer left in a region slot while its object list is
/// drawn.
fn swap_buffer() -> RegionBuffer {
    RegionBuffer {
        width: 0,
        height: 0,
        depth: PixelDepth::Two,
        clut_id: 0,
        codes: Vec::new(),
    }
}

fn window_minimum(window: Option<DisplayWindow>) -> (u16, u16) {
    window.map_or((0, 0), |w| {
        (w.horizontal_position_minimum, w.vertical_position_minimum)
    })
}

fn region_depth(depth: RegionDepth) -> Option<PixelDepth> {
    match depth {
        RegionDepth::Depth2Bit => Some(PixelDepth::Two),
        RegionDepth::Depth4Bit => Some(PixelDepth::Four),
        RegionDepth::Depth8Bit => Some(PixelDepth::Eight),
        _ => None,
    }
}

fn fill_code(rcs: &RegionCompositionSegment, depth: PixelDepth) -> u8 {
    match depth {
        PixelDepth::Two => rcs.region_2bit_pixel_code,
        PixelDepth::Four => rcs.region_4bit_pixel_code,
        PixelDepth::Eight => rcs.region_8bit_pixel_code,
    }
}
