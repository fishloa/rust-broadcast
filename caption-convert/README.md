# caption-convert

[![Crates.io](https://img.shields.io/crates/v/caption-convert.svg)](https://crates.io/crates/caption-convert)
[![docs.rs](https://img.shields.io/docsrs/caption-convert)](https://docs.rs/caption-convert)

Convert CEA-608/708, EBU Teletext and TTML / IMSC 1.1 Text captions to WebVTT and
SRT, CEA-608/708, Teletext, WebVTT and SRT to IMSC 1.1 Text, and WebVTT <-> SRT. Built on this workspace's already-shipped decoders (`cc-data`,
`dvb-vbi`) rather than re-implementing them, and it owns the cue side: the
608/708/Teletext cue extractors, the WebVTT writer and the shared
WebVTT/SRT timestamp grammar. The [crate-root guide](https://docs.rs/caption-convert)
has the quickstart, the `How do I...` task index, the module map and feature flags.

```toml
[dependencies]
caption-convert = "0.11"
```

## What it does / what it does not

**Does:** take raw caption carriage (CEA-608/708 `cc_data()` bytes, or EBU Teletext
data fields, each tagged with a 90 kHz PTS) and give back a WebVTT or SRT document;
parse and write WebVTT and SRT; convert WebVTT <-> SRT. Used by packagers and
caption-extraction tools.

**Does not:**

- **DVB bitmap subtitles (EN 300 743) are not converted to text.** They carry
  pixels, so text needs OCR, which is out of scope. The matrix marks DVB bitmap to
  WebVTT / SRT / IMSC Text `Unsupported`, never silently empty.
- DVB bitmap to IMSC Image Profile is possible in principle (re-encode the pixels)
  but needs an RLE + CLUT + compositing + PNG pipeline that is not built:
  `Not implemented`.
- **TTML / IMSC is not converted to IMSC Image** (`Not implemented`); TTML/IMSC to
  IMSC Text is the identity case, served directly by the `ttml-subtitle` crate.
- 608/708/Teletext to IMSC Image is `Unsupported`.
- TTML / IMSC to WebVTT / SRT is lossy: colours, fonts, ruby annotations, span
  timing, hidden content, justified text, region placement, `tts:textAlign` and
  `tts:displayAlign` are dropped, each as a typed entry in the returned `ConversionReport`;
  SRT also drops placement, alignment and identifiers. TTML timing on a `clock`
  time base or SMPTE drop-frame timecode is refused (no media timeline).
- 608/708/Teletext output is lossy: styling and window geometry are dropped; only
  CEA-608 carries its caption-grid row and column through to IMSC regions (708
  window geometry and Teletext rows are not extracted, reported as
  `PlacementUnavailable`); cue times are the carrying frame / packet PTS.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ANSI/CTA-608-E, ANSI/CTA-708-E (decoded by `cc-data`, feature `cc-data`) | CC1 captions (pop-on, roll-up, paint-on) and one 708 service as cues; editions as cited by `cc-data` (CTA is not held; cross-source for 708: GY/T 270-2013) | convert | Other 608 channels and 708 services; what the conversion drops (module docs) |
| ETSI EN 300 706 V1.2.1, ETSI EN 301 775 V1.2.1 §4.5 (feature `teletext`) | One Level 1 subtitle page, one `(magazine, page)`, as cues | convert | The English national option only; Level 1.5 and above |
| W3C WebVTT (rules in `private/specs-verified/rules/webvtt-rules.md`) | Parse and write cues; `NOTE`, `STYLE` and `REGION` blocks and cue settings are flagged as lost on conversion to SRT | both | Writing cue settings |
| SRT (SubRip; no formal specification, the ffmpeg and VLC form) | Index, `hh:mm:ss,ttt --> hh:mm:ss,ttt` timing, blank-line separated cues; a `.` millisecond separator is accepted on read | both | none known (not compared with the text) |
| W3C TTML2, IMSC 1.1 (see `ttml-subtitle`; feature `ttml`) | Source: timing, text, bold, italic, underline, WebVTT cue identifier. Target: IMSC 1.1 Text with tick times and a region per CEA-608 placement; the output is checked with `ttml-subtitle`'s own validator (no independent tool) | convert | Other style and layout; IMSC Image |

Not there at all: conversion of ETSI EN 300 743 DVB bitmap subtitles (see the matrix).

### Conversion matrix

| from \ to | WebVTT | SRT | IMSC Text | IMSC Image |
|---|---|---|---|---|
| CEA-608 | Lossy | Lossy | Lossy (regions from PAC row/column) | Unsupported |
| CEA-708 | Lossy | Lossy | Lossy (default region) | Unsupported |
| Teletext | Lossy | Lossy | Lossy (default region) | Unsupported |
| DVB bitmap subtitle | **Unsupported** | **Unsupported** | **Unsupported** | Not implemented |
| TTML/IMSC | Lossy (`ttml_to_webvtt`) | Lossy (`ttml_to_srt`) | Lossless (identity) | Not implemented |
| WebVTT | identity | Lossless unless cue settings / identifiers / `NOTE` / `STYLE` / `REGION` (reported by a `lossy` flag) | `imsc_text_from_webvtt`: timing and text; the same constructs dropped, reported | n/a |
| SRT | Lossless | identity | `imsc_text_from_srt`: Lossless | n/a |

Lossy means implemented (see module docs for what is dropped); Unsupported means
structurally impossible here; Not implemented means plausible but unbuilt.
`matrix::MATRIX` is the machine-readable source of truth for the first five rows
(a test pins it to the full cross-product); call `matrix::check` before a generic
dispatch.

## Feature flags

| Feature | Default | Description |
|---|---|---|
| `std` | on | Passes `std` through to dependencies; this crate's own logic needs only `alloc`. |
| `cc-data` | on | `Cea608ToWebVtt` / `Cea708ToWebVtt`, over this crate's `Cea608CueExtractor` / `Cea708CueExtractor`. |
| `teletext` | on | `TeletextToWebVtt`, over this crate's `TeletextCueExtractor` and `dvb-vbi`'s EN 300 706 page decode. |
| `ttml` | on | TTML / IMSC 1.1 Text source (`parse_ttml`, `ttml_to_webvtt`, `ttml_to_srt`) and target (`write_imsc_text`, `imsc_text_from_*`, `into_imsc_text`), with `ConversionReport`; over `ttml-subtitle`; `std` only (the XML codec is). |
| `serde` | off | serde on dependency types. |

## Quick start

```rust
use caption_convert::{SourceFormat, TargetFormat, check, srt_to_webvtt, webvtt_to_srt};

let (srt, lossy) =
    webvtt_to_srt("WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello\n").unwrap();
assert!(!lossy);
assert!(srt.starts_with("1\n"));
assert!(srt_to_webvtt(&srt).unwrap().starts_with("WEBVTT"));

// The matrix says up front what converts and what does not.
assert!(check(SourceFormat::Cea608, TargetFormat::Srt).is_ok());
assert!(check(SourceFormat::DvbBitmapSubtitle, TargetFormat::WebVtt).is_err());
```

CEA-608 (feature `cc-data`): `Cea608ToWebVtt::new(Cea608Channel::Cc1)`, then
`push_cc_data(pts_90k, &cc_data_bytes)` per access unit, `finalize(end_pts)`, and
`into_webvtt()` / `into_srt()`, each returning `Converted { text, report }`: the
report lists what the conversion did not carry (positions, styling, unmappable
characters, 708 delays, timeline breaks). See `examples/cc_to_webvtt.rs`.

## What is implemented

- `Cea608ToWebVtt` / `Cea708ToWebVtt` / `TeletextToWebVtt`: raw-bytes-in,
  WebVTT-or-SRT-out wrappers over this crate's `Cea608CueExtractor` /
  `Cea708CueExtractor` / `TeletextCueExtractor` (which own the roll-up /
  pop-on / paint-on cue-boundary detection). Shared finishing
  methods: `finalize`, `cues`, `into_cues`, `into_webvtt`, `into_srt`.
- `parse_webvtt` (returns `ParsedWebVtt` with a `lossy` flag), `write_document`,
  `write_segment`, `cue_block`; `parse_srt`, `write_srt`, `format_srt_timestamp`;
  `webvtt_to_srt`, `srt_to_webvtt`.
- `ttml_to_webvtt` / `ttml_to_srt` / `parse_ttml` (feature `ttml`): TTML / IMSC 1.1
  Text to cues (`StyledCue`) and to WebVTT / SRT, returning `Converted { text,
  report }`; the caller supplies `TtmlLimits::for_profile(broadcast_core::Profile::Server)
      .with_xml(xml)
      .with_max_style_depth(max_style_depth)`. `write_imsc_text`,
  `imsc_text_from_cues` / `_webvtt` / `_srt` and `into_imsc_text` write IMSC 1.1
  Text with `ttp:tickRate="90000"` times (exact), a region per CEA-608
  placement (`PlacedCue`, `Placement`), and a report.
- `ConversionReport` / `Converted` / `Feature` / `ReportItem` (available with
  `cc-data` or `teletext`, not just `ttml`): the extractors and converters expose
  `take_report()`, which drains what extraction left out since the last read.
- `matrix`: `MATRIX`, `MatrixEntry`, `SourceFormat`, `TargetFormat`, `Support`,
  `lookup` (returns `Option`, never panics), `check` (returns `Error::Unsupported`
  with the reason).
- Hardened parsing: digits-only timestamps, end before start rejected, CR / CRLF
  folded to LF on write; the timestamp grammar lives once in this crate
  (`text`), the 33-bit PTS unroll and odd parity come from `timed_metadata` /
  `broadcast_common` (one copy each).

## Design notes

- `no_std` + `alloc` core; `Error` and the format enums are `#[non_exhaustive]`.
- No wire format of its own, so the workspace byte round-trip invariant does not
  apply; behaviour is pinned by real-capture tests (real TS captions, SCC
  reference files, real SRT / WebVTT fixtures) instead.
- Gaps are explicit in types and docs, never degraded silently.

## Related crates

Depends on `timed-metadata` (`timed_metadata::MediaTime`, the 33-bit PTS unroll), `cc-data`,
`dvb-vbi` (carriage and EN 300 706 page decode), `broadcast-common`. Siblings: `dvb-subtitle` (bitmap segments), `ttml-subtitle`
(TTML/IMSC parsing and validation).

## MSRV and licence

Rust **1.95.0**. MIT OR Apache-2.0.

## Examples

```sh
cargo run -p caption-convert --example cc_to_webvtt
cargo run -p caption-convert --example webvtt_to_srt
cargo run -p caption-convert --example ttml_to_webvtt
cargo run -p caption-convert --example teletext_to_webvtt
cargo run -p caption-convert --example cea708_to_srt
cargo run -p caption-convert --example captions_to_imsc
```
