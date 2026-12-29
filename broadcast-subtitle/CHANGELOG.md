# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.1] - 2026-12-29
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.1.0] - 2026-12-19
### Added

- New crate `broadcast-subtitle` (0.1.0, unpublished): timed subtitle events
  for a player over DVB bitmap subtitles (ETSI EN 300 743) and teletext
  subtitles (ETSI EN 300 706 via EN 301 775).
- `SubtitleSource` selects one service from a PMT descriptor entry:
  `from_subtitling_descriptor_entry` (EN 300 468 Table 26 DVB subtitle types)
  and `from_teletext_descriptor_entry` (Table 102 teletext_type 0x02 and 0x05;
  magazine 0 -> 8); anything else is `Error::NotSubtitles`.
- `SubtitleLimits`: caller-supplied bounds with a `for_profile` preset and
  `with_*` setters, no `Default`.
- `SubtitleDecoder` (`new`, `push_pes`, `poll`, `finish`, `take_damage`) over
  one service: DVB display sets through `dvb-subtitle` (`Show` with
  `timeout = Some(page_time_out)`, every region premultiplied; `Clear` for a
  page composition with no region) and teletext pages through `dvb-vbi`
  (`Show` of styled rows at the PTS of the PES that completed the page, an
  inhibited page nothing, an empty page `Clear`). A `data_identifier` that is
  not the source's format, a field the parser refuses and a DVB PTS step
  backwards are `Damage`, never a silent skip. `push_pes` returns
  `Error::Full` when a push could exceed `max_pending_events`, with the state
  unchanged (back-pressure, never a drop). The bound is strict: it is checked
  before any mutation from the PES's own upper bound (a DVB PES completes at
  most one event; a teletext PES completes one event per page header of the
  target magazine it carries), so the queue never exceeds the bound. One PES
  whose own upper bound exceeds the bound returns
  `Error::PesExceedsPendingBound { events, limit }` even into an empty queue;
  raise the bound and push the same PES again.
- `SubtitleEvent::{Show, Clear}`, `Item::{Bitmap, TextRow}`, `DisplaySize`
  and the teletext `Span` (`dvb-vbi`'s `StyledSpan`, re-exported).
- Real-capture goldens: France TNT 0x0096 (19 events, straight hashes equal
  to `dvb-subtitle`'s pinned ones), TSDuck `test-012.ts` teletext page 889
  (nine cues equal to TSDuck's reference SRT text), Hot Bird page 770
  (1473 Shows) and page 774 (8 Shows, one per MHP carousel rotation).
  Fuzz target `subtitle_decoder`; examples `dump_events` and
  `first_show_pam`.
