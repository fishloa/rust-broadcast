//! Epoch state machine and region rendering — ETSI EN 300 743 §5, §9, §10
//! (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`
//! `05-subtitle-decoder-model-and-8-3-8-4.md`, `09-0-depth-reduction-9-1-to-9-3.md`,
//! `36`-`41`).
//!
//! Each test builds its display sets with the crate's serializers and the
//! #5045 pixel encoder (`decoder_support`), pushes them through
//! `DisplaySetCollector` and then `Decoder::apply`, and checks exact pixel
//! values at named coordinates. Expected RGBA values are computed in the test
//! from the spec rule (`ResolvedClut` for a specific code, the §9 reduction
//! formulas, the §10 map-table defaults).

use std::time::Duration;

use broadcast_core::damage::Damage;

use dvb_subtitle::decoder::state::{Decoder, DecoderLimits, Page, PageRegion};
use dvb_subtitle::decoder::{DisplaySetCollector, OwnedDisplaySet, ServicePages};
use dvb_subtitle::{
    AnySegment, ClutEntry, DisplayDefinitionSegment, DisplayWindow, MapTable, MapTable2To4,
    MapTable2To8, PageState, PixelDepth, ResolvedClut,
};

use super::decoder_support::{
    ANCILLARY, COMPOSITION, character_bytes, clut_bytes, eds, entry, object_bytes, object_ref, pc,
    pes_bytes, region, run,
};

/// Per-thread live-byte accounting for the allocation gates: a huge budget so
/// only the counters matter (the oversize test must not approach it).
const LIVE_BUDGET: usize = 256 << 20;

#[global_allocator]
static ALLOC: test_alloc::ThreadCapped<LIVE_BUDGET> = test_alloc::ThreadCapped::new();

// The fixed `what` strings the decoder reports as Damage, named by value so a
// wording change is caught here.
const WHAT_CHARACTER: &str =
    "decoder: character object (coding method 1) is not rendered (Table 35), omitted";
const WHAT_RESERVED_CODING: &str =
    "decoder: object with a reserved coding method, omitted (Table 18)";
const WHAT_MISSING_OBJECT: &str = "decoder: object referenced by a region is not defined, omitted";
const WHAT_MISSING_REGION: &str = "decoder: region listed by the PCS is not composed, omitted";
const WHAT_REGION_OUTSIDE_DISPLAY: &str =
    "decoder: region extends past the display, omitted (§5.1.3, §7.2.2)";
const WHAT_REGION_TOO_LARGE: &str =
    "decoder: region exceeds the caller's region byte limit, omitted (limit)";
const WHAT_TOO_MANY_REGIONS: &str =
    "decoder: region count exceeds the caller's limit, omitted (limit)";
const WHAT_TOO_MANY_CLUTS: &str = "decoder: CLUT count exceeds the caller's limit, omitted (limit)";
const WHAT_INVALID_REGION_DEPTH: &str = "decoder: region with a reserved depth, omitted (Table 13)";
const WHAT_INVALID_REGION_SIZE: &str =
    "decoder: region with zero width or height, omitted (Table 11)";
const WHAT_INVALID_OBJECT_POSITION: &str =
    "decoder: object position outside its region, omitted (Table 11)";
#[cfg(not(feature = "std"))]
const WHAT_NO_STD: &str =
    "decoder: progressive object (coding method 2) needs the std feature (flate2), omitted";

fn pages() -> ServicePages {
    ServicePages {
        composition_page_id: COMPOSITION,
        ancillary_page_id: ANCILLARY,
    }
}

fn limits() -> DecoderLimits {
    DecoderLimits::for_profile(broadcast_core::Profile::Device)
        .with_max_region_bytes(1 << 20)
        .with_max_regions(16)
        .with_max_cluts(16)
}

struct Harness {
    collector: DisplaySetCollector,
    decoder: Decoder,
    damage: Vec<Damage>,
}

impl Harness {
    fn new() -> Self {
        Self::with_limits(&limits())
    }

    fn with_limits(limits: &DecoderLimits) -> Self {
        Self {
            collector: DisplaySetCollector::new(pages()),
            decoder: Decoder::new(pages(), limits),
            damage: Vec::new(),
        }
    }

    /// Push one display set (ending with EDS); returns the page if shown.
    fn push(&mut self, pts: u64, bytes: &[u8]) -> Option<Page> {
        let set = super::decoder_support::completed(&mut self.collector, pts, bytes);
        self.apply(&set)
    }

    fn apply(&mut self, set: &OwnedDisplaySet) -> Option<Page> {
        let page = self.decoder.apply(set);
        self.decoder.take_damage(&mut self.damage);
        page
    }

    fn whats(&self) -> Vec<&'static str> {
        self.damage.iter().map(Damage::what).collect()
    }
}

fn rgba_at(region: &PageRegion, x: u16, y: u16) -> [u8; 4] {
    let idx = (usize::from(y) * usize::from(region.width) + usize::from(x)) * 4;
    [
        region.rgba[idx],
        region.rgba[idx + 1],
        region.rgba[idx + 2],
        region.rgba[idx + 3],
    ]
}

/// The RGBA a CLUT holding `entries` gives code `code` at depth `d`.
fn expected(clut_id: u8, entries: &[ClutEntry], d: PixelDepth, code: u8) -> [u8; 4] {
    let mut resolved = ResolvedClut::new(clut_id);
    let mut buf = vec![0x20, 0x00];
    buf.extend_from_slice(&clut_bytes(COMPOSITION, clut_id, entries));
    buf.push(0xFF);
    resolved.apply(&super::decoder_support::parse_clut_from(&buf));
    resolved.rgba(d, code)
}

/// The §10 default RGBA of `code` at `d` (no CLUT segment defined it).
fn default_rgba(d: PixelDepth, code: u8) -> [u8; 4] {
    ResolvedClut::new(0).rgba(d, code)
}

/// Full-range BT.601 studio values of the primaries.
const RED: (u8, u8, u8) = (81, 240, 90);
const GREEN: (u8, u8, u8) = (145, 54, 34);
const BLUE: (u8, u8, u8) = (41, 110, 240);
const WHITE: (u8, u8, u8) = (235, 128, 128);
const BLACK: (u8, u8, u8) = (16, 128, 128);

fn opaque(id: u8, d: PixelDepth, rgb: (u8, u8, u8)) -> ClutEntry {
    entry(id, d, rgb.0, rgb.1, rgb.2, 0)
}

