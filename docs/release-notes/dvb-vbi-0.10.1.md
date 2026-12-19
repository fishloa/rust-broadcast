# dvb-vbi 0.10.1

_Released 2026-12-19._

### Breaking

- `PageAssembler::push()` now returns `Option<CompletedPage>`: `Some` when the field is the page header that terminates the tracked page's transmission (EN 300 706 §7.2.1), carrying the decoded header that began it and the page's styled rows as they stood at the end of that transmission (before the terminating header is applied). Callers that only feed fields ignore the result; `push` is still called the same way.
- Page termination follows §7.2.1 rather than the Table 2 wording: in parallel transmission mode (C11 = 0) the next page header of the same magazine ends the page, in serial mode (C11 = 1) any magazine's header does. A header that does not decode still ends a transmission in progress.

### Added

- `PageAssembler::styled_rows()`: the page's displayed rows with the EN 300 706 §12.2 Table 26 Level-1 spacing attributes applied (colours, flash, conceal, double height, box mode, mosaics), as `StyledRow`/`StyledSpan`/`StyledCell`/`TeletextStyle`/`TeletextColour`/`MosaicBlocks`/`MosaicLayout`. `display_text()` is unchanged (#5047).
- `CompletedPage`: the header that began one page transmission plus its styled rows.

---

Published from tag `dvb-vbi-v0.10.1`.
