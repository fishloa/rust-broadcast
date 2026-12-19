# dvb-vbi 0.10.1

_Released 2026-12-19._

Teletext subtitles: `PageAssembler` now reports a completed page with its Level 1 styled rows, and page termination follows EN 300 706 §7.2.1 (parallel and serial transmission modes). `PageAssembler::push()` returns `Option<CompletedPage>` — `Some` on the header that terminates the tracked page's transmission — and `display_text()` is unchanged.

## Upgrading

`PageAssembler::push()` keeps its arguments and now returns `Option<CompletedPage>`; a caller that only feeds fields ignores the value, a caller that wants the page takes it:

```rust
// before
assembler.push(&field);
let text = assembler.display_text();
// after
if let Some(page) = assembler.push(&field) {
    let header = page.header();
    let rows: &[StyledRow] = page.rows();
}
let rows = assembler.styled_rows();
```

Page boundaries move in serial mode (C11 = 1: any magazine's header ends the page) and a header that does not decode still ends a transmission in progress. Both changes are technically breaking and ship as a patch under the workspace's 0.x policy.

## Changes in detail

### Changed

- Technically breaking: `PageAssembler::push()` now returns `Option<CompletedPage>`: `Some` when the field is the page header that terminates the tracked page's transmission (EN 300 706 §7.2.1), carrying the decoded header that began it and the page's styled rows as they stood at the end of that transmission (before the terminating header is applied). Callers that only feed fields ignore the result; `push` is still called the same way.
- Technically breaking: page termination follows §7.2.1 rather than the Table 2 wording: in parallel transmission mode (C11 = 0) the next page header of the same magazine ends the page, in serial mode (C11 = 1) any magazine's header does. A header that does not decode still ends a transmission in progress.

### Added

- `PageAssembler::styled_rows()`: the page's displayed rows with the EN 300 706 §12.2 Table 26 Level-1 spacing attributes applied (colours, flash, conceal, double height, box mode, mosaics), as `StyledRow`/`StyledSpan`/`StyledCell`/`TeletextStyle`/`TeletextColour`/`MosaicBlocks`/`MosaicLayout`. `display_text()` is unchanged (#5047).
- `CompletedPage`: the header that began one page transmission plus its styled rows.

---

Published from tag `dvb-vbi-v0.10.1`.