/// A 4-bit CLUT: 1 red, 2 green, 3 blue, 4 white, 5 black.
fn four_bit_clut() -> Vec<ClutEntry> {
    vec![
        opaque(1, PixelDepth::Four, RED),
        opaque(2, PixelDepth::Four, GREEN),
        opaque(3, PixelDepth::Four, BLUE),
        opaque(4, PixelDepth::Four, WHITE),
        opaque(5, PixelDepth::Four, BLACK),
    ]
}

fn red(entries: &[ClutEntry]) -> [u8; 4] {
    expected(0, entries, PixelDepth::Four, 1)
}

/// A display set: PCS, `rcs`, one CLUT definition for `entries` (when
/// non-empty), then EDS.
fn set(
    pcs_regions: &[(u8, u16, u16)],
    state: PageState,
    time_out: u8,
    rcs: &[AnySegment<'static>],
    entries: &[ClutEntry],
    raw: &[&[u8]],
) -> Vec<u8> {
    let mut typed: Vec<AnySegment<'static>> = vec![pc(COMPOSITION, time_out, state, pcs_regions)];
    typed.extend(rcs.iter().cloned());
    typed.push(eds(COMPOSITION));
    let mut all_raw: Vec<&[u8]> = raw.to_vec();
    let clut_buf;
    if !entries.is_empty() {
        clut_buf = clut_bytes(COMPOSITION, 0, entries);
        all_raw.push(&clut_buf);
    }
    pes_bytes(&typed, &all_raw)
}

#[test]
fn red_is_bt601_full_range() {
    assert_eq!(red(&four_bit_clut()), [255, 0, 0, 255]);
}

#[test]
fn not_acquired_normal_case_or_no_pcs_is_none_no_damage() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let normal = set(
        &[(0, 0, 0)],
        PageState::Normal,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            2,
            PixelDepth::Four,
            0,
            Some(1),
            vec![],
        )],
        &entries,
        &[],
    );
    assert!(
        h.push(9000, &normal).is_none(),
        "normal case before acquisition shows nothing"
    );
    let no_pcs = pes_bytes(
        &[
            region(COMPOSITION, 0, 2, 2, PixelDepth::Four, 0, Some(1), vec![]),
            eds(COMPOSITION),
        ],
        &[],
    );
    assert!(
        h.push(12600, &no_pcs).is_none(),
        "a set with no PCS before acquisition shows nothing"
    );
    assert!(h.whats().is_empty(), "not yet acquired is not damage");
}

#[test]
fn joins_at_acquisition_point_only() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let rcs = [region(
        COMPOSITION,
        0,
        2,
        2,
        PixelDepth::Four,
        0,
        Some(1),
        vec![],
    )];
    let normal = set(&[(0, 0, 0)], PageState::Normal, 10, &rcs, &entries, &[]);
    assert!(h.push(9000, &normal).is_none());
    assert!(h.whats().is_empty());
    let acq = set(
        &[(0, 0, 0)],
        PageState::AcquisitionPoint,
        10,
        &rcs,
        &entries,
        &[],
    );
    let page = h
        .push(12600, &acq)
        .expect("the acquisition point acquires the service");
    assert_eq!(page.pts, 12600);
    assert_eq!(page.regions.len(), 1);
    assert_eq!(rgba_at(&page.regions[0], 0, 0), red(&entries));
    assert_eq!(rgba_at(&page.regions[0], 1, 1), red(&entries));
    assert!(h.whats().is_empty());
}

#[test]
fn mode_change_drops_regions_cluts_and_pixel_buffers_then_applies() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let first = set(
        &[(0, 0, 0), (1, 0, 4)],
        PageState::ModeChange,
        10,
        &[
            region(
                COMPOSITION,
                0,
                2,
                1,
                PixelDepth::Four,
                0,
                Some(1),
                vec![object_ref(1, 0, 0)],
            ),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
        ],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Four,
            &[],
            &[&[run(2, 2)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &first).expect("mode change acquires");
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    assert_eq!(
        rgba_at(&page.regions[0], 1, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    assert_eq!(
        rgba_at(&page.regions[1], 0, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );

    // Second mode change: no CLUT segment and no object data. The CLUT family
    // is dropped (code 1 answers its §10 default again), region 0 is a fresh
    // unfilled buffer in the default CLUT, and region 9 of the first epoch no
    // longer exists: listing it is damage.
    let second = set(
        &[(0, 0, 0), (9, 0, 4)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            1,
            PixelDepth::Four,
            0,
            None,
            vec![],
        )],
        &[],
        &[],
    );
    let page = h.push(12600, &second).expect("second mode change page");
    assert_eq!(page.regions.len(), 1);
    assert_eq!(h.whats(), [WHAT_MISSING_REGION]);
    let fresh = default_rgba(PixelDepth::Four, 0);
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        fresh,
        "fresh buffer, default CLUT"
    );
    assert_eq!(rgba_at(&page.regions[0], 1, 0), fresh);
}

#[test]
fn acquisition_point_when_acquired_refreshes_definitions_and_keeps_memory() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let first = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            2,
            PixelDepth::Four,
            0,
            Some(0),
            vec![object_ref(1, 0, 0)],
        )],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Four,
            &[],
            &[&[run(1, 2)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &first).expect("acquired");
    assert_eq!(rgba_at(&page.regions[0], 0, 0), red(&entries));

    // Acquisition point: a new definition of the CLUT (code 1 becomes white)
    // and a new object for id 1 drawing code 4 (white) on row 0. The region's
    // memory is not dropped: row 0 is overwritten while row 1 keeps its code.
    let mut new_entries = entries.clone();
    for e in &mut new_entries {
        if e.clut_entry_id == 1 {
            e.y_value = WHITE.0;
            e.cr_value = WHITE.1;
            e.cb_value = WHITE.2;
        }
    }
    let refresh = set(
        &[(0, 0, 0)],
        PageState::AcquisitionPoint,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            2,
            PixelDepth::Four,
            0,
            None,
            vec![object_ref(1, 0, 0)],
        )],
        &new_entries,
        &[&object_bytes(
            1,
            PixelDepth::Four,
            &[],
            &[&[run(4, 2)]],
            &[],
            false,
        )],
    );
    let page = h
        .push(12600, &refresh)
        .expect("acquisition point when acquired shows");
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &new_entries, PixelDepth::Four, 4)
    );
    assert_eq!(
        rgba_at(&page.regions[0], 1, 0),
        expected(0, &new_entries, PixelDepth::Four, 4)
    );
    // §5.1.1: the acquisition point refreshes definitions without changing
    // memory; row 1 kept its code 1 from the first epoch, recoloured by the
    // new CLUT definition (white).
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &new_entries, PixelDepth::Four, 4)
    );
    assert_eq!(
        rgba_at(&page.regions[0], 1, 0),
        expected(0, &new_entries, PixelDepth::Four, 4)
    );
    assert!(h.whats().is_empty());

    // The memory footprint did not change: a PCS listing a region this epoch
    // never introduced is damage.
    let third = set(
        &[(0, 0, 0), (9, 0, 4)],
        PageState::AcquisitionPoint,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            2,
            PixelDepth::Four,
            0,
            None,
            vec![],
        )],
        &[],
        &[],
    );
    let page = h.push(18000, &third).expect("page");
    assert_eq!(page.regions.len(), 1, "region 9 absent");
    assert_eq!(h.whats(), [WHAT_MISSING_REGION]);
}

