# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
