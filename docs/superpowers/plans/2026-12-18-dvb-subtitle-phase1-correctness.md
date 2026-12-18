# dvb-subtitle phase 1: correctness, typing and damage reporting

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `dvb-subtitle` decode, type and report exactly what ETSI EN 300 743 V1.6.1 says, ready for one breaking 0.x release. This covers audit steps 1 and 2, issues #5043 and #5044, plus the real-fixture coverage those steps are tested against (part of #5046).

**Architecture:**
- Every fix stays inside the existing segment modules.
- Structural coherence (a flag and the value it gates) moves into the types, so an incoherent value cannot be built.
- Spec "shall" violations that keep framing are no longer refused or ignored. Each segment gains a `conformance()` method that reports them as `broadcast_core::damage::Damage`. Parse stays best effort.

**Tech Stack:** Rust 1.95 (MSRV), `no_std` + `alloc`, `broadcast-core` (`Parse`/`Serialize`, `damage`, `impl_spec_display!`), tests through `test_fixtures`.

**Spec:** `docs/superpowers/specs/2026-12-18-broadcast-subtitle-design.md` (approved 2026-12-18). Transcriptions: `private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/NN-*.md`. Below, "T16" means `16-clut-definition-segment.md`, and so on.

Later phases each get their own plan:
- Phase 2 (#5045): the §10 transcriptions, the pixel encoder, map tables and default CLUTs.
- Phase 3: the `dvb-subtitle` decoder module and the `dvb-vbi` styled rows.
- Phase 4 (#5047): the `broadcast-subtitle` facade, plus the teletext capture and fuzz work from #5046.

## Global Constraints

- **Branch and landing:**
  - branch `story/5043-dvb-subtitle-correctness`;
  - work in a worktree under `.worktrees/`;
  - land with `.delegate/scratch/land.sh`;
  - restart sccache on `.delegate/scratch/sccache-tmp` before landing.
- **No magic numbers** outside `#[cfg(test)]`: every literal other than 0 and 1 is a named const. Cite the transcription file and line next to each new const.
- **New enums:** every new public enum gets `name()`, `impl_spec_display!` and `#[non_exhaustive]`.
- **Serializers:** write every length and count through `broadcast_core::len::fit_*`. Never use `as u8` or a mask.
- **Panics:** no `.unwrap()`, `.expect(`, `panic!` or `unreachable!` in non-test code.
- **Refuse or report** (written once at the crate root in Task 9, then applied everywhere):
  - *Refuse* (return `Err`) only when framing is lost:
    - bad `sync_byte`;
    - `segment_length` past the buffer;
    - a sub-block whose length cannot be determined;
    - a reserved `output_bit_depth`, because the entry width is then unknown.
  - *Keep and report* everything else:
    - keep a partial trailing entry or extra bytes verbatim in the segment's `trailing` field, so `serialize(parse(x)) == x`;
    - keep reserved enum values as `Reserved(v)`;
    - report through `conformance()`.
- **Round trip:** `serialize(parse(b)) == b` byte-exact for every real fixture PES, and `parse(serialize(s)) == s`.
- **Fixtures:** load only through `test_fixtures` (`test_fixtures::path`/`private`). Private captures skip loudly when `private/` is absent.
- **Breaking changes are expected.** `dvb-subtitle` moves 0.x → 0.(x+1) once, in Task 10. `dvb-si` gets an additive change only.
- **Gate before landing:** the CLAUDE.md "Commands" block, run in full with `RUSTFLAGS="-D warnings"`. That includes `cargo test -p workspace-guards --test guards` and the fuzz build.
- **Commits:** no Claude attribution in any commit or PR.

## Review Focus

1. **A real stream whose CLUT is all reduced-range (2/4/6-bit) entries.** The colours must stay neutral: grey stays grey, with no pink or green cast. That is the effect of the old `*255/15` chroma scaling, which put the chroma centre at 136 instead of 128. Pinned in Task 3: `reduced_range_chroma_centre_is_neutral`.
2. **A segment with one stray byte after its last whole loop entry** (seen in the wild from muxers that pad). It must parse, round-trip byte-exact, and report exactly one `Damage`. Pinned in Task 9: `trailing_partial_entry_round_trips_and_reports`.
3. **An 8-bit code string whose coloured run has a length of 1 or 2.** Encoders that ignore Table 26 produce these. The pixels must still be painted (best effort), and the iterator must count the violation. Pinned in Task 6: `eight_bit_short_coloured_run_is_painted_and_counted`.
4. **A DDS with `display_window_flag = 0` that is built by hand and serialised.** It must not emit a window. A DDS with a window must emit all four values. Pinned in Task 5: `dds_window_none_writes_flag_zero_and_no_window`.
5. **Every subtitle PID of the French multiplex capture, not only m6's.** Nine services from different encoders all parse and round-trip. Pinned in Task 1.

---

### Task 1: Real-fixture coverage across every French subtitle PID

**Files:**
- Modify: `dvb-subtitle/tests/it/fixture_subtitle.rs`. Generalise it from one (file, PID) to a table. Keep `m6_bytes`, `subtitle_payload` and `subtitle_pes` working for `clut_rgba.rs`.
- Test: `dvb-subtitle/tests/it/fixture_subtitle.rs`

**Interfaces:**
- Produces:
  - `pub(crate) const CAPTURES: &[(&str, &[u16])]`, a list of fixture path and subtitle PIDs;
  - `pub(crate) fn subtitle_pes_of(path: &str, pid: u16) -> Vec<(Option<u64> /*PTS*/, Vec<u8> /*PES data field*/)>`.
- Later tasks reuse these for real-data assertions.

The PIDs come from the PMT scan of 2026-12-18:

```rust
pub(crate) const CAPTURES: &[(&str, &[u16])] = &[
    ("ts/m6-single.ts", &[0x008C]),                                      // public
    ("ts/france-tnt-uhf32-si-audio.ts",                                   // private
        &[0x0096, 0x0097, 0x00FA, 0x00FB, 0x0226, 0x0227, 0x028A, 0x028B, 0x02EE]),
    ("ts/tf1-data-pid-pts0-head-2-mb-zenith-tv.ts", &[0x0096, 0x0097]),  // private
];
```

- [ ] **Step 1: Write the failing tests.**
  - `every_capture_pid_parses_and_round_trips`: for each (path, pid) and each PES data field:
    - `PesDataField::parse` is `Ok`;
    - serialising gives byte-identical output;
    - the total PES count over the French capture is `>= 1000`. The scan counted about 140 PES on each of its 9 PIDs.
  - `segment_census`: count segment types, object coding methods, sub-block data types and region depths over all captures. Print the census with `--nocapture` and assert that PCS, RCS, CDS, ODS and EDS each appear at least once. Record the printed census in the PR body; Phase 2 uses it to decide what is fixture-tested and what is spec-only.
- [ ] **Step 2:** Run `cargo test -p dvb-subtitle --test it fixture_subtitle -- --nocapture`.
  - Expected: it FAILS to compile (`CAPTURES` is not defined yet), or it fails on a real parse error.
  - A real parse error is a finding. Note it, and fix it in the task that owns that segment.
- [ ] **Step 3:** Implement the table, using `test_fixtures::private` for the two private files.
- [ ] **Step 4:** Run it again.
  - Expected: PASS, or failures that name the segments later tasks fix. Mark those tests `#[ignore = "fixed in Task N"]` and remove the `ignore` in Task N.
- [ ] **Step 5:** Commit `test(dvb-subtitle): parse and round-trip every French subtitle PID (#5046)`.

### Task 2: Citation corrections

**Files:** `dvb-subtitle/src/error.rs:52-53`, `dvb-subtitle/src/segments/object_data.rs:25-26`, `:290`, `dvb-subtitle/src/lib.rs:80-81`

- [ ] **Step 1:** Make the four citation fixes:
  - Table 21 → Table 9, in the comment about the page composition loop;
  - Table 22 → Table 26, for the 8-bit string;
  - Table 20 → Table 17, for the object data segment;
  - `Table 7` → `§7.2.0 Table 7`.
  Confirm each against the transcription filename.
- [ ] **Step 2:** Run `python3 tools/check-citations.py`. Expected: exit 0.
- [ ] **Step 3:** Commit `docs(dvb-subtitle): correct four EN 300 743 table citations (#5043)`.

### Task 3: CLUT entry colour per T16

**Files:**
- Modify: `dvb-subtitle/src/segments/clut_definition.rs`:
  - lines 30-100: delete `scale_to_8bit` and the float consts;
  - `ClutEntry::rgba` at 145-170.
- Test: `dvb-subtitle/tests/it/clut_rgba.rs`. Rewrite `reduced_range_components_scale_to_eight_bits` and `chroma_drives_the_colour_and_t_value_the_alpha` to the exact values below.

**Interfaces:** `ClutEntry::rgba(&self) -> Rgba` keeps its signature (straight RGBA8).

Decided semantics, from T16 lines 65 and 79-81:
- Reduced range holds "only the most significant bits", so each component is shifted left, not scaled: `y8 = y << 2`, `cr8 = cr << 4`, `cb8 = cb << 4`, `t8 = t << 6`.
- Transparency: maximum + 1 is fully transparent, so `alpha = 255 - t8`. In full range, `t = 255` gives `alpha = 0`.
- `Y == 0` means fully transparent, whatever the other components are (unchanged).
- Y/Cr/Cb are ITU-R BT.601 studio range. Convert with integer arithmetic (no `f32`):

```
c = y8 - 16; d = cb8 - 128; e = cr8 - 128
r = clamp((298c + 409e + 128) >> 8)
g = clamp((298c - 100d - 208e + 128) >> 8)
b = clamp((298c + 516d + 128) >> 8)
```

Use an arithmetic shift on `i32`. Each coefficient is a named const with the BT.601 citation.

- [ ] **Step 1: Write the failing tests** (using `entry(id, full, y, cr, cb, t)` from the file):

```rust
#[test] fn studio_white_is_opaque_white() { assert_eq!(entry(1,true,235,128,128,0).rgba(), [255,255,255,255]); }
#[test] fn studio_black_is_opaque_black() { assert_eq!(entry(1,true,16,128,128,0).rgba(), [0,0,0,255]); }
#[test] fn bt601_red() { assert_eq!(entry(1,true,81,240,90,0).rgba(), [255,0,0,255]); }
#[test] fn reduced_range_components_are_msbs() { assert_eq!(entry(1,false,0x3F,0x08,0x08,0x03).rgba(), [255,255,255,63]); }
#[test] fn reduced_range_chroma_centre_is_neutral() { let [r,g,b,_] = entry(1,false,0x20,0x08,0x08,0).rgba(); assert!(r==g && g==b, "{r},{g},{b}"); }
#[test] fn full_t_max_is_alpha_zero_and_t100_is_155() {
    assert_eq!(entry(1,true,128,128,128,255).rgba()[3], 0);
    assert_eq!(entry(1,true,128,128,128,100).rgba()[3], 155);
}
#[test] fn zero_y_is_fully_transparent_whatever_the_chroma() { /* existing, keep */ }
```

- [ ] **Step 2:** Run `cargo test -p dvb-subtitle --test it clut_rgba`. Expected: FAIL. `reduced_range_components_are_msbs` currently gives `[255,247,255,0]`.
- [ ] **Step 3:** Implement as decided above.
- [ ] **Step 4:** Run the same command, plus `cargo test -p workspace-guards --test guards magic_numbers::`. Expected: PASS.
- [ ] **Step 5:** Commit `fix(dvb-subtitle): CLUT colour per EN 300 743 T16: MSB reduced range, T max+1 transparent, BT.601 studio range (#5043)`.

### Task 4: Region object character pixel codes as one typed field

**Files:**
- Modify: `dvb-subtitle/src/segments/region_composition.rs`, lines 260-330 (`RegionObjectEntry`) and the parse at 380-400.
- Modify: `dvb-subtitle/src/error.rs`. Replace `SubregionPositionMismatch` with a general variant; Task 5 uses it too.
- Test: `dvb-subtitle/tests/it/region_page_fields.rs`

**Interfaces:**
- Produces:
  - `pub struct CharacterPixelCodes { pub foreground: u8, pub background: u8 }`, derived like its siblings;
  - `RegionObjectEntry::character_pixel_codes: Option<CharacterPixelCodes>`, which replaces `foreground_pixel_code` and `background_pixel_code`;
  - `Error::PresenceMismatch { what: &'static str }`, displayed as `"{what}: presence does not match the field that gates it"`.
- The rule, from T11 (`11-region-composition-segment.md`): the codes are present iff `object_type` is `BasicCharacter` or `CompositeString`.

- [ ] **Step 1: Write the failing tests.**
  - `character_object_round_trips_its_codes`: build an entry with `ObjectType::BasicCharacter` and `Some(CharacterPixelCodes{foreground:5, background:9})`, serialise it in an RCS, parse it back, and check the two are equal.
  - `bitmap_object_with_codes_is_refused`: build an entry with `ObjectType::BasicBitmap` and `Some(..)`. Serialising it returns `Err(Error::PresenceMismatch { what: "character_pixel_codes" })`.
  - `character_object_without_codes_is_refused`: the mirror case.
- [ ] **Step 2:** Run `cargo test -p dvb-subtitle --test it region_page_fields`. Expected: compile FAIL.
- [ ] **Step 3:** Implement the change. Migrate every use of `SubregionPositionMismatch` to `PresenceMismatch { what: "subregion position" }`.
- [ ] **Step 4:** Run `cargo test -p dvb-subtitle`. Expected: PASS, including Task 1's fixture tests.
- [ ] **Step 5:** Commit `fix(dvb-subtitle)!: region object character pixel codes are one Option gated by object_type (#5043)`.

### Task 5: DDS window and DSS subregion position as typed options

**Files:**
- Modify: `dvb-subtitle/src/segments/display_definition.rs`, lines 45-75 (struct) and 180-215 (serialise).
- Modify: `dvb-subtitle/src/segments/disparity_signalling.rs`, lines 180-200 (`Subregion`), 380-410 (parse) and 470-485.
- Test: `dvb-subtitle/tests/it/alt_clut_disparity.rs`, plus a DDS test in `region_page_fields.rs`.

**Interfaces:**
- `pub struct DisplayWindow { pub horizontal_position_minimum: u16, pub horizontal_position_maximum: u16, pub vertical_position_minimum: u16, pub vertical_position_maximum: u16 }`
- `DisplayDefinitionSegment::window: Option<DisplayWindow>` replaces `display_window_flag` and the four `Option<u16>` fields. The flag is written as `window.is_some()`.
- `pub struct SubregionPosition { pub horizontal_position: u16, pub width: u16 }`
- `Subregion::position: Option<SubregionPosition>` replaces `subregion_horizontal_position` and `subregion_width`.
- The serialiser requires `position.is_some() == (subregions.len() > 1)`. Otherwise it returns `Error::PresenceMismatch { what: "subregion position" }` (T29).

- [ ] **Step 1: Write the failing tests.**
  - `dds_window_none_writes_flag_zero_and_no_window`: the serialised length is `HEADER_LEN + FIXED_BODY_LEN`, and the window-flag bit in body byte 0 is 0.
  - `dds_window_some_round_trips`: use window values `(0, 719, 0, 575)`.
  - `dss_two_subregions_need_positions`: a region with 2 subregions, one of them without a position, is refused with `PresenceMismatch`.
  - `dss_single_subregion_with_position_is_refused`.
- [ ] **Step 2:** Run `cargo test -p dvb-subtitle --test it`. Expected: compile FAIL.
- [ ] **Step 3:** Implement the change.
- [ ] **Step 4:** Run `cargo test -p dvb-subtitle`. Expected: PASS.
- [ ] **Step 5:** Commit `fix(dvb-subtitle)!: DDS window and DSS subregion position are typed Options (#5043)`.

### Task 6: Pixel-data sub-block length checks and the 8-bit run rule

**Files:**
- Modify: `dvb-subtitle/src/segments/object_data.rs`:
  - lines 180-245: `PixelDataSubBlock` fields become private, and the constructor and accessors are added;
  - lines 549-591: `next_8bit`;
  - lines 380-390: the `PixelRunIter` state;
  - lines 780-830: the parse loop.
- Test: `dvb-subtitle/tests/it/pixel_runs.rs`

**Interfaces:**
- Produces:
  - `PixelDataSubBlock::new(data_type: DataType, data: &'a [u8]) -> Result<Self>`;
  - accessors `data_type() -> DataType` and `data() -> &'a [u8]`;
  - `Error::SubBlockLength { data_type: DataType, expected: usize, actual: usize }`;
  - `PixelRunIter::reserved_runs(&self) -> u32`.
- Length rules (T20 and T21):
  - `MapTable2To4` is 2 bytes, `MapTable2To8` is 4, `MapTable4To8` is 16;
  - `EndOfLine` is 0;
  - a code string's `data.len()` equals its scanned length up to and including the end-of-string signal (`scan_*_code_string`);
  - `Reserved(_)` is refused, because its length is unknown and framing is lost.
- The 8-bit rule (T26): with `switch_1 = 1`, the run length is in 3..=127. A run length of 1 or 2 is still painted (best effort) and counts one `reserved_runs`. A run length of 0 paints nothing and counts one.

- [ ] **Step 1: Write the failing tests.**
  - `map_table_wrong_length_is_refused`: `PixelDataSubBlock::new(DataType::MapTable2To4, &[0;3])` returns `Err(SubBlockLength{expected:2, actual:3, ..})`.
  - `end_of_line_with_data_is_refused`.
  - `code_string_must_end_at_its_end_signal`: 8-bit data `[0x05, 0x00, 0x00, 0xAA]` is refused with expected 3, actual 4.
  - `eight_bit_short_coloured_run_is_painted_and_counted`: data `[0x00, 0x82, 0x07, 0x00, 0x00]` is `switch_1=1` with run length 2 and code 7, then the end signal. The runs are `[PixelRun{pixel_code:7, run_length:2}]`, and `reserved_runs() == 1`.
  - `eight_bit_zero_coloured_run_paints_nothing`: `[0x00, 0x80, 0x07, 0x00, 0x00]` gives no runs and `reserved_runs() == 1`.
- [ ] **Step 2:** Run `cargo test -p dvb-subtitle --test it pixel_runs`. Expected: FAIL.
- [ ] **Step 3:** Implement the change. Update every in-crate test and example that builds `PixelDataSubBlock { .. }` with a literal.
- [ ] **Step 4:** Run `cargo test -p dvb-subtitle` (including the Task 1 fixtures). Expected: PASS.
- [ ] **Step 5:** Commit `fix(dvb-subtitle)!: checked pixel sub-block construction; 8-bit coloured runs below 3 counted per T26 (#5043)`.

### Task 7: Typed alternative CLUT parameters

**Files:**
- Modify: `dvb-subtitle/src/segments/alternative_clut.rs`:
  - lines 80-130: `ClutParameters`;
  - lines 205-220: `AlternativeClutEntry::serialized_len` and `serialize_into` take `OutputBitDepth`;
  - the parse near line 359.
- Test: `dvb-subtitle/tests/it/alt_clut_disparity.rs`

**Interfaces:**
- Use the existing, unused enums, renamed where needed:
  - `colour_component_type: ColourComponentType` (T32);
  - `output_bit_depth: OutputBitDepth { Eight, Ten, Reserved(u8) }` (T33);
  - `dynamic_range_and_colour_gamut: DynamicRangeAndColourGamut` (T34).
- `entry_max_number` stays a `u8`.
- A `Reserved` output bit depth is refused at parse time with `Error::InvalidValue` (the entry width is unknown) and at serialise time too. Nothing falls back to 8.

- [ ] **Step 1: Write the failing tests.**
  - `ten_bit_acs_round_trips`;
  - `reserved_output_bit_depth_is_refused_on_parse`;
  - `reserved_output_bit_depth_is_refused_on_serialize`;
  - `parameters_are_typed`: the parse gives `output_bit_depth == OutputBitDepth::Ten`.
- [ ] **Step 2:** Run `cargo test -p dvb-subtitle --test it alt_clut`. Expected: FAIL.
- [ ] **Step 3:** Implement the change.
- [ ] **Step 4:** Run `cargo test -p dvb-subtitle` and `cargo test -p workspace-guards --test guards label::`. Expected: PASS.
- [ ] **Step 5:** Commit `fix(dvb-subtitle)!: typed ACS CLUT_parameters; reserved output_bit_depth refused (#5043)`.

### Task 8: `SegmentType`, `PageState` and reserved `data_type`

**Files:**
- Create: `dvb-subtitle/src/segments/segment_type.rs`
- Modify:
  - `dvb-subtitle/src/segments/mod.rs`;
  - `dvb-subtitle/src/any.rs`, lines 180-190 and the dispatcher;
  - `dvb-subtitle/src/segments/page_composition.rs`, lines 40-80 and 160-170;
  - `dvb-subtitle/src/lib.rs` re-exports.
- Test: `dvb-subtitle/tests/it/region_page_fields.rs`, and a drift test inside `any.rs`.

**Interfaces:**
- `pub enum SegmentType`, as in T7 (`07-segment-types.md`):
  - variants `PageComposition`, `RegionComposition`, `ClutDefinition`, `ObjectData`, `DisplayDefinition`, `DisparitySignalling`, `AlternativeClut`, `EndOfDisplaySet`, `Stuffing`;
  - `Reserved(u8)`, plus a variant for each private-range code if T7 has one;
  - `const fn from_u8(u8) -> Self`, `const fn to_u8(self) -> u8`, `name()` and Display.
- `declare_segments!` keeps its literals. A drift test asserts `SegmentType::from_u8(<each literal>).to_u8()` round-trips, and that each maps to the named variant.
- `PageState` variants are `Normal`, `AcquisitionPoint`, `ModeChange`, `Reserved(u8)`, following T10's wording. Remove any duplicate reserved variant. Add `pub const fn from_bits(u8) -> Self` and make `to_bits` `pub const`.
- `DataType` gets `pub const fn from_u8` and `to_u8`. `parse_pixel_sub_blocks` and `serialize_into` call them in place of the two literal matches.

- [ ] **Step 1: Write the failing tests.**
  - `segment_type_codes_match_t7`: every named variant's `to_u8` equals its T7 code;
  - `page_state_from_bits`: `PageState::from_bits(1) == PageState::AcquisitionPoint`, and `from_bits(3) == Reserved(3)`;
  - `data_type_round_trips_every_byte`: for every `u8`, `DataType::from_u8(v).to_u8() == v`.
- [ ] **Step 2:** Run `cargo test -p dvb-subtitle`. Expected: compile FAIL.
- [ ] **Step 3:** Implement the change, and add the `label` and `non_exhaustive` guard table lines if the new file needs them.
- [ ] **Step 4:** Run `cargo test -p dvb-subtitle` and `cargo test -p workspace-guards --test guards`. Expected: PASS.
- [ ] **Step 5:** Commit `feat(dvb-subtitle)!: SegmentType (T7), PageState per T10, DataType codec (#5044)`.

### Task 9: Refuse-or-report policy and `conformance()`

**Files:**
- Modify: `dvb-subtitle/src/lib.rs` (crate root doc, `## Damaged input` section).
- Modify every segment module, plus `pes_data_field.rs`.
- Modify: `dvb-subtitle/Cargo.toml` if `broadcast-core`'s `damage` module needs a feature (check first).
- Test: create `dvb-subtitle/tests/it/conformance.rs`, and register it in `tests/it/main.rs`.

**Interfaces:**
- Produces:
  - `pub fn conformance(&self, out: &mut alloc::vec::Vec<broadcast_core::damage::Damage>)` on every segment type, on `AnySegment` and on `PesDataField`. `PesDataField` aggregates its segments.
  - Each finding is `Damage::new(DamageKind::MetadataUninterpreted, Severity::<per broadcast-core>, "<segment>: <rule, citing table>")`.
  - `PesDataField::end_of_pes_data_field_marker: Option<u8>`: `None` when absent, the byte verbatim when present. It replaces the refusal `Error::BadEndOfPesMarker`, so delete that variant.
- Decided: a `data_identifier` other than `0x20` stays refused (`Error::BadDataIdentifier`). Another value means another payload format (EN 300 743 §6.2), not a damaged subtitle field. Document why at the variant.

Make these sites follow the policy: keep the bytes, round-trip them, and report.

| Site | Today | After |
|---|---|---|
| `page_composition.rs:178-186` | partial region entry refused | whole entries kept, remainder in `trailing`, reported |
| `region_composition.rs:~487` | read the site; same rule | same |
| `disparity_signalling.rs:362-420` | read the site; same rule | same |
| `alternative_clut.rs:~359` | read the site; same rule | same |
| `object_data.rs:904-908` | read the site; same rule | same |
| `end_of_display_set.rs:41` | `segment_length != 0` → `SegmentTooLarge` | body bytes kept in `trailing`, reported |
| `clut_definition.rs:358-370` | suffix kept silently | suffix kept and reported |

Rules `conformance()` reports, one test each. Before writing each test, confirm the "shall" wording in the named transcription:
- DDS (T8):
  - `display_width` and `display_height` are within the limits T8 states;
  - window min ≤ max;
  - the window lies inside the display.
- PCS (T9):
  - each region address lies inside the display (720×576 without a DDS);
  - region ids are unique within the page.
- RCS (T11, T12, T13):
  - `region_width` and `region_height` are ≥ 1;
  - each object position lies inside the region;
  - the region's level of compatibility is ≤ its depth.
- CDS (T16):
  - each entry sets at least one of the 2/4/8-bit flags;
  - the 2-bit and 4-bit entry ids are within the code range of that depth.
- ODS (T17, T18): a reserved `object_coding_method`; a non-zero `PixelRunIter::reserved_runs`.
- DSS (T29, T30): the interval counts against T30's limits.
- PES (T3): `subtitle_stream_id != 0x00`; an end marker that is missing or not `0xFF`.
- Every segment: non-empty `trailing`; any `Reserved(_)` enum value.

Cross-segment rules (a CLUT, object or region referenced but not defined) need a display set. They belong to phase 3's decoder, not here.

- [ ] **Step 1: Write the failing tests** in `conformance.rs`:
  - `clean_fixture_pes_report_nothing_or_only_listed_rules`: over `CAPTURES`, collect every `Damage` and print the `what` strings with `--nocapture`. Each `what` must be one of the rules listed above. Record the counts in the PR body.
  - `trailing_partial_entry_round_trips_and_reports`: take a real PCS from m6 and append 1 byte, fixing `segment_length`. It parses, `serialize == input`, and `conformance` yields exactly one `Damage` whose `what` contains `"page_composition"`.
  - `eds_with_body_round_trips_and_reports`.
  - `missing_end_marker_round_trips_and_reports`.
  - One test per rule above, named `reports_<rule>`, each built from a fixture segment mutated by one field.
- [ ] **Step 2:** Run `cargo test -p dvb-subtitle --test it conformance`. Expected: compile FAIL.
- [ ] **Step 3:** Implement the crate-root policy doc, the `trailing` fields and the `conformance()` methods.
- [ ] **Step 4:** Run `cargo test -p dvb-subtitle --all-features`, `cargo test -p dvb-subtitle --no-default-features`, and the `workspace-guards` `no_library_limits`, `panic_idioms` and `magic_numbers` families. Expected: PASS.
- [ ] **Step 5:** Commit `feat(dvb-subtitle)!: one refuse-or-report policy; conformance() reports EN 300 743 shall rules as Damage (#5044)`.

### Task 10: `subtitling_type` features in dvb-si, docs and version

**Files:**
- Modify: `dvb-si/src/descriptors/subtitling.rs`, adding methods on the existing `SubtitlingType` (line 32).
- Modify:
  - `dvb-subtitle/Cargo.toml` (0.x → 0.(x+1));
  - `dvb-subtitle/CHANGELOG.md`;
  - `dvb-si/CHANGELOG.md` (`[Unreleased]`, additive);
  - `dvb-subtitle/README.md` (coverage and the policy line);
  - the dependents' manifests and side locks, if the version bump moves them. Check with `cargo metadata --locked --offline` per side lock.
- Test: in the `dvb-si` subtitling unit tests.

**Interfaces:** methods on `SubtitlingType`. The values are EN 300 468 Table 26, `stream_content` 0x03; read the code table in the dvb-si transcription for the exact rows.
- `pub const fn is_hard_of_hearing(self) -> bool`
- `pub const fn aspect_ratio(self) -> Option<SubtitleAspectRatio>`, where `SubtitleAspectRatio { NoRatio, FourByThree, SixteenByNine, TwoPointTwoOneByOne, Hd }` gets `name()` and Display.
- `pub const fn is_plano_stereoscopic(self) -> bool`

- [ ] **Step 1: Write the failing tests.**
  - `0x14` is normal with no aspect-ratio criticality, and `0x24` is hard of hearing with the same aspect ratio.
  - Every DVB-subtitle code in Table 26 maps as the table says.
  - The fixture codes 0x14 and 0x24 seen in `france-tnt-uhf32-si-audio.ts` decode correctly.
- [ ] **Step 2:** Run `cargo test -p dvb-si subtitling`. Expected: FAIL.
- [ ] **Step 3:** Implement the change, then the version bump and the docs.
- [ ] **Step 4:** Run the full CLAUDE.md gate (with `RUSTFLAGS="-D warnings"`), `python3 tools/gen-crate-index.py --check`, `python3 tools/check-readme-claims.py` and `tools/semver-check.sh dvb-subtitle dvb-si`. Expected:
  - every gate passes;
  - `semver-checks` shows a breaking change for `dvb-subtitle`, which the minor bump accepts, and only additions for `dvb-si`.
- [ ] **Step 5:** Commit `feat(dvb-si): SubtitlingType features; chore(dvb-subtitle): 0.(x+1) for the breaking phase 1 (#5044)`.
- [ ] **Step 6:** Land with `env -u REQUIRE_PRIVATE_FIXTURES -u RUSTFLAGS -u TMPDIR .delegate/scratch/land.sh story/5043-dvb-subtitle-correctness "dvb-subtitle: EN 300 743 correctness, typing and damage reporting" <body>`.
  - The body lists `Closes #5043`, `Closes #5044` and `Part of #5046`, plus the Task 1 census and the Task 9 damage counts.
  - No publish: the release needs the owner's OK.