#[test]
fn region_introduced_by_rcs_is_unfilled_buffer_of_its_depth() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    // Region 0 is introduced unfilled (3x2 at 4 bits); region 1 is filled with
    // code 5 (black). An object writes only into region 1.
    let bytes = set(
        &[(0, 0, 0), (1, 0, 2)],
        PageState::ModeChange,
        10,
        &[
            region(COMPOSITION, 0, 3, 2, PixelDepth::Four, 0, None, vec![]),
            region(
                COMPOSITION,
                1,
                3,
                2,
                PixelDepth::Four,
                0,
                Some(5),
                vec![object_ref(1, 0, 0)],
            ),
        ],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Four,
            &[],
            &[&[run(1, 1)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &bytes).expect("mode change page");
    // §5.1.5, §5.4.3: no fill when the flag is clear; the new 4-bit buffer
    // starts at code 0 of the CLUT family.
    let zero = expected(0, &entries, PixelDepth::Four, 0);
    for y in 0..2 {
        for x in 0..3 {
            assert_eq!(
                rgba_at(&page.regions[0], x, y),
                zero,
                "region 0 unmodified ({x},{y})"
            );
        }
    }
    assert_eq!(rgba_at(&page.regions[1], 0, 0), red(&entries));
    assert_eq!(
        rgba_at(&page.regions[1], 1, 0),
        expected(0, &entries, PixelDepth::Four, 5)
    );
    assert_eq!(
        rgba_at(&page.regions[1], 2, 1),
        expected(0, &entries, PixelDepth::Four, 5)
    );
}

#[test]
fn region_fill_flag_fills_with_depth_code_before_objects() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            3,
            2,
            PixelDepth::Four,
            0,
            Some(1),
            vec![object_ref(1, 1, 0)],
        )],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Four,
            &[],
            &[&[run(2, 2)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &bytes).expect("page");
    let r = red(&entries);
    let g = expected(0, &entries, PixelDepth::Four, 2);
    assert_eq!(rgba_at(&page.regions[0], 0, 0), r);
    assert_eq!(rgba_at(&page.regions[0], 1, 0), g);
    assert_eq!(rgba_at(&page.regions[0], 2, 0), g);
    assert_eq!(rgba_at(&page.regions[0], 0, 1), r);
    // The object's top line repeats on the bottom field line (§7.2.5.1: a
    // bottom length of 0 repeats the top field).
    assert_eq!(rgba_at(&page.regions[0], 1, 1), g);
    assert_eq!(rgba_at(&page.regions[0], 2, 1), g);
}

#[test]
fn ods_is_drawn_at_every_rcs_reference_overwriting() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    // Object 1 (2x1, code 2 green) referenced at x=0 and x=2; object 2 (1x1,
    // code 1 red) written later at (1,0) overwrites the green pixel.
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            4,
            1,
            PixelDepth::Four,
            0,
            Some(4),
            vec![
                object_ref(1, 0, 0),
                object_ref(1, 2, 0),
                object_ref(2, 1, 0),
            ],
        )],
        &entries,
        &[
            &object_bytes(1, PixelDepth::Four, &[], &[&[run(2, 2)]], &[], false),
            &object_bytes(2, PixelDepth::Four, &[], &[&[run(1, 1)]], &[], false),
        ],
    );
    let page = h.push(9000, &bytes).expect("page");
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    assert_eq!(rgba_at(&page.regions[0], 1, 0), red(&entries));
    assert_eq!(
        rgba_at(&page.regions[0], 2, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    assert_eq!(
        rgba_at(&page.regions[0], 3, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
}

#[test]
fn normal_case_keeps_unmodified_pixels() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let epoch = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            4,
            2,
            PixelDepth::Four,
            0,
            Some(4),
            vec![object_ref(1, 0, 0)],
        )],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Four,
            &[],
            &[&[run(1, 1), run(2, 1)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &epoch).expect("page");
    for y in 0..2 {
        eprintln!(
            "dbg epoch row {y}: {:?}",
            (0..4)
                .map(|x| rgba_at(&page.regions[0], x, y))
                .collect::<Vec<_>>()
        );
    }
    let w = expected(0, &entries, PixelDepth::Four, 4);
    assert_eq!(rgba_at(&page.regions[0], 0, 0), red(&entries));
    assert_eq!(
        rgba_at(&page.regions[0], 1, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    assert_eq!(rgba_at(&page.regions[0], 2, 0), w);
    assert_eq!(rgba_at(&page.regions[0], 3, 1), w);

    // Normal case: an RCS without fill flag (its fill code 1 is ignored:
    // §5.1.5) references a new object id 2 (3x1, code 3 blue) at (1,1). Every
    // pixel it does not touch keeps its earlier code.
    let update = set(
        &[(0, 0, 0)],
        PageState::Normal,
        10,
        &[region(
            COMPOSITION,
            0,
            4,
            2,
            PixelDepth::Four,
            0,
            None,
            vec![object_ref(2, 1, 1)],
        )],
        &entries,
        &[&object_bytes(
            2,
            PixelDepth::Four,
            &[],
            &[&[run(3, 3)]],
            &[],
            false,
        )],
    );
    let page = h.push(12600, &update).expect("normal case shows");
    let b = expected(0, &entries, PixelDepth::Four, 3);
    let g2 = expected(0, &entries, PixelDepth::Four, 2);
    assert_eq!(rgba_at(&page.regions[0], 0, 0), red(&entries));
    assert_eq!(rgba_at(&page.regions[0], 1, 0), g2, "row 0 x=1 kept code 2");
    assert_eq!(rgba_at(&page.regions[0], 2, 0), w, "row 0 x=2 kept fill");
    assert_eq!(rgba_at(&page.regions[0], 3, 0), w);
    assert_eq!(
        rgba_at(&page.regions[0], 0, 1),
        red(&entries),
        "row 1 x=0 kept code 1 from the repeated top line"
    );
    assert_eq!(rgba_at(&page.regions[0], 1, 1), b);
    assert_eq!(rgba_at(&page.regions[0], 2, 1), b);
    assert_eq!(rgba_at(&page.regions[0], 3, 1), b);
    assert!(h.whats().is_empty());
}

#[test]
fn interlaced_fields_interleave_rows_and_bottom_zero_repeats_top() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    // 4x4 region, object 4x4: top field rows go to lines 0 and 2 (code 1 and
    // 2), bottom field rows to lines 1 and 3 (code 3 and 4).
    let top = [&[run(1, 4)][..], &[run(2, 4)][..]];
    let bottom = [&[run(3, 4)][..], &[run(4, 4)][..]];
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            4,
            4,
            PixelDepth::Four,
            0,
            Some(5),
            vec![object_ref(1, 0, 0)],
        )],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Four,
            &[],
            &top,
            &bottom,
            false,
        )],
    );
    let page = h.push(9000, &bytes).expect("page");
    let e = |code| expected(0, &entries, PixelDepth::Four, code);
    for x in 0..4 {
        assert_eq!(rgba_at(&page.regions[0], x, 0), e(1), "top line 0");
        assert_eq!(rgba_at(&page.regions[0], x, 1), e(3), "bottom line 1");
        assert_eq!(rgba_at(&page.regions[0], x, 2), e(2), "top line 2");
        assert_eq!(rgba_at(&page.regions[0], x, 3), e(4), "bottom line 3");
    }

    // Bottom field length 0: the top field rows repeat on the bottom lines.
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            4,
            4,
            PixelDepth::Four,
            0,
            Some(5),
            vec![object_ref(1, 0, 0)],
        )],
        &entries,
        &[&object_bytes(1, PixelDepth::Four, &[], &top, &[], false)],
    );
    let page = h.push(9000, &bytes).expect("page");
    assert_eq!(rgba_at(&page.regions[0], 0, 0), e(1));
    assert_eq!(
        rgba_at(&page.regions[0], 0, 1),
        e(1),
        "bottom repeats top row 0"
    );
    assert_eq!(rgba_at(&page.regions[0], 0, 2), e(2));
    assert_eq!(
        rgba_at(&page.regions[0], 0, 3),
        e(2),
        "bottom repeats top row 1"
    );
}

