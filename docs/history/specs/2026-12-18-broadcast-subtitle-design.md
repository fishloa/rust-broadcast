# DVB subtitle conformance and the `broadcast-subtitle` crate

Status: draft for owner approval, 2026-12-18.

## Intent

Two goals, in this order:

1. **The existing subtitle code matches its spec, with no holes.** `dvb-subtitle`
   (ETSI EN 300 743 V1.6.1) parses every segment, but an audit of 2026-12-18 found
   26 problems: wrong decoding, missing typing, missing pieces and thin evidence.
   The owner's scope is that what exists today must be correct and complete. No new
   subtitle features beyond that ("we have no reason to do more").
2. **zenith-tv can show DVB subtitles.** The zenith-tv Apple player (SwiftUI,
   VideoToolbox, a Rust staticlib with a C ABI over `transmux` and
   `broadcast-client`) receives raw TS from the zenith backend. Today it has no
   subtitles. The new crate turns subtitle PES into "what is on screen, and when",
   so the player only has to draw.

Teletext subtitles (EN 300 706 via EN 300 472) are carried by the same French
and Austrian channels zenith shows. The crate therefore serves both formats through
one event API.

## Goals

- Every audit finding is fixed or rejected with a reason in its GitHub issue.
- `dvb-subtitle` decodes pixels, colours and composition exactly as EN 300 743
  says, including the §10 default CLUT and map tables.
- A new sans-IO crate, `broadcast-subtitle`, turns timed subtitle PES data into
  display events: bitmaps placed on a display (DVB) and styled text rows (teletext).
- The event API is simple enough for zenith-tv to bridge and draw. zenith-tv builds that bridge itself.

## Non-goals

- Subtitle encoding/authoring pipelines (rendering text to bitmaps), and IMSC Image
  or any other new conversion target. The `caption-convert` matrix entry for
  DvbBitmapSubtitle→ImscImage stays a documented gap.
- Teletext beyond Level 1 subtitles: no Level 2.5/3.5 enhancement packets
  (X/26-X/28), no DRCS, and no navigation (FLOF/TOP).
- Stereoscopic rendering. The disparity signalling segment stays parsed and
  serialised but is not applied.
- Scaling to the video size, fonts and line layout. Those belong to the player.

## Anti-goals

Any of these makes the work a failure even if it compiles:

- `transmux` decodes subtitles. It is the container hub and keeps subtitle PIDs
  opaque (`CodecConfig::Data` samples with a PTS).
- A second teletext page decoder. `dvb-vbi`'s `PageAssembler` is the only one.
- Library-chosen limits (`no_library_limits`). The caller bounds every buffer:
  object cache, pending display sets and bitmap area.
- Silently degraded output. An undefined CLUT entry, a missing object, or a region
  that falls outside the display is reported as `Damage`. It is never painted as
  something plausible.

## Approaches considered

1. **A new shared crate, `broadcast-subtitle`, with one event API.** *(Chosen by
   the owner.)* The logic stays in the format crates: the display-set state
   machine and bitmap compositing in `dvb-subtitle`, styled teletext rows in
   `dvb-vbi`. `broadcast-subtitle` is a thin facade that picks the decoder from the
   PMT signalling and emits one event type. zenith bridges one API for both
   formats.
2. **Two separate decoders and no facade.** zenith wires both and merges their
   outputs. This means less code here, but the timing and clear-on-timeout rules
   get written twice, once per player.
3. **A transmux stage.** Rejected because it breaks the container-hub rule.

## The work, in four steps (owner-confirmed order)

Each step lands as its own PR, or a few PRs, against tracking issues filed now.

### Step 1: correctness bugs and citations

From the audit (file:line as of `origin/main` 3f6615fb4):

- `region_composition.rs:284-325`: the foreground and background pixel codes are
  independent `Option`s, but the spec ties them to `object_type`/the provider
  flag. Model them as one enum, so an impossible combination cannot be built.
- `display_definition.rs:201-204`: the window fields are serialised with
  `unwrap_or(0)`. Make the window one `Option<DisplayWindow>`, so the flag and
  the values cannot disagree.
- `disparity_signalling.rs:404,480`: the same flag-versus-`Option` split. Fix it
  the same way.
