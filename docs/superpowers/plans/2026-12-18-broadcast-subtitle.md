# broadcast-subtitle Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn timed subtitle PES data (DVB bitmap, EN 300 743; teletext, EN 300 706 via EN 300 472) into "what is on screen, and when" events for a player.

**Architecture:** The display-set state machine and compositing live in a new `dvb-subtitle` module `decoder`. The teletext page logic stays in `dvb-vbi` (`PageAssembler::push -> Option<CompletedPage>` and `styled_rows`, which the #5047 dvb-vbi lane is adding). A new sans-IO crate, `broadcast-subtitle`, chooses one of the two decoders from the PMT signalling and emits one event vocabulary.

**Tech Stack:** Rust, `no_std` + `alloc`. `broadcast-core` provides `Damage`. `flate2` is the workspace's one compression crate; it is used behind `std` only, for the progressive pixel block.

**Spec:** `docs/superpowers/specs/2026-12-18-broadcast-subtitle-design.md`. Oracles live in `private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`:
- `05-subtitle-decoder-model-and-8-3-8-4.md`: §5 and §8.3-8.4;
- `09-0-*`, `36`-`41`: the §9 reductions and the §10 defaults;
- `09`, `11`, `16`, `17`, `20`-`27`: the segments.

For teletext: `private/specs-verified/dvb/timed-metadata/teletext-spacing-attributes.md` and `teletext-subtitles.md`.

## Global Constraints

- Starts only after these are merged:
  - #5045, which provides the resolved CLUT that starts at the §10 defaults, the typed `MapTable2To4`/`MapTable2To8`/`MapTable4To8`, the §9 reductions and the pixel encoder;
  - the dvb-vbi lane (`CompletedPage`, `StyledRow`).

  Use the names those branches committed. Where this plan says `Clut` it means #5045's resolved-CLUT type.
- No library-chosen limits. `DecoderLimits` and `SubtitleLimits` have no `Default`, and no `MAX_*`/`DEFAULT_*` constant without a spec citation (`no_library_limits` guard).
- `transmux` does not change, and is not a dependency of either crate.
- No second teletext page decoder.
- Best effort. Refuse only lost framing. An undefined CLUT entry, a missing object, region or CLUT, a region outside the display, or an over-limit allocation is reported as `broadcast_core::damage::Damage`. Only the affected item is omitted, and nothing is painted as something plausible.
- PTS is `u64`, 90 kHz, 33-bit. All wrap arithmetic goes through `broadcast_common::clock33` (`clock33` guard). No clock reads.
- Bitmaps in `broadcast-subtitle` events are premultiplied RGBA8. `dvb-subtitle`'s `decoder` outputs straight RGBA (`ClutEntry::rgba` convention).
- Every new public enum gets `name()` + `impl_spec_display!` + `#[non_exhaustive]`. No magic numbers outside tests. No `unwrap`/`expect`/`panic!` outside tests. No `#[allow]`.
- Fixtures load only through `test_fixtures`. Private captures skip loudly with `SKIP_PRIVATE_FIXTURES=1`. Reassemble PES only from continuity-consecutive packets; after #5048 merges, that means through `PesAssembler`.
- Every gate runs with `RUSTFLAGS="-D warnings"`: nextest (with and without `SKIP_PRIVATE_FIXTURES=1`), `--no-default-features`, clippy `--all-targets`, fmt, workspace-guards, citations, doc `-D warnings`, `tools/gen-crate-index.py --check`, `tools/check-bare-features.sh`.

## Review Focus

1. **Mid-epoch join.** A stream starts on a "normal case" display set. It shows nothing and reports no damage until the first acquisition point or mode change (§5.1.1). Covered by Task 2, test `joins_at_acquisition_point_only`.
2. **A display set split across PES.** Two PES with the same PTS and no EDS between them form one display set and give one `Show` (§5.1.2, §6.2). Covered by Task 1, test `same_pts_pes_are_one_display_set`.
3. **33-bit PTS wrap between display sets.** A display set completes on "a different PTS", not on "a larger PTS", so a wrap neither merges nor reorders sets (§8.3 allows PCR discontinuities). Covered by Task 1, test `pts_wrap_completes_previous_set`.
4. **Cumulative regions.** A normal-case set redraws one object. Every other pixel of the region keeps its earlier value (§5.3, §8.4.3). Covered by Task 2, test `normal_case_keeps_unmodified_pixels`.
5. **Hostile sizes.** An RCS of 65535×65535 at 8 bits is over `max_region_bytes`. It reports damage, allocates nothing, and the rest of the page still renders. Covered by Task 2, test `oversize_region_is_damage_not_alloc`.

---

### Task 0: Transcriptions (done before this plan)

Committed to private:
- `3c05dc8`: Table 35, §9, §10.
- `f150f87`/`5eba202`: EN 300 706 Table 26 and §7.2.1.
- `877939a`: EN 300 743 §5 and §8.3-8.4.

Pinned on this branch. No work remains.

### Task 1: dvb-subtitle display-set collection

**Files:**
- Create: `dvb-subtitle/src/decoder/mod.rs`, `dvb-subtitle/src/decoder/display_set.rs`
- Modify: `dvb-subtitle/src/lib.rs` (export `decoder`)
- Test: `dvb-subtitle/tests/it/decoder_display_set.rs` (register it in `tests/it/main.rs`)

**Interfaces:**
- Produces:
  - `pub struct ServicePages { pub composition_page_id: u16, pub ancillary_page_id: u16 }`.
  - `pub struct DisplaySet<'a> { pub pts: u64, pub segments: Vec<AnySegment<'a>> }`, borrowing from the fed PES data. If the borrow makes the API awkward, an owned form is acceptable; whichever form is chosen, Task 2 consumes the same type.
  - `DisplaySetCollector::new(pages: ServicePages)`.
  - `fn push(&mut self, pts: u64, field: &PesDataField<'_>) -> Option<OwnedDisplaySet>`: returns the set that this push completed.
  - `fn finish(&mut self) -> Option<OwnedDisplaySet>`.

Rules, with the §5.1.2, §6.2 and §8.2 citations in the module doc:
- Keep only the segments whose `page_id` is the composition or ancillary page.
- A set completes at an end-of-display-set segment, or when a PES carries a different PTS. The previous set is returned and the new PES starts the next one.
- A set may have no PCS. It is then a page update (§5.1.1).

- [ ] Step 1: Write the tests (they fail):
  - `same_pts_pes_are_one_display_set`: two PES at PTS 9000, each carrying half of the segments, then a PES at 12600. The second push returns `None`; the third returns one set holding every segment of both halves.
  - `eds_completes_immediately`: the push of the PES that contains the EDS returns the set.
  - `pts_wrap_completes_previous_set`: pushes at `(1<<33)-100`, then `50`, return the first set on the second push.
  - `other_page_ids_are_dropped`.
  - `ancillary_segments_join_the_set`.
- [ ] Step 2: `cargo nextest run -p dvb-subtitle --all-features --locked decoder_display_set` fails.
- [ ] Step 3: Implement.
- [ ] Step 4: The tests pass, and the full dvb-subtitle gate passes.
- [ ] Step 5: Commit `feat(dvb-subtitle): display-set collection for one subtitle service (EN 300 743 §5.1.2) (#5047)`.

### Task 2: dvb-subtitle epoch state and region rendering

**Files:**
- Create: `dvb-subtitle/src/decoder/state.rs`, `dvb-subtitle/src/decoder/render.rs`
- Test: `dvb-subtitle/tests/it/decoder_state.rs`

**Interfaces:**
- Consumes: Task 1's `OwnedDisplaySet`; #5045's `Clut`, the map tables, the §9 reductions, and `PixelRunIter`.
- Produces:
  - `pub struct DecoderLimits { pub max_region_bytes: usize, pub max_regions: usize, pub max_cluts: usize }`: plain literal fields, `#[non_exhaustive]` with a `new(..)` constructor (workspace limits convention), no `Default`.
  - `pub struct Decoder`, with `fn new(pages: ServicePages, limits: &DecoderLimits) -> Self`.
  - `fn apply(&mut self, set: &OwnedDisplaySet) -> Option<Page>`, which returns `None` before acquisition.
  - `fn take_damage(&mut self, out: &mut Vec<Damage>)`.
  - `pub struct Page { pub pts: u64, pub time_out: Duration, pub display: DisplayGeometry, pub regions: Vec<PageRegion> }`.
  - `pub struct PageRegion { pub x: u16, pub y: u16, pub width: u16, pub height: u16, pub rgba: Vec<u8> }`: straight RGBA, `x`/`y` absolute (DDS window offset added), row-major.
  - `pub struct DisplayGeometry { pub width: u16, pub height: u16 }`: the DDS display size, or 720×576 when there is no DDS (§5.1.3).

Behaviour (each is one test, with expected values computed from the spec in the test):

| Rule | Source |
|---|---|
| Not acquired + normal case or no PCS → `None`, no damage | §5.1.1 |
| Mode change → drop every region, CLUT and pixel buffer, then apply | §5.1.0, §5.2.0 |
| Acquisition point → when not acquired, acts as a mode change; when acquired, region/CLUT definitions refresh and memory does not change | §5.1.1 |
| Region introduced by an RCS: buffer of width×height codes at its depth, not filled | §5.1.5, §5.4.3 |
| `region_fill_flag` → fill with the region's depth code before objects | §5.1.5, §5.4.3 |
| ODS drawn at every RCS reference to its object_id, overwriting | §5.4.5, §8.4.3 |
| Interlaced: top field rows 0,2,4..., bottom rows 1,3,5...; bottom length 0 → top repeated | Table 17 semantics |
| Ragged right edge: pixels after end of line untouched | §5.4.5 |
| `non_modifying_colour_flag` → code 1 leaves the pixel untouched | §7.2.5 |
| Object depth below region depth → map table (ODS map-table sub-block overrides the §10 default for that object); above region depth → §9 reduction | Figure 8, §9, §10 |
| Page output: the PCS region list in order, each region resolved through its CLUT at region depth; regions not listed are not shown | §5.1.4 |
| `page_time_out` seconds → `time_out`, kept until a PCS redefines it | §7.2.2 |
| Progressive object (method 2): inflate with `flate2` under `std`, Table 27 size checks (#5045); without `std` → damage, object omitted | §7.2.5.3 |
| Character object (method 1) → damage, omitted | §5.4.6, Table 35 "Undefined" |
| Missing region/CLUT/object, region past the display, over-limit allocation → damage, only that item omitted | design anti-goal |

- [ ] Step 1: Write the tests (they fail). Use one row per table rule above, plus the Review Focus tests `joins_at_acquisition_point_only`, `normal_case_keeps_unmodified_pixels` and `oversize_region_is_damage_not_alloc`. Build segments with the crate's serializers (and #5045's pixel encoder). No hand-written bytes.
- [ ] Step 2: The tests fail.
- [ ] Step 3: Implement.
- [ ] Step 4: The tests pass, and the full dvb-subtitle gate passes (including `--no-default-features`).
- [ ] Step 5: Commit `feat(dvb-subtitle): epoch state machine and region rendering (EN 300 743 §5, §9, §10) (#5047)`.

### Task 3: dvb-subtitle decoder on real captures

**Files:**
- Test: `dvb-subtitle/tests/it/decoder_capture.rs`
- Create: `dvb-subtitle/examples/decode_display_set.rs` (writes one decoded page as a PAM file to a path given by flag), `dvb-subtitle/examples/object_runs.rs` (prints the runs of one object)

**Interfaces:**
- Consumes: Tasks 1-2, and `fixture_subtitle::subtitle_pes_counted`, or `PesAssembler` once #5048 has merged.

Steps:
- [ ] Step 1: Write `m6_pages_render` (`ts/m6-single.ts`, PID 0x008C, composition page from its PMT subtitling descriptor) and `france_tnt_pages_render` (private `ts/france-tnt-uhf32-si-audio.ts`, one 0x14 PID and one 0x24 PID). Pin, as literals:
  - the number of pages;
  - each page's PTS, region rectangles and display size;
  - an FNV-1a 64 hash of each region's RGBA;
  - the damage count.

  At least one region per capture must have more than 1000 non-transparent pixels. Write the literals only after you have viewed the PAM output of the example and checked that it is legible subtitle text. Record that check in the test doc.
- [ ] Step 2: Run both examples through `tools/run-examples.sh`; they run.
- [ ] Step 3: Commit `test(dvb-subtitle): decoder goldens on real captures, two examples (#5047)`.

### Task 4: broadcast-subtitle crate skeleton and source selection

**Files:**
- Create: `broadcast-subtitle/{Cargo.toml, README.md, CHANGELOG.md, src/lib.rs, src/source.rs, src/limits.rs, src/error.rs}`
- Modify:
  - root `Cargo.toml` members;
  - `workspace-guards/tests/guards/*_data.rs` (one line per applicable table);
  - `docs/CRATES.md` (generated);
  - `.github/workflows/release-broadcast-subtitle.yml`, copied from another independent crate's lane with tag `broadcast-subtitle-v*`.
- Test: `broadcast-subtitle/tests/it/source.rs`

**Interfaces:**
- Produces:
  - `pub enum SubtitleSource { Dvb { composition_page_id: u16, ancillary_page_id: u16 }, Teletext { magazine: u8, page: u8 } }`, with constructors `from_subtitling_descriptor_entry(&dvb_si::…)` and `from_teletext_descriptor_entry(&dvb_si::…)`. Only teletext_type 0x02 and 0x05 (subtitle pages) are accepted; anything else returns `Error::NotSubtitles`. Magazine 0 in the descriptor means 8 (EN 300 468 teletext_descriptor semantics; cite it).
  - `pub struct SubtitleLimits { pub max_region_bytes: usize, pub max_regions: usize, pub max_cluts: usize, pub max_pending_events: usize }`, with no `Default`.
  - `pub enum Error { Full, NotSubtitles }`.

Steps:
- [ ] Step 1: Write the tests: a descriptor-entry round trip for each source, rejection of teletext type 0x01, and magazine 0 → 8.
- [ ] Step 2: The tests fail.
- [ ] Step 3: Implement. `no_std` + `alloc`. Depends on `broadcast-core`, `broadcast-common`, `dvb-subtitle`, `dvb-vbi` (`teletext`) and `dvb-si` (`default-features = false`).
- [ ] Step 4: Gates pass, including workspace-guards `table_covers_every_workspace_member`, dep_policy and `gen-crate-index.py --check`.
- [ ] Step 5: Commit `feat(broadcast-subtitle): new crate, subtitle source selection from PMT descriptors (#5047)`.

### Task 5: broadcast-subtitle DVB and teletext event paths

**Files:**
- Create: `broadcast-subtitle/src/decoder.rs`, `broadcast-subtitle/src/event.rs`
- Test: `broadcast-subtitle/tests/it/events.rs`

**Interfaces:**
- Consumes:
  - Task 2's `Decoder`/`Page`;
  - `dvb_vbi` PES data-field parse, `PageAssembler::push -> Option<CompletedPage>`, and `StyledRow`.
- Produces:
  - `SubtitleDecoder::new(source: SubtitleSource, limits: &SubtitleLimits) -> Self`.
  - `push_pes(&mut self, pts: u64, data: &[u8]) -> Result<(), Error>`: `Err(Error::Full)` when `max_pending_events` events are pending; the state is unchanged.
  - `poll(&mut self) -> Option<SubtitleEvent>`.
  - `finish(&mut self)`.
  - `take_damage(&mut self) -> Vec<Damage>`.
  - `pub enum SubtitleEvent { Show { pts: u64, timeout: Option<Duration>, display: DisplaySize, items: Vec<Item> }, Clear { pts: u64 } }`.
  - `pub enum Item { Bitmap { x: u16, y: u16, width: u16, height: u16, rgba: Vec<u8> /* premultiplied */ }, TextRow { row: u8, double_height: bool, spans: Vec<Span> } }`.
  - `Span` mirrors dvb-vbi's styled span: column, content, colours, flash, conceal. Reuse dvb-vbi's types where they are already public; do not redefine them.

Mapping (one test each):
- A DVB `Page` with at least one region gives `Show`, with `timeout = Some(time_out)` and premultiplied pixels. Check: alpha 128 over (255,0,0) gives (128,0,0,128).
- A DVB `Page` with no regions gives `Clear`.
- A teletext `CompletedPage` of the source's page:
  - C10 inhibit gives nothing;
  - no rows (a C4 erase, or an empty page) gives `Clear`;
  - otherwise `Show { timeout: None, items: TextRow… }`, at the PTS of the PES that completed the page.
- Pages of other magazines or pages give nothing.
- `push_pes` with a `data_identifier` that does not match the source's format reports damage and changes nothing.

Steps:
- [ ] Step 1: Write the tests above, plus `full_is_backpressure_not_drop`: with `max_pending_events = 1`, the second completing push returns `Err(Full)`; after `poll`, the same push succeeds and its event arrives.
- [ ] Step 2: The tests fail.
- [ ] Step 3: Implement.
- [ ] Step 4: Gates pass.
- [ ] Step 5: Commit `feat(broadcast-subtitle): one event API over DVB bitmap and teletext subtitles (#5047)`.

### Task 6: broadcast-subtitle goldens, fuzz, examples, release docs

**Files:**
- Test: `broadcast-subtitle/tests/it/golden_dvb.rs`, `golden_teletext.rs`
- Create: `fuzz/fuzz_targets/subtitle_decoder.rs` (+ `fuzz/Cargo.toml` entry), `broadcast-subtitle/examples/{dump_events.rs, first_show_pam.rs}`
- Modify: README coverage, CHANGELOG `[Unreleased]`, `docs/release-notes/` per `docs/RELEASE-DOCS.md`, `docs/CRATE-ACCEPTANCE.md` checklist items

Steps:
- [ ] Step 1: Write the goldens. They pin the event sequence:
  - DVB: `m6-single.ts`, and France TNT (private). For each `Show`: pts, timeout, every rectangle and an FNV-1a 64 hash of the premultiplied RGBA.
  - Teletext: Hot Bird `hotbird-mhp-si.ts` (private), PID 0x6F3 page 770 and PID 0x653 page 774. For each event: pts and each row's span texts and colours.
  - At least 20 Shows per teletext page.
  - DVB pixel hashes must equal Task 3's hashes after premultiplication; a test asserts this.
- [ ] Step 2: Fuzz target: arbitrary `(pts, bytes)` pairs into `push_pes` for both source kinds, with small limits. It must not panic, and the bytes held must stay under the limits. Run it for 60 s locally and record the run count in the PR.
- [ ] Step 3: Examples run under `tools/run-examples.sh`.
- [ ] Step 4: Full workspace gate (the land.sh gate set).
- [ ] Step 5: Commit `test(broadcast-subtitle): real-capture event goldens, fuzz target, examples, release docs (#5047)`.

## Self-review notes

- Spec coverage. Each item maps to a task:
  - decoder module: Tasks 1-3;
  - styled rows: the dvb-vbi lane (prerequisite);
  - facade, events, PTS stamping, timeout and Clear: Task 5;
  - limits: Tasks 2 and 4;
  - Full back-pressure: Task 5;
  - premultiplied output: Task 5;
  - new-crate bar: Tasks 4 and 6;
  - progressive and character objects: Task 2.
- The design doc's "without an END segment the next PCS closes the set" is replaced by the §5.1.2/§6.2 rule: the next different PTS closes the set. §5.1.1 allows a display set with no PCS, so a PCS cannot be the boundary.