#[test]
fn ragged_right_edge_leaves_pixels_after_end_of_line_untouched() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    // 2x2 region filled white; each object line has one pixel of code 1 (red)
    // at x=0; x=1 of each line is after the end-of-line code, untouched.
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            2,
            PixelDepth::Four,
            0,
            Some(4),
            vec![object_ref(1, 0, 0)],
        )],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Four,
            &[],
            &[&[run(1, 1)], &[run(1, 1)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &bytes).expect("page");
    let r = red(&entries);
    let w = expected(0, &entries, PixelDepth::Four, 4);
    assert_ne!(r, w);
    assert_eq!(rgba_at(&page.regions[0], 0, 0), r);
    assert_eq!(rgba_at(&page.regions[0], 1, 0), w);
    assert_eq!(rgba_at(&page.regions[0], 0, 1), r);
    assert_eq!(rgba_at(&page.regions[0], 1, 1), w);
}

#[test]
fn non_modifying_colour_flag_leaves_code_1_pixels_untouched() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    // 4x1 filled white; object codes 1,2,1,3 with the flag: code 1 leaves the
    // white fill, codes 2 (green) and 3 (blue) are drawn.
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            4,
            1,
            PixelDepth::Four,
            0,
            Some(4),
            vec![object_ref(1, 0, 0)],
        )],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Four,
            &[],
            &[&[run(1, 1), run(2, 1), run(1, 1), run(3, 1)]],
            &[],
            true,
        )],
    );
    let page = h.push(9000, &bytes).expect("page");
    let w = expected(0, &entries, PixelDepth::Four, 4);
    assert_ne!(w, red(&entries), "code 1 is red in the CLUT, not the fill");
    assert_eq!(rgba_at(&page.regions[0], 0, 0), w, "code 1 non-modifying");
    assert_eq!(
        rgba_at(&page.regions[0], 1, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    assert_eq!(rgba_at(&page.regions[0], 2, 0), w, "code 1 non-modifying");
    assert_eq!(
        rgba_at(&page.regions[0], 3, 0),
        expected(0, &entries, PixelDepth::Four, 3)
    );
}

#[test]
fn object_depth_below_region_depth_uses_ods_map_table_over_default() {
    // 4-bit region, 2-bit object. The ODS map-table 2-to-4 sends code 1 to
    // CLUT entry 9; the §10.4 default sends `01` to `0111` (entry 7).
    let mut entries = four_bit_clut();
    entries.push(opaque(9, PixelDepth::Four, GREEN));
    entries.push(opaque(7, PixelDepth::Four, BLUE));
    let map = MapTable::TwoToFour(MapTable2To4::from_entries([0, 9, 9, 9]));
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            1,
            PixelDepth::Four,
            0,
            Some(0),
            vec![object_ref(1, 0, 0)],
        )],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Two,
            &[map],
            &[&[run(1, 2)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &bytes).expect("page");
    let mapped = expected(0, &entries, PixelDepth::Four, 9);
    assert_ne!(mapped, expected(0, &entries, PixelDepth::Four, 7));
    assert_eq!(rgba_at(&page.regions[0], 0, 0), mapped);
    assert_eq!(rgba_at(&page.regions[0], 1, 0), mapped);

    // Without a map table the §10.4 default applies: code 1 -> entry 7.
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            1,
            PixelDepth::Four,
            0,
            Some(0),
            vec![object_ref(1, 0, 0)],
        )],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Two,
            &[],
            &[&[run(1, 2)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &bytes).expect("page");
    assert_eq!(MapTable2To4::default_table().map(1), Some(7));
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &entries, PixelDepth::Four, 7)
    );
}