- `object_data.rs:231-243`: the sub-block length is not checked against the
  `data_type`. Refuse a mismatch with a typed error.
- `object_data.rs:550-591`: the 8-bit decoder emits runs of length 0 to 2, which
  Table 26 does not allow. Decode exactly the run lengths Table 26 defines.
- `clut_definition.rs:97-100`: T is scaled to 8 bits as if its maximum were opaque.
  The spec says maximum + 1 = fully transparent, so `t8 = t << (8 - bits)` over
  `max + 1`. Y/Cr/Cb are BT.601 studio range (16-235 and 16-240), not full range.
  Fix `rgba()` to convert from studio range.
- `alternative_clut.rs:82-93,212-217`: raw `u8` parameters and unused enums, and a
  reserved bit depth is silently treated as 8. Type the parameters and report the
  reserved value.
- Citations:
  - `error.rs:52-53` cites Table 21; it should be Table 9.
  - `object_data.rs:25-26` cites Table 22; it should be Table 26.
  - `object_data.rs:290` cites Table 20; it should be Table 17.
  - `lib.rs:80-81` gives Table 7 without a clause.

### Step 2: typing and damage reporting

- A `SegmentType` enum for Table 7 that replaces the literals in `any.rs:180-190`.
  It carries `name()` and `impl_spec_display!`.
- `PageState`: rename to the spec's "acquisition point" wording, drop the duplicate
  `Reserved0`, and make `from_bits` public.
- `data_type`: report reserved values.
- One refuse-versus-report policy for the whole crate, written at the crate root:
  structural damage that loses framing is refused; a reserved value or a violated
  "shall" that keeps framing is reported through `Damage` (avoid-refusing-input
  rule). Today the cases are inconsistent:
  - `page_composition.rs:178-186`
  - `region_composition.rs:487`
  - `disparity_signalling.rs:362-420`
  - `alternative_clut.rs:359`
  - `object_data.rs:904-908`
  - `end_of_display_set.rs:41`, which returns the wrong error kind
  - `clut_definition.rs:358-370`, which drops a trailing suffix silently
- The "shall" rules that are not reported today, roughly 15, each reported as
  `Damage`:
  - DDS limits;
  - region sizes;
  - object positions inside their region;
  - regions in ascending order;
  - CLUT entry flags;
  - DSS counts;
  - cross-segment rules (a region references a defined CLUT; an object referenced
    by a region exists in the display set).
- `PesDataField`: report a bad `data_identifier`/`subtitle_stream_id` and a missing
  `end_of_PES_data_field_marker`.
- `dvb-si` `subtitling.rs`: map `subtitling_type` to a typed feature (normal or
  hard-of-hearing, aspect ratio or HD, plane-stereo).

### Step 3: missing pieces

Transcribe first, into `private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`
with exact PDF page citations: Table 35 if it is needed, and the §10 default CLUTs
and map tables (Tables 36-41). No code before the transcriptions are committed
(transcribe-before-work rule).

- A pixel-string encoder, so the 2-, 4- and 8-bit decoders each have a symmetric
  serialiser, plus an object sub-block builder. This closes the round-trip
  invariant for pixel data, which is only parsed today.
- Typed map tables (2→4, 2→8, 4→8). Apply them when a lower-depth object is drawn
  into a higher-depth region (§10).
- Model the Table 19 stuffing.
- Accessors for a bottom field length of 0 (the top field is repeated), check the
  end of the pixel string, and delete the dead check at `object_data.rs:829`.
- Validate the progressive pixel block (Table 27) against its declared size and
  bit depth.
- Default CLUTs: `rgba()` of a code that no CLUT segment defined returns the §10
  default, never transparent.

### Step 4: evidence

