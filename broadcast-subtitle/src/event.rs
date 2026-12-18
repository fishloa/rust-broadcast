//! The display event vocabulary: one page state at a 90 kHz PTS.
//!
//! A [`SubtitleEvent::Show`] replaces whatever is on screen (a DVB bitmap
//! page or a teletext page is a whole state) and a [`SubtitleEvent::Clear`]
//! removes it; events carry no callbacks and the PTS is the caller's clock's.

use alloc::vec::Vec;
use core::time::Duration;

/// The display the page is rendered on: DVB `DisplayGeometry` (the DDS
/// display size, or 720×576 without a DDS, EN 300 743 §5.1.3), or the
/// 625-line 720×576 teletext display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DisplaySize {
    /// Display width in pixels.
    pub width: u16,
    /// Display height in lines.
    pub height: u16,
}

/// The teletext styled span `dvb-vbi` renders (column, cells, foreground and
/// background colour, flash and conceal; EN 300 706 §12.2 Table 26), reused
/// rather than redefined.
pub use dvb_vbi::StyledSpan as Span;

/// One page state at a 90 kHz PTS.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SubtitleEvent {
    /// What is on screen at `pts`: DVB bitmap regions or teletext text rows.
    Show {
        /// The 90 kHz PTS of the display set (its PCS's PES, EN 300 743
        /// §5.1.2) or of the PES that completed the teletext page (EN 300 706
        /// §7.2.1).
        pts: u64,
        /// DVB `page_time_out` in seconds (EN 300 743 §7.2.2), from the last
        /// page composition segment; `None` for teletext, whose pages are
        /// cleared by an erase or an empty page.
        timeout: Option<Duration>,
        /// The display the items are positioned on.
        display: DisplaySize,
        /// The visible regions (DVB, in PCS list order) or styled text rows
        /// (teletext, in row order).
        items: Vec<Item>,
    },
    /// Nothing is shown at `pts`: a DVB page composition with no region, or a
    /// teletext page with no displayed row.
    Clear {
        /// The 90 kHz PTS of the display set or page that cleared the screen.
        pts: u64,
    },
}

impl SubtitleEvent {
    /// The 90 kHz PTS the event takes effect at.
    #[must_use]
    pub fn pts(&self) -> u64 {
        match self {
            SubtitleEvent::Show { pts, .. } | SubtitleEvent::Clear { pts } => *pts,
        }
    }
}

/// One item of a [`SubtitleEvent::Show`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Item {
    /// A DVB bitmap region at its absolute position on the display, straight
    /// RGBA8 rows around premultiplied RGBA8: `r' = round(r * a / 255)` per
    /// colour channel, `width * height * 4` bytes, row-major.
    Bitmap {
        /// Absolute horizontal position of the region's top-left pixel (the
        /// DDS window minimum added).
        x: u16,
        /// Absolute vertical position of the region's top line.
        y: u16,
        /// Width in pixels.
        width: u16,
        /// Height in lines.
        height: u16,
        /// Premultiplied RGBA8, `width * height * 4` bytes, row-major.
        rgba: Vec<u8>,
    },
    /// One displayed teletext row (EN 300 706 §12.2 spacing attributes
    /// applied), its spans in column order.
    TextRow {
        /// Display row number, 1..=24 (row 0 is the page header).
        row: u8,
        /// Whether double-height (0/D) is in force on the row.
        double_height: bool,
        /// Runs of adjacent cells sharing one style.
        spans: Vec<Span>,
    },
}