#[test]
fn object_depth_below_region_depth_two_to_eight_and_four_to_eight() {
    // 8-bit region; 4-bit object with an ODS 4-to-8 map table sending code 3
    // to 0x42; 2-bit object with an ODS 2-to-8 map table sending code 2 to
    // 0x99.
    let entries = vec![
        opaque(0x42, PixelDepth::Eight, GREEN),
        opaque(0xCC, PixelDepth::Eight, BLUE),
        opaque(0x99, PixelDepth::Eight, RED),
        opaque(0xFF, PixelDepth::Eight, WHITE),
    ];
    let mut four_to_eight = [0xCCu8; 16];
    four_to_eight[3] = 0x42;
    let maps = [
        MapTable::FourToEight(dvb_subtitle::MapTable4To8::from_entries(four_to_eight)),
        MapTable::TwoToEight(MapTable2To8::from_entries([0xFF, 0xFF, 0x99, 0xFF])),
    ];
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            1,
            PixelDepth::Eight,
            0,
            Some(0),
            vec![object_ref(1, 0, 0), object_ref(2, 1, 0)],
        )],
        &entries,
        &[
            &object_bytes(1, PixelDepth::Four, &[maps[0]], &[&[run(3, 1)]], &[], false),
            &object_bytes(2, PixelDepth::Two, &[maps[1]], &[&[run(2, 1)]], &[], false),
        ],
    );
    let page = h.push(9000, &bytes).expect("page");
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &entries, PixelDepth::Eight, 0x42)
    );
    assert_eq!(
        rgba_at(&page.regions[0], 1, 0),
        expected(0, &entries, PixelDepth::Eight, 0x99)
    );
}

#[test]
fn object_depth_above_region_depth_uses_clause_9_reduction() {
    // 4-bit region; 8-bit object codes 0xB4 = 1011 0100 and 0x4F = 0100 1111.
    // §9.3 8-to-4: bo1..4 = bi1..bi4 -> 1011 (11) and 0100 (4).
    let mut entries = four_bit_clut();
    entries.push(opaque(11, PixelDepth::Four, GREEN));
    entries.push(opaque(4, PixelDepth::Four, BLUE));
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            1,
            PixelDepth::Four,
            0,
            Some(0),
            vec![object_ref(1, 0, 0)],
        )],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Eight,
            &[],
            &[&[run(0xB4, 1), run(0x4F, 1)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &bytes).expect("page");
    let reduced = [
        dvb_subtitle::reduce_8_to_4(0xB4),
        dvb_subtitle::reduce_8_to_4(0x4F),
    ];
    assert_eq!(reduced, [11, 4]);
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &entries, PixelDepth::Four, 11)
    );
    assert_eq!(
        rgba_at(&page.regions[0], 1, 0),
        expected(0, &entries, PixelDepth::Four, 4)
    );

    // 2-bit region; 8-bit object codes 0xD0 = 1101 0000 and 0x80 = 1000 0000.
    // §9.2 8-to-2: bo1 = bi1, bo2 = bi2 | bi3 | bi4 -> 11 (3) and 10 (2).
    let entries2 = vec![
        opaque(2, PixelDepth::Two, WHITE),
        opaque(3, PixelDepth::Two, GREEN),
        opaque(0, PixelDepth::Two, BLACK),
        opaque(1, PixelDepth::Two, RED),
    ];
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            2,
            1,
            PixelDepth::Two,
            0,
            Some(0),
            vec![object_ref(1, 0, 0)],
        )],
        &entries2,
        &[&object_bytes(
            1,
            PixelDepth::Eight,
            &[],
            &[&[run(0xD0, 1), run(0x80, 1)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &bytes).expect("page");
    assert_eq!(
        [
            dvb_subtitle::reduce_8_to_2(0xD0),
            dvb_subtitle::reduce_8_to_2(0x80)
        ],
        [3, 2]
    );
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &entries2, PixelDepth::Two, 3)
    );
    assert_eq!(
        rgba_at(&page.regions[0], 1, 0),
        expected(0, &entries2, PixelDepth::Two, 2)
    );
}

#[test]
fn page_output_follows_pcs_region_list_order_and_omits_unlisted_regions() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let bytes = set(
        &[(2, 40, 100), (1, 10, 20)],
        PageState::ModeChange,
        10,
        &[
            region(COMPOSITION, 0, 2, 1, PixelDepth::Four, 0, Some(1), vec![]),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
            region(COMPOSITION, 2, 2, 1, PixelDepth::Four, 0, Some(3), vec![]),
        ],
        &entries,
        &[],
    );
    let page = h.push(9000, &bytes).expect("page");
    assert_eq!(page.regions.len(), 2, "region 0 is not listed in the PCS");
    assert_eq!((page.regions[0].x, page.regions[0].y), (40, 100));
    assert_eq!((page.regions[1].x, page.regions[1].y), (10, 20));
    assert_eq!((page.regions[0].width, page.regions[0].height), (2, 1));
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &entries, PixelDepth::Four, 3)
    );
    assert_eq!(
        rgba_at(&page.regions[1], 1, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    assert_eq!(
        (page.display.width, page.display.height),
        (720, 576),
        "no DDS: §5.1.3"
    );
}

#[test]
fn display_geometry_from_dds_window_offset_added() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let dds = AnySegment::DisplayDefinition(DisplayDefinitionSegment {
        page_id: COMPOSITION,
        dds_version_number: 0,
        reserved: 0,
        display_width: 1919,
        display_height: 1079,
        window: Some(DisplayWindow {
            horizontal_position_minimum: 100,
            horizontal_position_maximum: 1819,
            vertical_position_minimum: 50,
            vertical_position_maximum: 625,
        }),
        trailing: Vec::new(),
    });
    let bytes = pes_bytes(
        &[
            dds,
            pc(COMPOSITION, 10, PageState::ModeChange, &[(0, 20, 30)]),
            region(COMPOSITION, 0, 2, 1, PixelDepth::Four, 0, Some(1), vec![]),
            eds(COMPOSITION),
        ],
        &[&clut_bytes(COMPOSITION, 0, &entries)],
    );
    let page = h.push(9000, &bytes).expect("page");
    assert_eq!(
        (page.display.width, page.display.height),
        (1920, 1080),
        "size = max + 1 (Table 8)"
    );
    assert_eq!(
        (page.regions[0].x, page.regions[0].y),
        (120, 80),
        "window minimum added"
    );
}

#[test]
fn page_time_out_is_kept_until_a_pcs_redefines_it() {
    let mut h = Harness::new();
    let first = pes_bytes(
        &[
            pc(COMPOSITION, 25, PageState::ModeChange, &[]),
            eds(COMPOSITION),
        ],
        &[],
    );
    let page = h.push(9000, &first).expect("page");
    assert_eq!(page.pts, 9000);
    assert_eq!(page.time_out, Duration::from_secs(25));
    let update = pes_bytes(&[eds(COMPOSITION)], &[]);
    let page = h.push(12600, &update).expect("page update without PCS");
    assert_eq!(
        page.time_out,
        Duration::from_secs(25),
        "kept until redefined"
    );
    let redef = pes_bytes(
        &[pc(COMPOSITION, 7, PageState::Normal, &[]), eds(COMPOSITION)],
        &[],
    );
    let page = h.push(18000, &redef).expect("page");
    assert_eq!(page.time_out, Duration::from_secs(7));
}