- Real fixtures, at least 2 per format, loaded through `test_fixtures`, each with PROVENANCE. A PMT and PES scan on 2026-12-18 found:
  - **DVB bitmap subtitles: there is plenty.** `france-tnt-uhf32-si-audio.ts`
    carries 9 subtitling PIDs (French, types 0x14 and 0x24) with about 140 PES each.
    `tf1-data-pid-pts0-head-2-mb-zenith-tv.ts` and `ts/m6-single.ts` carry a
    few more. Cut the excerpts with `tools/make-fixture-excerpts.py`.
  - **Teletext subtitles: Italian only so far.** `hotbird-mhp-si.ts` PIDs 0x6f3
    and 0x653 (page 770/774, teletext_type 2, 1535 PES) are the source. The ORF1
    and ORF3 and Krone zenith captures list a teletext PID, but the excerpt
    carries no packets on it. I take one new ORF1 capture from the zenith
    backend (page 777, about 2 minutes, during a subtitled programme) into
    `private/fixtures/ts/`.
  - DDS, DSS, ACS, progressive blocks, 8-bit objects and map tables: the step 4
    scan lists which of them appear in the French captures. Any that does not
    appear is tested from the spec only, and the test says so.
  - The golden inputs are broadcaster content. They stay in `private/` and
    skip loudly without it, like every other capture.
- A round-trip fuzz target: parse, then serialise, then parse equal. It runs
  alongside the existing parse-only `fuzz/fuzz_targets/subtitle.rs`, and a new
  target covers the pixel-string encoder.
- At least two examples: decode one display set to RGBA, and print the runs of an
  object.

## The `broadcast-subtitle` crate

### Where the logic lives

| Concern | Home |
|---|---|
| Segment syntax, pixel decode/encode, CLUT/map tables | `dvb-subtitle` (existing) |
| Display-set state machine (§5: acquisition, mode change, normal case; page timeout; object/CLUT/region caches) and compositing a page into RGBA region bitmaps | `dvb-subtitle`, new module `decoder` |
| Teletext page assembly, Level 1 | `dvb-vbi` `PageAssembler` (existing) |
| Styled teletext rows: spacing attributes (colours, double height, boxed/start/end box, conceal), EN 300 706 §12.2 | `dvb-vbi`, new: a styled-row renderer beside `display_text` |
| Format selection from the PMT, one event vocabulary, PTS ordering, page timeout to `Clear` | `broadcast-subtitle` |

`caption-convert` keeps its plain-text teletext cue path and does not depend on the
new crate.

### API sketch (names provisional, settled in the plan)

```rust
pub enum SubtitleSource {
    Dvb { composition_page_id: u16, ancillary_page_id: u16 },  // dvb-si subtitling_descriptor
    Teletext { magazine: u8, page: u8 },                       // dvb-si teletext_descriptor, type 0x02/0x05
}

pub struct SubtitleDecoder { /* one source */ }
impl SubtitleDecoder {
    pub fn new(source: SubtitleSource, limits: &SubtitleLimits) -> Self;
    pub fn push_pes(&mut self, pts: u64 /* 90 kHz, 33-bit */, data: &[u8]);
    pub fn poll(&mut self) -> Option<SubtitleEvent>;
    pub fn take_damage(&mut self) -> Vec<Damage>;
}

pub enum SubtitleEvent {
    Show { pts: u64, timeout: Option<Duration>, display: DisplaySize, items: Vec<Item> },
    Clear { pts: u64 },
}
pub enum Item {
    Bitmap { x: u16, y: u16, width: u16, height: u16, rgba: Vec<u8> },  // premultiplied? decided in plan
    TextRow { row: u8, col: u8, double_height: bool, spans: Vec<Span> }, // Span: text + fg/bg colour + boxed
}
```

- The input is the PES data field and its PTS, exactly as `StreamingTsDemux` already
  emits them as `Data` samples.
- No clock reads. The caller compares `pts` against its own clock.
- `SubtitleLimits` has no `Default` (no-library-limits rule). It bounds the cached
  objects, the bytes of the pixel area, and the number of pending events.
- A `Show` replaces whatever is on screen (a DVB page or a teletext page is a whole
  state).
- `timeout`:
  - DVB: `page_time_out`.
  - Teletext: no timeout. The page is cleared by an erase or by an empty page.
- `no_std` + `alloc`, depends on `broadcast-core`, `dvb-subtitle`, `dvb-vbi` and
  `dvb-si` (descriptor types only, for `SubtitleSource` constructors).

### Decoder behaviour (settled from the spec and project rules)

