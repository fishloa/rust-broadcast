# broadcast-subtitle 0.1.0

_Released 2026-12-18._

First release of `broadcast-subtitle`: timed subtitle events for a player over DVB bitmap subtitles (ETSI EN 300 743 V1.6.1) and teletext subtitles (ETSI EN 300 706 V1.2.1 pages carried per ETSI EN 301 775 V1.2.1), as one vocabulary of `Show` and `Clear` events. The signal decoding stays in `dvb-subtitle` and `dvb-vbi`; this crate picks one service from the PMT descriptors, feeds each PES data field with its 90 kHz PTS to that decoder, and returns whole page states.

## What it does

- `SubtitleSource` selects one service from a PMT descriptor entry (EN 300 468 V1.20.1 Table 26 subtitling_descriptor DVB subtitle types, Table 102 teletext_descriptor types 0x02 and 0x05; magazine 0 is magazine 8); anything else is `Error::NotSubtitles`.
- `SubtitleDecoder` (`push_pes`, `poll`, `finish`, `take_damage`): DVB display sets become `Show { pts, timeout: Some(page_time_out), display, items }` with every region premultiplied (`r' = round(r * a / 255)`, half up) at its absolute position (the DDS window minimum added), or `Clear` when the page composition lists no region; teletext pages become `Show` of styled rows (`Span` = `dvb-vbi`'s `StyledSpan`) at the PTS of the PES that completed the page, `Clear` for an empty page, nothing for an inhibited page.
- `SubtitleLimits` has no `Default`: start from `for_profile(Profile)` and replace any bound with its `with_*` setter. A full pending-event queue is back-pressure (`Error::Full`, state unchanged), never a drop. Everything the decoders leave out is reported through `take_damage` as `broadcast_core::damage::Damage`: a wrong `data_identifier`, a field the parser refuses, a DVB PTS stepping backwards (EN 300 743 §8.3).

## Verification

- France TNT `france-tnt-uhf32-si-audio.ts` (private) PID 0x0096: 19 events (9 Shows, 10 Clears), every Show's timeout, display and region rectangles pinned; the straight-alpha hashes equal `dvb-subtitle`'s pinned decoder goldens.
- TSDuck `test-012.ts` teletext page 889: nine Shows whose two lines equal TSDuck's own reference SRT (`reference/test-012/test-012.tsp344.srt`) as the independent oracle.
- Hot Bird `hotbird-mhp-si.ts` (private): page 770 (PID 0x6F3) 1473 Shows; page 774 (PID 0x653) 8 Shows (one per MHP carousel rotation; the capture is 6 s long).
- Fuzz target `subtitle_decoder`: arbitrary PES data fields into `push_pes` for both source kinds under small limits, asserting the pending queue and region pixel bounds. A 60 s campaign over the seeded corpus ran 675 980 inputs with no crash.
- Examples `dump_events` and `first_show_pam` run against the committed TS fixtures.

First release. The crate has never been published, so nothing below is a change for an existing caller; the entries describe what 0.1.0 contains.

### Added

- `broadcast-subtitle` 0.1.0: `SubtitleSource`, `SubtitleDecoder`, `SubtitleEvent`, `Item`, `DisplaySize`, `Span`, `SubtitleLimits`, `Error`.
- `no_std` + `alloc` with `std` on by default (DVB progressive pixel blocks inflate through `dvb-subtitle/std`).

---

Published from tag `broadcast-subtitle-v0.1.0`.