#[cfg(feature = "std")]
#[test]
fn progressive_object_is_inflated_and_drawn() {
    use std::io::Write;
    let entries = four_bit_clut();
    let mut h = Harness::new();
    // 2x2 progressive block of 4-bit codes: rows [1,1] and [2,2], one code
    // per byte, PNG filter byte 0 before each row (Table 27 names the PNG
    // row-filtered zlib stream).
    let raw = [0u8, 1, 1, 0u8, 2, 2];
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(&raw).expect("compress");
    let compressed = enc.finish().expect("finish");
    let bytes = pes_bytes(
        &[
            pc(COMPOSITION, 10, PageState::ModeChange, &[(0, 0, 0)]),
            region(
                COMPOSITION,
                0,
                2,
                2,
                PixelDepth::Four,
                0,
                Some(0),
                vec![object_ref(1, 0, 0)],
            ),
            eds(COMPOSITION),
        ],
        &[
            &clut_bytes(COMPOSITION, 0, &entries),
            &super::decoder_support::progressive_bytes(1, 2, 2, &compressed),
        ],
    );
    let page = h.push(9000, &bytes).expect("page");
    assert_eq!(rgba_at(&page.regions[0], 0, 0), red(&entries));
    assert_eq!(rgba_at(&page.regions[0], 1, 0), red(&entries));
    assert_eq!(
        rgba_at(&page.regions[0], 0, 1),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    assert_eq!(
        rgba_at(&page.regions[0], 1, 1),
        expected(0, &entries, PixelDepth::Four, 2)
    );
}

#[cfg(not(feature = "std"))]
#[test]
fn progressive_object_is_inflated_and_drawn() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let bytes = pes_bytes(
        &[
            pc(COMPOSITION, 10, PageState::ModeChange, &[(0, 0, 0)]),
            region(
                COMPOSITION,
                0,
                2,
                2,
                PixelDepth::Four,
                0,
                Some(1),
                vec![object_ref(1, 0, 0)],
            ),
            eds(COMPOSITION),
        ],
        &[
            &clut_bytes(COMPOSITION, 0, &entries),
            &super::decoder_support::progressive_bytes(1, 2, 2, &[0x78, 0x9C]),
        ],
    );
    let page = h.push(9000, &bytes).expect("page still shown");
    assert_eq!(h.whats(), [WHAT_NO_STD]);
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        red(&entries),
        "fill only, object omitted"
    );
}