- **DVB timing.**
  - A display set is the segments of one page from its PCS up to the END
    segment. It may span several PES packets.
  - Each PES carries a PTS (§5.1.2), and the display set is shown at the PTS of
    the PES that carried its PCS.
  - Without an END segment, the next PCS closes the set.
  - `StreamingTsDemux` already emits one whole PES data field per `Data` sample,
    with its PTS.
- **DVB page state (§5.1).**
  - Until the first acquisition point or mode change the decoder shows nothing,
    and that is not `Damage`.
  - A mode change drops every cache. An acquisition point refreshes the caches.
  - A normal case updates the caches.
  - A missing object, CLUT or region reports `Damage`, and the `Show` omits only
    the item that referenced it. The rest of the page is still shown.
- **Teletext timing.**
  - A `Show` is stamped with the PTS of the PES that completes the page, which is
    the next header of the same magazine.
  - C4 (erase page) or an empty page produces `Clear`.
  - C10 (inhibit) produces nothing.
  - `dvb-vbi` `PageHeader` already exposes C4 to C14. The decoder follows the one
    `(magazine, page)` named in the descriptor the caller chose.
- **Overflow.** The pending-event bound is the caller's. When it is full,
  `push_pes` returns a typed `Full` error and keeps its state (back-pressure), so
  the library never chooses to drop anything.
- **Colour.**
  - `rgba()` converts BT.601 studio-range Y/Cr/Cb to 8-bit sRGB with straight
    alpha. The facade emits premultiplied alpha for `CALayer`.
  - T follows §7.2.4: maximum + 1 means fully transparent.
  - The golden hashes are taken over the facade's premultiplied output.
- **`no_std`.** `dvb-subtitle` and `dvb-vbi` are `no_std` + `alloc` today, and
  `broadcast-subtitle` is too. Each event owns its pixel `Vec`.
- **Releases.** Steps 1 and 2 break `dvb-subtitle`'s public API. They ship
  together as one breaking release of it (0.x minor), never as two. zenith
  moves to it in the same release wave as `broadcast-subtitle`. Every publish
  still needs the owner's OK.

### zenith-tv (out of scope; owner decision 2026-12-18)

The zenith-tv project owns its side of the work:
- the C bridge in `ZenithMedia/rust`;
- the Swift overlay layer;
- the subtitle track picker;
- checking the subtitles on the device.

This plan ends when `broadcast-subtitle` and the fixed format crates are built,
tested against real fixtures, and merged. The API is shaped so that the bridge
is thin:
- the input is the `Data` sample bytes and PTS that zenith already gets from
  `StreamingTsDemux`;
- the output is plain data, with no callbacks, no lifetimes and no clock;
- bitmaps are premultiplied RGBA plus a rectangle.

zenith pins published versions, so it can adopt the crate after a release that
the owner approves. Until then it can build against a path dependency.

### New-crate bar

`broadcast-subtitle` clears `docs/CRATE-ACCEPTANCE.md`, with one item adapted. It
has no wire format of its own, so the round-trip invariant is held by the format
crates under it. The crate's own hard gate is golden events from real fixtures:
- the event sequence (pts, rectangles and a hash of each bitmap) for the DVB
  fixtures;
- the event sequence (pts and styled rows) for the teletext fixtures.

It also needs the guard-table lines, ≥2 examples, a fuzz target (`push_pes` with
arbitrary bytes, so no panic and bounded memory), the release docs, and a
`release-broadcast-subtitle.yml` lane (tag `broadcast-subtitle-v*`).

## Decided

- The four-step order: correctness, then typing and damage, then missing pieces,
  then evidence. The crate is built after step 3 and its goldens come from step 4.
  In practice step 4's fixtures are cut early, because steps 1-3 test against them.
- One shared crate, named `broadcast-subtitle`.
- Teletext output is styled text rows, not bitmaps, so the player draws it crisply
  at any size.

## Left to the builder (my calls; the owner may override)

- Premultiplied or straight RGBA in `Item::Bitmap`: pick whichever
  `AVSampleBufferDisplayLayer`/`CALayer` needs without a copy (premultiplied, most
  likely).
- Exact names of the decoder module and of the styled-row types.
- Whether the step 1-3 issues ship as one PR per step or one per finding cluster.
- Which French PIDs and windows become the DVB excerpts.