#[test]
fn character_object_is_damage_and_other_regions_still_render() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0), (1, 0, 2)],
        PageState::ModeChange,
        10,
        &[
            region(
                COMPOSITION,
                0,
                2,
                1,
                PixelDepth::Four,
                0,
                Some(1),
                vec![object_ref(7, 0, 0)],
            ),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
        ],
        &entries,
        &[&character_bytes(7, &[u16::from(b'A')])],
    );
    let page = h.push(9000, &bytes).expect("page still shown");
    assert_eq!(h.whats(), [WHAT_CHARACTER]);
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        red(&entries),
        "fill only, object omitted"
    );
    assert_eq!(
        rgba_at(&page.regions[1], 0, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
}

#[test]
fn missing_object_is_damage_and_other_regions_still_render() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0), (1, 0, 2)],
        PageState::ModeChange,
        10,
        &[
            region(
                COMPOSITION,
                0,
                2,
                1,
                PixelDepth::Four,
                0,
                Some(1),
                vec![object_ref(9, 0, 0)],
            ),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
        ],
        &entries,
        &[],
    );
    let page = h.push(9000, &bytes).expect("page still shown");
    assert_eq!(h.whats(), [WHAT_MISSING_OBJECT]);
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        red(&entries),
        "fill only, missing object"
    );
    assert_eq!(
        rgba_at(&page.regions[1], 1, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
}

#[test]
fn missing_region_is_damage_and_other_regions_still_render() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0), (5, 0, 2), (1, 0, 4)],
        PageState::ModeChange,
        10,
        &[
            region(COMPOSITION, 0, 2, 1, PixelDepth::Four, 0, Some(1), vec![]),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
        ],
        &entries,
        &[],
    );
    let page = h.push(9000, &bytes).expect("page still shown");
    assert_eq!(h.whats(), [WHAT_MISSING_REGION]);
    assert_eq!(page.regions.len(), 2, "regions 0 and 1 only, in PCS order");
    assert_eq!((page.regions[0].x, page.regions[0].y), (0, 0));
    assert_eq!((page.regions[1].x, page.regions[1].y), (0, 4));
    assert_eq!(rgba_at(&page.regions[0], 0, 0), red(&entries));
    assert_eq!(
        rgba_at(&page.regions[1], 0, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
}

#[test]
fn clut_without_a_cds_renders_clause_10_defaults_at_the_region_depth() {
    // §10.0: default contents apply to every CLUT family until a
    // CLUT_definition_segment redefines them; 7.2.4 NOTE 5: every CLUT has
    // default contents. Region 0 uses CLUT family 7 (no CDS anywhere) at 4
    // bits, filled code 5; region 1 uses family 0 with the test CLUT.
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0), (1, 0, 2)],
        PageState::ModeChange,
        10,
        &[
            region(COMPOSITION, 0, 2, 1, PixelDepth::Four, 7, Some(5), vec![]),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
        ],
        &entries,
        &[],
    );
    let page = h.push(9000, &bytes).expect("page shown");
    assert!(h.whats().is_empty(), "a CLUT with no CDS is not damage");
    assert_eq!(page.regions.len(), 2);
    assert_eq!((page.regions[0].x, page.regions[0].y), (0, 0));
    let defaults = dvb_subtitle::default_clut_16_rgba(5);
    assert_eq!(rgba_at(&page.regions[0], 0, 0), defaults);
    assert_eq!(rgba_at(&page.regions[0], 1, 0), defaults);
    assert_eq!(
        rgba_at(&page.regions[1], 0, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
}

#[test]
fn region_past_the_display_is_damage_and_other_regions_still_render() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    // No DDS: the display is 720x576. Region 0 at x=719 with width 2 extends
    // past x=719; region 1 at (0,16) fits; region 2 at y=575 with height 2
    // extends past line 575.
    let bytes = set(
        &[(0, 719, 0), (1, 0, 16), (2, 0, 575)],
        PageState::ModeChange,
        10,
        &[
            region(COMPOSITION, 0, 2, 1, PixelDepth::Four, 0, Some(1), vec![]),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
            region(COMPOSITION, 2, 1, 2, PixelDepth::Four, 0, Some(3), vec![]),
        ],
        &entries,
        &[],
    );
    let page = h.push(9000, &bytes).expect("page still shown");
    assert_eq!(
        h.whats(),
        [WHAT_REGION_OUTSIDE_DISPLAY, WHAT_REGION_OUTSIDE_DISPLAY]
    );
    assert_eq!(page.regions.len(), 1);
    assert_eq!((page.regions[0].x, page.regions[0].y), (0, 16));
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    assert_eq!(
        rgba_at(&page.regions[0], 1, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
}

#[test]
fn oversize_region_is_damage_not_alloc() {
    let entries = four_bit_clut();
    let limits = DecoderLimits::for_profile(broadcast_core::Profile::Device)
        .with_max_region_bytes(64)
        .with_max_regions(16)
        .with_max_cluts(16);
    let mut h = Harness::with_limits(&limits);
    // Region 0: 65535x65535 at 8 bits (4 GiB); region 1: 2x1 at 4 bits.
    let bytes = set(
        &[(0, 0, 0), (1, 0, 2)],
        PageState::ModeChange,
        10,
        &[
            region(
                COMPOSITION,
                0,
                65535,
                65535,
                PixelDepth::Eight,
                0,
                None,
                vec![],
            ),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
        ],
        &entries,
        &[],
    );
    // Collect outside the measured window; measure only `apply`.
    let set = super::decoder_support::completed(&mut h.collector, 9000, &bytes);
    let mut decoder = Decoder::new(pages(), &limits);
    let before = test_alloc::ThreadCapped::<LIVE_BUDGET>::live();
    test_alloc::ThreadCapped::<LIVE_BUDGET>::reset_peak();
    let page = decoder.apply(&set);
    let peak = test_alloc::ThreadCapped::<LIVE_BUDGET>::peak();
    // The one kept region is 2x1 RGBA (8 bytes colour + the Vecs around it);
    // anything near 4 GiB would abort under the budget or show in the peak.
    assert!(
        peak.saturating_sub(before) <= 1 << 16,
        "no allocation near 4 GiB: peak {} over live {before}",
        peak - before
    );
    let page = page.expect("page still shown");
    assert_eq!(page.regions.len(), 1);
    assert_eq!((page.regions[0].x, page.regions[0].y), (0, 2));
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    assert_eq!(
        rgba_at(&page.regions[0], 1, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
    let mut damage = Vec::new();
    decoder.take_damage(&mut damage);
    let whats: Vec<&'static str> = damage.iter().map(Damage::what).collect();
    assert_eq!(whats, [WHAT_REGION_TOO_LARGE]);
}

#[test]
fn region_count_and_clut_count_limits_are_damage() {
    let entries = four_bit_clut();
    let limits = DecoderLimits::for_profile(broadcast_core::Profile::Device)
        .with_max_region_bytes(1 << 20)
        .with_max_regions(1)
        .with_max_cluts(1);
    let mut h = Harness::with_limits(&limits);
    let bytes = pes_bytes(
        &[
            pc(
                COMPOSITION,
                10,
                PageState::ModeChange,
                &[(0, 0, 0), (1, 0, 2)],
            ),
            region(COMPOSITION, 0, 2, 1, PixelDepth::Four, 0, Some(1), vec![]),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
            eds(COMPOSITION),
        ],
        &[
            &clut_bytes(COMPOSITION, 0, &entries),
            &clut_bytes(COMPOSITION, 1, &entries),
        ],
    );
    let page = h.push(9000, &bytes).expect("page still shown");
    assert_eq!(page.regions.len(), 1);
    assert_eq!(rgba_at(&page.regions[0], 0, 0), red(&entries));
    assert_eq!(h.whats(), [WHAT_TOO_MANY_REGIONS, WHAT_TOO_MANY_CLUTS]);
}

#[test]
fn invalid_region_size_or_depth_is_damage_and_other_regions_still_render() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let mut bad_depth = region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(1), vec![]);
    if let AnySegment::RegionComposition(rcs) = &mut bad_depth {
        rcs.region_depth = dvb_subtitle::RegionDepth::Reserved0;
    }
    let bytes = pes_bytes(
        &[
            pc(
                COMPOSITION,
                10,
                PageState::ModeChange,
                &[(0, 0, 0), (1, 0, 2), (2, 0, 4)],
            ),
            region(COMPOSITION, 0, 0, 1, PixelDepth::Four, 0, Some(1), vec![]),
            bad_depth,
            region(COMPOSITION, 2, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
            eds(COMPOSITION),
        ],
        &[&clut_bytes(COMPOSITION, 0, &entries)],
    );
    let page = h.push(9000, &bytes).expect("page still shown");
    assert_eq!(
        h.whats(),
        [WHAT_INVALID_REGION_SIZE, WHAT_INVALID_REGION_DEPTH]
    );
    assert_eq!(page.regions.len(), 1);
    assert_eq!((page.regions[0].x, page.regions[0].y), (0, 4));
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
}

#[test]
fn object_position_outside_the_region_is_damage_and_other_regions_still_render() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let bytes = set(
        &[(0, 0, 0), (1, 0, 2)],
        PageState::ModeChange,
        10,
        &[
            region(
                COMPOSITION,
                0,
                2,
                1,
                PixelDepth::Four,
                0,
                Some(1),
                vec![object_ref(1, 2, 0)],
            ),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
        ],
        &entries,
        &[&object_bytes(
            1,
            PixelDepth::Four,
            &[],
            &[&[run(3, 1)]],
            &[],
            false,
        )],
    );
    let page = h.push(9000, &bytes).expect("page still shown");
    assert_eq!(h.whats(), [WHAT_INVALID_OBJECT_POSITION]);
    assert_eq!(
        rgba_at(&page.regions[0], 0, 0),
        red(&entries),
        "object omitted, fill kept"
    );
    assert_eq!(
        rgba_at(&page.regions[1], 1, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
}

#[test]
fn reserved_object_coding_method_is_damage_and_other_regions_still_render() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let mut reserved = vec![0x0F, 0x13];
    reserved.extend_from_slice(&COMPOSITION.to_be_bytes());
    reserved.extend_from_slice(&3u16.to_be_bytes());
    reserved.extend_from_slice(&1u16.to_be_bytes());
    reserved.push(0x03 << 2);
    let bytes = set(
        &[(0, 0, 0), (1, 0, 2)],
        PageState::ModeChange,
        10,
        &[
            region(
                COMPOSITION,
                0,
                2,
                1,
                PixelDepth::Four,
                0,
                Some(1),
                vec![object_ref(1, 0, 0)],
            ),
            region(COMPOSITION, 1, 2, 1, PixelDepth::Four, 0, Some(2), vec![]),
        ],
        &entries,
        &[&reserved],
    );
    let page = h.push(9000, &bytes).expect("page still shown");
    assert_eq!(h.whats(), [WHAT_RESERVED_CODING]);
    assert_eq!(rgba_at(&page.regions[0], 0, 0), red(&entries), "fill only");
    assert_eq!(
        rgba_at(&page.regions[1], 0, 0),
        expected(0, &entries, PixelDepth::Four, 2)
    );
}

#[test]
fn screen_size_without_dds_is_720_by_576() {
    let entries = four_bit_clut();
    let mut h = Harness::new();
    let no_dds = set(
        &[(0, 719, 575)],
        PageState::ModeChange,
        10,
        &[region(
            COMPOSITION,
            0,
            1,
            1,
            PixelDepth::Four,
            0,
            Some(1),
            vec![],
        )],
        &entries,
        &[],
    );
    let page = h.push(9000, &no_dds).expect("region inside 720x576");
    assert_eq!((page.display.width, page.display.height), (720, 576));
    assert!(h.whats().is_empty());
}

#[test]
fn decoder_holds_no_memory_across_a_thousand_real_display_sets() {
    // The m6 capture's intact subtitle PES (page_id 1: DDS, PCS, EDS),
    // pushed 1000 times through the collector and the decoder at
    // successive PTS values: a decoder running on a live stream must not
    // leak per set. Live heap bytes after the last set must not exceed the
    // live bytes after the 10th set plus a small constant: the decoder state
    // is bounded by the epoch's regions (replaced on each mode change) and
    // the constant covers Vec growth slack in the collector's own fields.
    const SETS: u64 = 1000;
    const WARMUP: u64 = 10;
    /// Slack above the warm-up baseline: one PES field copy and allocator
    /// bookkeeping, far below one set's bytes.
    const SLACK: usize = 16 * 1024;
    let pes = super::fixture_subtitle::subtitle_pes_of(
        "ts/m6-single.ts",
        super::fixture_subtitle::SUBTITLE_PID,
    );
    let field = pes.first().expect("m6 has an intact subtitle PES");
    let bytes = field.1.clone();
    let pages = ServicePages {
        composition_page_id: 1,
        ancillary_page_id: 0xFFFF,
    };
    let limits = DecoderLimits::for_profile(broadcast_core::Profile::Device);
    let mut collector = DisplaySetCollector::new(pages);
    let mut decoder = Decoder::new(pages, &limits);
    let mut damage: Vec<Damage> = Vec::new();
    let mut after_warmup = 0usize;
    for i in 0..SETS {
        let pts = 9000 + i * 3600;
        let parsed = super::decoder_support::field(&bytes);
        if let Some(set) = collector.push(pts, &parsed) {
            let page = decoder.apply(&set);
            let _ = page;
        }
        decoder.take_damage(&mut damage);
        damage.clear();
        if i + 1 == WARMUP {
            after_warmup = test_alloc::ThreadCapped::<LIVE_BUDGET>::live();
        }
    }
    // Flush any set still open.
    if let Some(set) = collector.finish() {
        let _ = decoder.apply(&set);
    }
    let after_all = test_alloc::ThreadCapped::<LIVE_BUDGET>::live();
    assert!(
        after_all <= after_warmup + SLACK,
        "leak: live {after_all} bytes after {SETS} sets vs {after_warmup} after {WARMUP} (slack {SLACK})"
    );
}

#[test]
fn decoder_holds_no_memory_across_a_thousand_real_display_sets_with_objects() {
    // The same gate over a real display set that carries ODS objects and
    // renders pixels: the France TNT 0x24 component (PID 0x0096, pages 1/1)
    // from the private capture; its 19 subtitle PES fields are replayed
    // repeatedly at fresh PTS values until 1000 display sets have been
    // decoded. The first page must render > 1000 non-transparent pixels, so
    // the object decode path really runs. Live heap bytes after the last set
    // must not exceed the live bytes after the 10th set plus the same slack.
    const SETS: usize = 1000;
    const WARMUP: usize = 10;
    const SLACK: usize = 16 * 1024;
    const PATH: &str = "ts/france-tnt-uhf32-si-audio.ts";
    if super::fixture_subtitle::capture_bytes(PATH).is_none() {
        eprintln!(
            "SKIP decoder_holds_no_memory_across_a_thousand_real_display_sets_with_objects: \
             private fixture `{PATH}` not available"
        );
        return;
    }
    let pes: Vec<Vec<u8>> = super::fixture_subtitle::subtitle_pes_of(PATH, 0x0096)
        .into_iter()
        .map(|(_, payload)| payload)
        .collect();
    assert!(!pes.is_empty(), "France TNT 0x24 carries subtitle PES");
    let pages = ServicePages {
        composition_page_id: 1,
        ancillary_page_id: 1,
    };
    let limits = DecoderLimits::for_profile(broadcast_core::Profile::Device);
    let mut collector = DisplaySetCollector::new(pages);
    let mut decoder = Decoder::new(pages, &limits);
    let mut damage: Vec<Damage> = Vec::new();
    let mut after_warmup = 0usize;
    let mut sets = 0usize;
    let mut rendered_non_transparent = 0usize;
    let mut pts = 9000u64;
    'outer: for round in 0.. {
        for bytes in &pes {
            let parsed = super::decoder_support::field(bytes);
            if let Some(set) = collector.push(pts, &parsed) {
                if let Some(page) = decoder.apply(&set)
                    && round == 0
                    && rendered_non_transparent == 0
                {
                    rendered_non_transparent = page
                        .regions
                        .iter()
                        .flat_map(|r| r.rgba.chunks_exact(4))
                        .filter(|p| p[3] != 0)
                        .count();
                }
                sets += 1;
                if sets == WARMUP {
                    after_warmup = test_alloc::ThreadCapped::<LIVE_BUDGET>::live();
                }
                if sets == SETS {
                    break 'outer;
                }
            }
            decoder.take_damage(&mut damage);
            damage.clear();
            pts += 3600;
        }
    }
    assert!(
        rendered_non_transparent > 1000,
        "the France TNT set renders object pixels: {rendered_non_transparent} non-transparent"
    );
    let after_all = test_alloc::ThreadCapped::<LIVE_BUDGET>::live();
    assert!(
        after_all <= after_warmup + SLACK,
        "leak: live {after_all} bytes after {sets} sets vs {after_warmup} after {WARMUP} (slack {SLACK})"
    );
}
