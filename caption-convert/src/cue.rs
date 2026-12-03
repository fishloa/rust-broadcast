//! Extracted caption cue + the CEA-608/708/Teletext cue extractors.
//!
//! CTA-608-E / CTA-708-E for the caption semantics (decode owned entirely by
//! the `cc-data` crate), ETSI EN 300 706 for the Teletext page decode (owned
//! by `dvb-vbi::teletext`), and the curated WebVTT cue rules for the payload.
//!
//! # Cue-boundary detection (the key design decision)
//!
//! `cc-data`'s decoders expose only *state* (`channel_text()` /
//! `service_text()`), not a "just committed" event. This module derives cue
//! boundaries by **diffing that displayed text before and after each fed
//! frame**:
//!
//! - **Pop-on**: `channel_text()`/`screen()` reflect only the *displayed*
//!   memory; while composing a caption (RCL -> PAC -> characters) writes go
//!   to the *non-displayed* buffer and produce no diff. The buffers swap only
//!   on EOC, so a diff-detected boundary is *exactly* the EOC commit event,
//!   and the next diff (typically an EDM erase, or the next EOC) is exactly
//!   the "next erase/replace" the spec notes describe.
//! - **Roll-up** / **paint-on**: characters are written directly to the
//!   displayed buffer, so a diff can fire on every visible change (finer
//!   grained than "one cue per committed row"). In practice a roll-up row is
//!   usually written in one batch before the next control code, so real
//!   streams still produce one boundary per row; pathologically slow
//!   per-character delivery would fragment further. Documented as a known
//!   simplification (see the curated `webvtt-rules.md`'s 608/708 mapping
//!   notes).
//!
//! # Documented losses (round-trip is NOT claimed; conversion is lossy)
//!
//! - **Placement**: no `line`/`position`/`align` cue settings are emitted --
//!   the curated rules allow omitting them ("otherwise omit (player
//!   defaults)"); row/column/window-anchor information from 608 PACs / 708
//!   window geometry is dropped.
//! - **Styling**: italics/underline/colour (608 mid-row/PAC attributes, 708
//!   pen attributes) are not carried into the payload as `<i>`/`<u>`/`<c>`
//!   tags; only plain decoded text is emitted.
//! - **708 scope**: only a single service's window text (`service_text`) is
//!   read; multi-window overlap ordering beyond priority, and non-service-1
//!   services, are the caller's choice of `service_number` but are not
//!   auto-merged across services.
//! - **Roll-up granularity**: see cue-boundary detection above.
use alloc::string::String;
#[cfg(any(feature = "cc-data", feature = "teletext"))]
use alloc::vec::Vec;
use timed_metadata::MediaTime;

/// A single extracted caption cue: display text plus its media-timeline span.
///
/// `start`/`end` are wrap-unrolled 90 kHz [`MediaTime`] instants (see
/// [`timed_metadata::Timeline`]). `text` may contain embedded `\n` for
/// multi-line captions (e.g. a 2-row CEA-608 roll-up window);
/// [`cue_block`](crate::cue_block) emits each line of `text` as its own
/// WebVTT payload line.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Cue {
    /// Cue start: the commit-event PTS (CEA-608 EOC / roll-up row reveal /
    /// CEA-708 window-visible transition) — see this module's docs.
    pub start: MediaTime,
    /// Cue end: the PTS of the next erase/replace event.
    pub end: MediaTime,
    /// Cue display text: plain, unescaped, unstyled (see this module's docs
    /// on documented losses).
    pub text: String,
}

/// Where on the 15-row, 32-column CEA-608 caption grid a cue sits (CTA-608-E
/// §6; rows count from the top, columns from the left, both from 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Placement {
    /// First occupied row.
    pub first_row: u8,
    /// Number of rows from `first_row` to the last occupied one.
    pub row_count: u8,
    /// Leftmost occupied column.
    pub first_column: u8,
}

/// A [`Cue`] with the [`Placement`] its source gave it, if any. Only CEA-608
/// carries a position through extraction; CEA-708 window geometry and
/// Teletext rows are not extracted, so those cues have none.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlacedCue {
    /// The cue.
    pub cue: Cue,
    /// Where it sits, when the source said.
    pub placement: Option<Placement>,
}

impl PlacedCue {
    /// A cue with no placement.
    #[must_use]
    pub fn unplaced(cue: Cue) -> Self {
        PlacedCue {
            cue,
            placement: None,
        }
    }
}

#[cfg(feature = "cc-data")]
fn cea608_placement(screen: &cc_data::decode::Cea608Screen) -> Option<Placement> {
    let mut rows = screen.rows().iter().enumerate().filter_map(|(i, row)| {
        let first = row
            .styled_cells()
            .into_iter()
            .find(|(_, c)| !c.ch.is_whitespace())
            .map(|(col, _)| col)?;
        Some((i, first))
    });
    let (first_row, mut first_column) = rows.next()?;
    let mut last_row = first_row;
    for (i, col) in rows {
        last_row = i;
        first_column = first_column.min(col);
    }
    Some(Placement {
        first_row: u8::try_from(first_row).ok()?,
        row_count: u8::try_from(last_row - first_row + 1).ok()?,
        first_column: u8::try_from(first_column).ok()?,
    })
}

#[cfg(feature = "cc-data")]
fn cea608_styled(screen: &cc_data::decode::Cea608Screen) -> bool {
    use cc_data::decode::Cea608Color;
    screen.rows().iter().any(|row| {
        row.styled_cells()
            .iter()
            .any(|(_, c)| c.italics || c.underline || c.color != Cea608Color::White)
    })
}

#[cfg(feature = "cc-data")]
fn cea708_styled(windows: &[Option<cc_data::decode::Window>]) -> bool {
    use cc_data::decode::{EdgeType, FontStyle, PenOffset, PenSize, WindowState};
    windows.iter().flatten().any(|w| {
        w.state == WindowState::Visible
            && (w.italics
                || w.underline
                || w.edge_type != EdgeType::None
                || w.pen_size != PenSize::Standard
                || w.pen_offset != PenOffset::Normal
                || w.font_style != FontStyle::Default)
    })
}

/// The cue currently on screen: its start and text, not yet closed by an
/// erase or replace.
#[cfg(any(feature = "cc-data", feature = "teletext"))]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OpenCue {
    /// Wrap-unrolled start in 90 kHz ticks, the same timeline as [`Cue::start`].
    pub start_pts_90k: u64,
    /// Display text, as [`Cue::text`].
    pub text: String,
}

/// The cue on screen: its start on the effective timeline, text, position
/// and whether the source styled it.
#[cfg(any(feature = "cc-data", feature = "teletext"))]
struct Open {
    start: u64,
    text: String,
    placement: Option<Placement>,
    styled: bool,
}

/// Shared diff-based boundary tracker used by the 608, 708, and Teletext
/// extractors: unrolls the 33-bit PTS and turns "displayed text changed"
/// transitions into completed [`Cue`]s.
///
/// Frames are fed in presentation order, so a PTS that steps back is a break
/// in the source's timeline (a splice, a programme change, an encoder
/// restart). The open cue is closed at the last time seen before the step and
/// the timeline continues from there: `offset` is what the unrolled PTS is
/// shifted by so that no cue starts before the last one ended.
#[cfg(any(feature = "cc-data", feature = "teletext"))]
struct DiffState {
    unroller: timed_metadata::PtsUnroller,
    open: Option<Open>,
    placements: Vec<Option<Placement>>,
    last: u64,
    offset: u64,
    report: crate::report::ConversionReport,
}

#[cfg(any(feature = "cc-data", feature = "teletext"))]
impl DiffState {
    fn new() -> Self {
        DiffState {
            unroller: timed_metadata::PtsUnroller::default(),
            open: None,
            placements: Vec::new(),
            last: 0,
            offset: 0,
            report: crate::report::ConversionReport::default(),
        }
    }

    fn advance(&mut self, pts33: u64, cues: &mut Vec<Cue>) -> u64 {
        let raw = self.unroller.unroll(pts33);
        let effective = raw.saturating_add(self.offset);
        if effective >= self.last {
            self.last = effective;
            return effective;
        }
        let last = self.last;
        if let Some(open) = self.open.take() {
            self.close(cues, open, last);
        }
        self.report
            .record(crate::report::Feature::TimelineDiscontinuity, None);
        self.offset = last.saturating_sub(raw);
        last
    }

    /// Observe the decoded text at `ticks`; push a completed cue into `cues`
    /// when the text differs from the currently open cue (or, if none is
    /// open, when the new text is non-empty).
    fn observe(
        &mut self,
        ticks: u64,
        text: String,
        placement: Option<Placement>,
        styled: bool,
        cues: &mut Vec<Cue>,
    ) {
        let changed = match &self.open {
            Some(open) => open.text != text,
            None => !text.is_empty(),
        };
        if !changed {
            if let Some(open) = &mut self.open {
                open.styled |= styled;
            }
            return;
        }
        if let Some(open) = self.open.take() {
            self.close(cues, open, ticks);
        }
        if !text.is_empty() {
            self.open = Some(Open {
                start: ticks,
                text,
                placement,
                styled,
            });
        }
    }

    fn close(&mut self, cues: &mut Vec<Cue>, open: Open, end: u64) {
        use crate::report::Feature;
        if open.text.is_empty() {
            return;
        }
        if end <= open.start {
            self.report.record(Feature::BelowTimeResolution, None);
            return;
        }
        if open.styled {
            self.report.record(Feature::Style, None);
        }
        let unmapped = open.text.chars().filter(|&c| c == '\u{FFFD}').count();
        if unmapped > 0 {
            self.report
                .record_many(Feature::UnmappableCharacter, None, unmapped);
        }
        self.placements.push(open.placement);
        cues.push(Cue {
            start: MediaTime::from_90khz_ticks(open.start),
            end: MediaTime::from_90khz_ticks(end),
            text: open.text,
        });
    }

    fn take_placements(&mut self) -> Vec<Option<Placement>> {
        core::mem::take(&mut self.placements)
    }

    fn take_report(&mut self) -> crate::report::ConversionReport {
        core::mem::take(&mut self.report)
    }

    fn open_cue(&self) -> Option<OpenCue> {
        self.open.as_ref().map(|open| OpenCue {
            start_pts_90k: open.start,
            text: open.text.clone(),
        })
    }

    /// Close any still-open cue at end of stream (or a channel/service reset).
    fn finalize(&mut self, ticks: u64, cues: &mut Vec<Cue>) {
        if let Some(open) = self.open.take() {
            self.close(cues, open, ticks);
        }
    }
}

/// Extracts [`Cue`]s from a single CEA-608 data channel (CTA-608-E),
/// wrapping a `cc-data` [`cc_data::decode::Cea608Decoder`].
///
/// Feed it one access unit's CEA-608 triplets at a time, tagged with that
/// access unit's raw (non-unrolled) 33-bit PTS, via [`push_frame`]; call
/// [`finalize`] at end of stream to close any still-open cue.
///
/// [`push_frame`]: Cea608CueExtractor::push_frame
/// [`finalize`]: Cea608CueExtractor::finalize
///
/// ```
/// use caption_convert::Cea608CueExtractor;
/// use cc_data::{CcTriplet, CcType};
/// use cc_data::decode::Cea608Channel;
///
/// fn pair(pts: u64, b1: u8, b2: u8) -> (u64, CcTriplet) {
///     (
///         pts,
///         CcTriplet { cc_valid: true, cc_type: CcType::Ntsc608Field1, cc_data_1: b1, cc_data_2: b2 },
///     )
/// }
///
/// let mut ex = Cea608CueExtractor::new(Cea608Channel::Cc1);
/// let frames = [
///     pair(0, 0x14, 0x20),       // RCL
///     pair(1, 0x14, 0x70),       // PAC row 15
///     pair(2, b'H', b'I'),       // "HI"
///     pair(3, 0x14, 0x2F),       // EOC -> commits "HI"
///     pair(4, 0x14, 0x2C),       // EDM -> erases
/// ];
/// for (pts, t) in frames {
///     ex.push_frame(pts, core::slice::from_ref(&t));
/// }
/// let cues = ex.cues();
/// assert_eq!(cues.len(), 1);
/// assert_eq!(cues[0].text, "HI");
/// ```
#[cfg(feature = "cc-data")]
#[cfg_attr(docsrs, doc(cfg(feature = "cc-data")))]
pub struct Cea608CueExtractor {
    decoder: cc_data::decode::Cea608Decoder,
    channel: cc_data::decode::Cea608Channel,
    state: DiffState,
    cues: Vec<Cue>,
}

#[cfg(feature = "cc-data")]
#[cfg_attr(docsrs, doc(cfg(feature = "cc-data")))]
impl Cea608CueExtractor {
    /// A new extractor tracking the given CEA-608 data channel (e.g. `Cc1`).
    #[must_use]
    pub fn new(channel: cc_data::decode::Cea608Channel) -> Self {
        Cea608CueExtractor {
            decoder: cc_data::decode::Cea608Decoder::new(),
            channel,
            state: DiffState::new(),
            cues: Vec::new(),
        }
    }

    /// Feed one access unit's CEA-608 triplets (already demuxed from its
    /// `cc_data()`), tagged with that access unit's raw 33-bit PTS. Non-608
    /// triplets in `triplets` are ignored.
    pub fn push_frame(&mut self, pts33: u64, triplets: &[cc_data::CcTriplet]) {
        let ticks = self.state.advance(pts33, &mut self.cues);
        self.decoder
            .push_triplets(triplets.iter().filter(|t| t.cc_type.is_cea608()));
        let text = self.decoder.channel_text(self.channel);
        let screen = self.decoder.screen(self.channel);
        let placement = cea608_placement(screen);
        let styled = cea608_styled(screen);
        self.state
            .observe(ticks, text, placement, styled, &mut self.cues);
    }

    /// Close any still-open cue at end of stream, at `end_pts33`.
    pub fn finalize(&mut self, end_pts33: u64) {
        let ticks = self.state.advance(end_pts33, &mut self.cues);
        self.state.finalize(ticks, &mut self.cues);
    }

    /// What extraction left out since the last call: cues that never had a
    /// duration, a timeline break, styling and unmappable characters. Reading
    /// it clears it.
    pub fn take_report(&mut self) -> crate::report::ConversionReport {
        self.state.take_report()
    }

    /// Remove and return every cue whose end is already known, in start-time
    /// order. Each cue is returned exactly once. A live session calls this
    /// after every frame so it holds only the open cue; one that never does
    /// accumulates every cue since the start.
    pub fn take_closed_cues(&mut self) -> Vec<Cue> {
        self.state.take_placements();
        core::mem::take(&mut self.cues)
    }

    /// As [`take_closed_cues`](Self::take_closed_cues), each cue with the
    /// [`Placement`] the source gave it, when it gave one.
    pub fn take_closed_placed_cues(&mut self) -> Vec<PlacedCue> {
        let placements = self.state.take_placements();
        core::mem::take(&mut self.cues)
            .into_iter()
            .zip(placements)
            .map(|(cue, placement)| PlacedCue { cue, placement })
            .collect()
    }

    /// The cue currently on screen, if any, without removing it.
    #[must_use]
    pub fn open_cue(&self) -> Option<OpenCue> {
        self.state.open_cue()
    }

    /// The cues extracted so far, in order, excluding any already taken with
    /// [`take_closed_cues`](Self::take_closed_cues).
    #[must_use]
    pub fn cues(&self) -> &[Cue] {
        &self.cues
    }

    /// Consume the extractor, returning the extracted cues.
    #[must_use]
    pub fn into_cues(self) -> Vec<Cue> {
        self.cues
    }

    /// Consume the extractor, returning the extracted cues with the
    /// [`Placement`] the source gave each.
    #[must_use]
    pub fn into_placed_cues(mut self) -> Vec<PlacedCue> {
        self.take_closed_placed_cues()
    }
}

/// Extracts [`Cue`]s from a single CEA-708 (DTVCC) service (CTA-708-E),
/// wrapping a `cc-data` [`cc_data::decode::Cea708Decoder`].
///
/// Reads [`cc_data::decode::Cea708Decoder::service_text`] for the configured
/// service number (`1`-`6`; service 1 is the primary caption service) after
/// each fed frame — see this module's docs for the diff-based boundary design
/// and its documented losses (styling, window geometry, cross-service
/// merging).
#[cfg(feature = "cc-data")]
#[cfg_attr(docsrs, doc(cfg(feature = "cc-data")))]
pub struct Cea708CueExtractor {
    decoder: cc_data::decode::Cea708Decoder,
    service_number: usize,
    delays_seen: usize,
    state: DiffState,
    cues: Vec<Cue>,
}

#[cfg(feature = "cc-data")]
#[cfg_attr(docsrs, doc(cfg(feature = "cc-data")))]
impl Cea708CueExtractor {
    /// A new extractor tracking the given CEA-708 service number (`1`-`6`).
    #[must_use]
    pub fn new(service_number: usize) -> Self {
        Cea708CueExtractor {
            decoder: cc_data::decode::Cea708Decoder::new(),
            service_number,
            delays_seen: 0,
            state: DiffState::new(),
            cues: Vec::new(),
        }
    }

    /// Feed one access unit's CEA-708 triplets (already demuxed from its
    /// `cc_data()`), tagged with that access unit's raw 33-bit PTS. Non-708
    /// triplets in `triplets` are ignored.
    pub fn push_frame(&mut self, pts33: u64, triplets: &[cc_data::CcTriplet]) {
        let ticks = self.state.advance(pts33, &mut self.cues);
        self.decoder
            .push_triplets(triplets.iter().filter(|t| t.cc_type.is_cea708()));
        let delays = self.decoder.delay_commands_ignored(self.service_number);
        self.state.report.record_many(
            crate::report::Feature::DelayIgnored,
            None,
            delays - self.delays_seen,
        );
        self.delays_seen = delays;
        let text = self.decoder.service_text(self.service_number);
        let styled = cea708_styled(self.decoder.windows(self.service_number));
        self.state
            .observe(ticks, text, None, styled, &mut self.cues);
    }

    /// Close any still-open cue at end of stream, at `end_pts33`.
    pub fn finalize(&mut self, end_pts33: u64) {
        let ticks = self.state.advance(end_pts33, &mut self.cues);
        self.state.finalize(ticks, &mut self.cues);
    }

    /// What extraction left out since the last call: cues that never had a
    /// duration, a timeline break, styling and unmappable characters. Reading
    /// it clears it.
    pub fn take_report(&mut self) -> crate::report::ConversionReport {
        self.state.take_report()
    }

    /// Remove and return every cue whose end is already known, in start-time
    /// order. Each cue is returned exactly once. A live session calls this
    /// after every frame so it holds only the open cue; one that never does
    /// accumulates every cue since the start.
    pub fn take_closed_cues(&mut self) -> Vec<Cue> {
        self.state.take_placements();
        core::mem::take(&mut self.cues)
    }

    /// As [`take_closed_cues`](Self::take_closed_cues), each cue with the
    /// [`Placement`] the source gave it, when it gave one.
    pub fn take_closed_placed_cues(&mut self) -> Vec<PlacedCue> {
        let placements = self.state.take_placements();
        core::mem::take(&mut self.cues)
            .into_iter()
            .zip(placements)
            .map(|(cue, placement)| PlacedCue { cue, placement })
            .collect()
    }

    /// The cue currently on screen, if any, without removing it.
    #[must_use]
    pub fn open_cue(&self) -> Option<OpenCue> {
        self.state.open_cue()
    }

    /// The cues extracted so far, in order, excluding any already taken with
    /// [`take_closed_cues`](Self::take_closed_cues).
    #[must_use]
    pub fn cues(&self) -> &[Cue] {
        &self.cues
    }

    /// Consume the extractor, returning the extracted cues.
    #[must_use]
    pub fn into_cues(self) -> Vec<Cue> {
        self.cues
    }

    /// Consume the extractor, returning the extracted cues with the
    /// [`Placement`] the source gave each.
    #[must_use]
    pub fn into_placed_cues(mut self) -> Vec<PlacedCue> {
        self.take_closed_placed_cues()
    }
}

/// Extracts [`Cue`]s from an EBU Teletext (ETSI EN 300 706) subtitle page,
/// feature `teletext`, layered on `dvb-vbi`'s carriage
/// ([`dvb_vbi::TeletextDataField`], ETSI EN 301 775 §4.5) and its EN 300 706
/// page decode ([`dvb_vbi::teletext::PageAssembler`]).
///
/// Tracks a single `(magazine, page)` — the caller supplies these (typically
/// known from the carrying service's SI, e.g. a DVB VBI/teletext descriptor's
/// page association). Feed every [`dvb_vbi::TeletextDataField`] carried by
/// one access unit at a time via [`push_frame`], tagged with that access
/// unit's raw (non-unrolled) 33-bit PTS; call [`finalize`] at end of stream.
///
/// Cue boundaries are derived the same way as the CEA extractors (see this
/// module's docs): a diff on the currently-displayed text (rows 1-24,
/// non-empty, joined with `\n`) after each fed frame. A page's C4 (erase
/// page) control bit clears the row buffer, which — combined with the diff —
/// naturally produces a cue boundary when a subtitle disappears.
///
/// [`push_frame`]: TeletextCueExtractor::push_frame
/// [`finalize`]: TeletextCueExtractor::finalize
///
/// ```
/// use caption_convert::TeletextCueExtractor;
/// use dvb_vbi::{TeletextDataField, LineHeader, FRAMING_CODE_EBU};
///
/// // Build one page-header packet (magazine 8, page 0x88, subtitle+erase
/// // set) and one row-1 packet ("HI"), using the crate's own verified
/// // Hamming-8/4 / odd-parity encoders (see `webvtt::teletext` tests).
/// # fn hamming(n: u8) -> u8 {
/// #     let (d1,d2,d3,d4) = (n&1,(n>>1)&1,(n>>2)&1,(n>>3)&1);
/// #     let p1=1^d1^d3^d4; let p2=1^d1^d2^d4; let p3=1^d1^d2^d3;
/// #     let p4=1^p1^d1^p2^d2^p3^d3^d4;
/// #     p1|(d1<<1)|(p2<<2)|(d2<<3)|(p3<<4)|(d3<<5)|(p4<<6)|(d4<<7)
/// # }
/// # use broadcast_common::parity::set_odd_parity as parity;
/// let mut header = [0u8; 42];
/// header[0] = hamming(0); // magazine field 0 -> magazine 8, row 0
/// header[1] = hamming(0);
/// header[2] = hamming(8); // page units
/// header[3] = hamming(8); // page tens -> page 0x88
/// header[5] = hamming(0b1000); // C4 erase_page
/// header[7] = hamming(0b1000); // C6 subtitle
/// for b in header.iter_mut().skip(10) { *b = parity(0x20); }
///
/// let mut row1 = [0u8; 42];
/// row1[0] = hamming(0 | (1 << 3)); // magazine 8, Y bit0 = 1 (row 1)
/// row1[1] = hamming(0);            // Y bits 1..4 = 0
/// row1[2] = parity(0x0B); // Start Box, doubled
/// row1[3] = parity(0x0B);
/// row1[4] = parity(b'H');
/// row1[5] = parity(b'I');
/// row1[6] = parity(0x0A); // End Box
/// for b in row1.iter_mut().skip(7) { *b = parity(0x20); }
///
/// // EN 300 706 transmits each byte LSB-first, so a real wire capture (what
/// // `TeletextDataField` carries) is the bit-reversal of these
/// // spec-canonical bytes -- reverse each one to build a realistic field.
/// let field = |block: [u8; 42]| TeletextDataField {
///     header: LineHeader::new(true, 0),
///     framing_code: FRAMING_CODE_EBU,
///     txt_data_block: block.map(u8::reverse_bits),
/// };
///
/// let mut ex = TeletextCueExtractor::new(8, 0x88);
/// ex.push_frame(0, &[field(header)]);
/// ex.push_frame(1, &[field(row1)]);
/// ex.finalize(2);
/// assert_eq!(ex.cues().len(), 1);
/// assert_eq!(ex.cues()[0].text, "HI");
/// ```
#[cfg(feature = "teletext")]
#[cfg_attr(docsrs, doc(cfg(feature = "teletext")))]
pub struct TeletextCueExtractor {
    assembler: dvb_vbi::teletext::PageAssembler,
    state: DiffState,
    cues: Vec<Cue>,
}

#[cfg(feature = "teletext")]
#[cfg_attr(docsrs, doc(cfg(feature = "teletext")))]
impl TeletextCueExtractor {
    /// A new extractor tracking the given `(magazine, page)` (magazine
    /// `1..=8`; page `Pt << 4 | Pu`, e.g. `0x88` for the common "page 888"
    /// subtitle convention).
    #[must_use]
    pub fn new(magazine: u8, page: u8) -> Self {
        TeletextCueExtractor {
            assembler: dvb_vbi::teletext::PageAssembler::new(magazine, page),
            state: DiffState::new(),
            cues: Vec::new(),
        }
    }

    /// Feed every [`dvb_vbi::TeletextDataField`] carried by one access unit,
    /// tagged with that access unit's raw 33-bit PTS. Fields for other
    /// magazines/pages are ignored.
    pub fn push_frame(&mut self, pts33: u64, fields: &[dvb_vbi::TeletextDataField]) {
        let ticks = self.state.advance(pts33, &mut self.cues);
        for field in fields {
            self.assembler.push(field);
        }
        let text = self.assembler.display_text();
        let styled = self.assembler.unrendered_attributes() > 0;
        self.state
            .observe(ticks, text, None, styled, &mut self.cues);
    }

    /// Close any still-open cue at end of stream, at `end_pts33`.
    pub fn finalize(&mut self, end_pts33: u64) {
        let ticks = self.state.advance(end_pts33, &mut self.cues);
        self.state.finalize(ticks, &mut self.cues);
    }

    /// What extraction left out since the last call: cues that never had a
    /// duration, a timeline break, styling and unmappable characters. Reading
    /// it clears it.
    pub fn take_report(&mut self) -> crate::report::ConversionReport {
        self.state.take_report()
    }

    /// Remove and return every cue whose end is already known, in start-time
    /// order. Each cue is returned exactly once; cues taken here no longer
    /// appear in [`cues`](Self::cues) or [`into_cues`](Self::into_cues).
    pub fn take_closed_cues(&mut self) -> Vec<Cue> {
        self.state.take_placements();
        core::mem::take(&mut self.cues)
    }

    /// As [`take_closed_cues`](Self::take_closed_cues), each cue with the
    /// [`Placement`] the source gave it, when it gave one.
    pub fn take_closed_placed_cues(&mut self) -> Vec<PlacedCue> {
        let placements = self.state.take_placements();
        core::mem::take(&mut self.cues)
            .into_iter()
            .zip(placements)
            .map(|(cue, placement)| PlacedCue { cue, placement })
            .collect()
    }

    /// The cue currently on screen, if any, without removing it.
    #[must_use]
    pub fn open_cue(&self) -> Option<OpenCue> {
        self.state.open_cue()
    }

    /// The cues extracted so far, in order, excluding any already taken with
    /// [`take_closed_cues`](Self::take_closed_cues).
    #[must_use]
    pub fn cues(&self) -> &[Cue] {
        &self.cues
    }

    /// Consume the extractor, returning the extracted cues.
    #[must_use]
    pub fn into_cues(self) -> Vec<Cue> {
        self.cues
    }

    /// Consume the extractor, returning the extracted cues with the
    /// [`Placement`] the source gave each.
    #[must_use]
    pub fn into_placed_cues(mut self) -> Vec<PlacedCue> {
        self.take_closed_placed_cues()
    }
}

#[cfg(all(test, feature = "cc-data"))]
mod tests {
    use super::*;
    use cc_data::{CcTriplet, CcType};

    fn t608(b1: u8, b2: u8) -> CcTriplet {
        CcTriplet {
            cc_valid: true,
            cc_type: CcType::Ntsc608Field1,
            cc_data_1: b1,
            cc_data_2: b2,
        }
    }

    #[test]
    fn a_drained_608_extractor_holds_only_the_open_cue() {
        let mut ex = Cea608CueExtractor::new(cc_data::decode::Cea608Channel::Cc1);
        let mut drained = 0usize;
        for i in 0..50_000u64 {
            let c = b'A' + u8::try_from(i % 26).unwrap();
            let base = i * 10;
            ex.push_frame(base, &[t608(0x14, 0x20)]);
            ex.push_frame(base + 1, &[t608(0x14, 0x70)]);
            ex.push_frame(base + 2, &[t608(c, c)]);
            ex.push_frame(base + 3, &[t608(0x14, 0x2F)]);
            drained += ex.take_closed_cues().len();
            assert!(ex.cues().is_empty());
        }
        assert!(drained >= 49_000, "{drained}");
        assert!(ex.open_cue().is_some());
    }

    /// Paint-on text that changes twice under one PTS: the intermediate text
    /// was never on screen, so only the cue that actually has a duration is
    /// emitted (no zero-length cue).
    #[test]
    fn same_pts_flicker_emits_no_zero_length_cue() {
        let mut ex = Cea608CueExtractor::new(cc_data::decode::Cea608Channel::Cc1);
        ex.push_frame(0, &[t608(0x14, 0x29)]); // RDC (paint-on)
        ex.push_frame(0, &[t608(0x14, 0x70)]); // PAC row 15
        ex.push_frame(10, &[t608(b'A', b'B')]); // "AB" shown at 10
        ex.push_frame(10, &[t608(b'C', b'D')]); // "ABCD" at the SAME pts
        ex.push_frame(20, &[t608(0x14, 0x2C)]); // EDM at 20
        let cues = ex.cues();
        assert_eq!(cues.len(), 1, "{cues:?}");
        assert_eq!(cues[0].text, "ABCD");
        assert!(cues[0].start.ticks_90khz() < cues[0].end.ticks_90khz());
    }

    /// Pop-on: RCL/PAC/chars produce no cue until EOC; EDM closes it.
    #[test]
    fn pop_on_boundary_is_eoc_and_edm() {
        let mut ex = Cea608CueExtractor::new(cc_data::decode::Cea608Channel::Cc1);
        ex.push_frame(0, &[t608(0x14, 0x20)]); // RCL
        ex.push_frame(1, &[t608(0x14, 0x70)]); // PAC row 15
        assert!(ex.cues().is_empty(), "composing must not yet emit a cue");
        ex.push_frame(2, &[t608(b'H', b'I')]);
        assert!(
            ex.cues().is_empty(),
            "non-displayed writes must not emit a cue"
        );
        ex.push_frame(3, &[t608(0x14, 0x2F)]); // EOC -> opens a cue (not yet closed)
        assert!(
            ex.cues().is_empty(),
            "the cue is open, not yet closed by an erase/replace"
        );
        ex.push_frame(4, &[t608(0x14, 0x2C)]); // EDM -> closes it
        assert_eq!(ex.cues().len(), 1);
        assert_eq!(ex.cues()[0].start, MediaTime::from_90khz_ticks(3));
        assert_eq!(ex.cues()[0].end, MediaTime::from_90khz_ticks(4));
        assert_eq!(ex.cues()[0].text, "HI");
    }

    fn frames(ex: &mut Cea608CueExtractor, pts: u64, words: &[(u8, u8)]) {
        for (i, &(a, b)) in words.iter().enumerate() {
            ex.push_frame(pts + i as u64, &[t608(a, b)]);
        }
    }

    /// R12-3: a PTS restart under an open cue closes the cue at its last good
    /// time, later cues follow on, and every cue stays in time order.
    #[test]
    fn a_pts_discontinuity_closes_the_open_cue_and_keeps_order() {
        let mut ex = Cea608CueExtractor::new(cc_data::decode::Cea608Channel::Cc1);
        let before = 36_000_000;
        frames(&mut ex, before, &[(0x14, 0x20), (0x14, 0x70), (b'H', b'I')]);
        ex.push_frame(before + 3, &[t608(0x14, 0x2F)]);
        ex.push_frame(before + 90_000, &[t608(0, 0)]);
        ex.push_frame(90_000, &[t608(0x14, 0x2C)]);
        frames(
            &mut ex,
            100_000,
            &[(0x14, 0x20), (0x14, 0x70), (b'Y', b'O')],
        );
        ex.push_frame(100_003, &[t608(0x14, 0x2F)]);
        ex.push_frame(190_000, &[t608(0x14, 0x2C)]);
        let cues = ex.cues();
        let texts: Vec<&str> = cues.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["HI", "YO"], "{cues:?}");
        assert_eq!(cues[0].start, MediaTime::from_90khz_ticks(before + 3));
        assert_eq!(cues[0].end, MediaTime::from_90khz_ticks(before + 90_000));
        assert!(
            cues[0].end.ticks_90khz() <= cues[1].start.ticks_90khz(),
            "{cues:?}"
        );
        assert!(
            cues[1].start.ticks_90khz() < cues[1].end.ticks_90khz(),
            "{cues:?}"
        );
        let report = ex.take_report();
        assert_eq!(
            report
                .get(crate::report::Feature::TimelineDiscontinuity)
                .map(|i| i.occurrences),
            Some(1)
        );
    }

    #[test]
    fn a_cue_with_no_time_left_before_a_discontinuity_is_reported_not_dropped_silently() {
        use crate::report::Feature;
        let mut ex = Cea608CueExtractor::new(cc_data::decode::Cea608Channel::Cc1);
        frames(
            &mut ex,
            36_000_000,
            &[(0x14, 0x20), (0x14, 0x70), (b'H', b'I')],
        );
        ex.push_frame(36_000_003, &[t608(0x14, 0x2F)]);
        ex.push_frame(90_000, &[t608(0x14, 0x2C)]);
        assert!(ex.cues().is_empty());
        let report = ex.take_report();
        assert_eq!(
            report
                .get(Feature::BelowTimeResolution)
                .map(|i| i.occurrences),
            Some(1)
        );
        assert_eq!(
            report
                .get(Feature::TimelineDiscontinuity)
                .map(|i| i.occurrences),
            Some(1)
        );
    }

    #[test]
    fn an_underlined_608_cue_is_reported_as_styled() {
        use crate::report::Feature;
        let mut ex = Cea608CueExtractor::new(cc_data::decode::Cea608Channel::Cc1);
        frames(
            &mut ex,
            0,
            &[(0x14, 0x20), (0x14, 0x71), (b'H', b'I'), (0x14, 0x2F)],
        );
        ex.push_frame(10, &[t608(0x14, 0x2C)]);
        assert_eq!(ex.cues().len(), 1);
        let report = ex.take_report();
        assert_eq!(report.get(Feature::Style).map(|i| i.occurrences), Some(1));
        assert!(report.get(Feature::TimelineDiscontinuity).is_none());
    }

    #[test]
    fn a_plain_608_cue_reports_no_style() {
        let mut ex = Cea608CueExtractor::new(cc_data::decode::Cea608Channel::Cc1);
        frames(
            &mut ex,
            0,
            &[(0x14, 0x20), (0x14, 0x70), (b'H', b'I'), (0x14, 0x2F)],
        );
        ex.push_frame(10, &[t608(0x14, 0x2C)]);
        assert_eq!(ex.cues().len(), 1);
        assert!(ex.take_report().is_lossless());
    }

    #[test]
    fn a_708_delay_command_is_reported() {
        use crate::report::Feature;
        let mut ex = Cea708CueExtractor::new(1);
        ex.push_frame(0, &ccp_triplets(0, &[0x8D, 0x32, 0x8E]));
        let report = ex.take_report();
        assert_eq!(
            report.get(Feature::DelayIgnored).map(|i| i.occurrences),
            Some(2)
        );
        ex.push_frame(1, &ccp_triplets(1, &[0x8D, 0x01]));
        assert_eq!(
            ex.take_report()
                .get(Feature::DelayIgnored)
                .map(|i| i.occurrences),
            Some(1),
            "the report counts what happened since it was last read"
        );
    }

    /// An unclosed cue is closed by `finalize` at end of stream.
    #[test]
    fn finalize_closes_open_cue() {
        let mut ex = Cea608CueExtractor::new(cc_data::decode::Cea608Channel::Cc1);
        ex.push_frame(0, &[t608(0x14, 0x20)]);
        ex.push_frame(1, &[t608(0x14, 0x70)]);
        ex.push_frame(2, &[t608(b'O', b'K')]);
        ex.push_frame(3, &[t608(0x14, 0x2F)]); // EOC
        assert!(ex.cues().is_empty());
        ex.finalize(10);
        assert_eq!(ex.cues().len(), 1);
        assert_eq!(ex.cues()[0].start, MediaTime::from_90khz_ticks(3));
        assert_eq!(ex.cues()[0].end, MediaTime::from_90khz_ticks(10));
        assert_eq!(ex.cues()[0].text, "OK");
    }

    /// 708 extractor: DefineWindow + text + ToggleWindows(visible) commits a
    /// cue; a subsequent hide closes it. Worked-example CCP bytes adapted
    /// from `cc-data`'s own `Cea708Decoder` doctest.
    #[test]
    fn cea708_service1_basic_window() {
        let mut ex = Cea708CueExtractor::new(1);
        // DefineWindow window 0, then draw via a raw packet push through the
        // extractor's triplet path (start + data triplets forming one CCP).
        // header 0x05 (seq=0,size=5*2-1=9? use decoder's own doctest packet).
        let packet: [u8; 9] = [0x05, 0x27, 0x9A, 0x38, 0x4A, 0xD1, 0x8B, 0x0F, 0x11];
        let t0 = CcTriplet {
            cc_valid: true,
            cc_type: CcType::Dtvcc708Start,
            cc_data_1: packet[0],
            cc_data_2: packet[1],
        };
        let rest: alloc::vec::Vec<CcTriplet> = packet[2..]
            .chunks(2)
            .map(|c| CcTriplet {
                cc_valid: true,
                cc_type: CcType::Dtvcc708Data,
                cc_data_1: c[0],
                cc_data_2: *c.get(1).unwrap_or(&0),
            })
            .collect();
        let mut triplets = alloc::vec![t0];
        triplets.extend(rest);
        ex.push_frame(0, &triplets);
        // This packet only defines window 2 on service 1 (from cc-data's own
        // doctest) -- it does not make it visible or paint text, so no cue
        // should be produced yet (documents that DefineWindow alone doesn't
        // commit a cue).
        assert!(ex.cues().is_empty());
    }

    /// Build one CCP (CTA-708-E §5/§6.2) from a service-1 block's commands
    /// and split it into the Start/Data triplets `push_frame` consumes.
    /// `seq` fills the packet's sequence bits so successive packets are not
    /// treated as a discontinuity; the packet is padded to its declared size
    /// because `push_triplets` flushes only a complete CCP.
    fn ccp_triplets(seq: u8, cmds: &[u8]) -> Vec<CcTriplet> {
        let mut block = alloc::vec![(1u8 << 5) | (cmds.len() as u8)];
        block.extend_from_slice(cmds);
        let size_code = (block.len().div_ceil(2) + 1) as u8 & 0x3F;
        let mut packet = alloc::vec![(seq << 6) | size_code];
        packet.extend_from_slice(&block);
        let data_size = (size_code as usize) * 2 - 1;
        while packet.len() < data_size + 1 {
            packet.push(0);
        }
        let mut out = Vec::with_capacity(packet.len() / 2);
        out.push(CcTriplet {
            cc_valid: true,
            cc_type: CcType::Dtvcc708Start,
            cc_data_1: packet[0],
            cc_data_2: packet[1],
        });
        for pair in packet[2..].chunks(2) {
            out.push(CcTriplet {
                cc_valid: true,
                cc_type: CcType::Dtvcc708Data,
                cc_data_1: pair[0],
                cc_data_2: *pair.get(1).unwrap_or(&0),
            });
        }
        out
    }

    /// 708 boundaries: DefineWindow + "HI" opens a cue at 0; hiding the
    /// window closes it at 90_000 ticks (1 s); a later text is closed by
    /// `finalize` at its end PTS.
    #[test]
    fn cea708_cue_boundaries_and_finalize() {
        let mut ex = Cea708CueExtractor::new(1);
        ex.push_frame(
            0,
            &ccp_triplets(0, &[0x98, 0x20, 0x00, 0x00, 0x02, 0x0F, 0x00, b'H', b'I']),
        );
        assert!(ex.cues().is_empty(), "an open cue is not emitted yet");

        ex.push_frame(90_000, &ccp_triplets(1, &[0x8A, 0x01])); // HDW window 0
        assert_eq!(
            ex.cues(),
            &[Cue {
                start: MediaTime::from_90khz_ticks(0),
                end: MediaTime::from_90khz_ticks(90_000),
                text: String::from("HI"),
            }]
        );

        // CLW (clear text) + DSW (show) + "BYE" at 120_000, closed by finalize.
        ex.push_frame(
            120_000,
            &ccp_triplets(2, &[0x88, 0x01, 0x89, 0x01, b'B', b'Y', b'E']),
        );
        ex.finalize(180_000);
        assert_eq!(ex.cues().len(), 2);
        assert_eq!(ex.cues()[1].text, "BYE");
        assert_eq!(ex.cues()[1].start, MediaTime::from_90khz_ticks(120_000));
        assert_eq!(ex.cues()[1].end, MediaTime::from_90khz_ticks(180_000));
    }
}

#[cfg(all(test, feature = "teletext"))]
mod teletext_tests {
    use super::*;
    use broadcast_common::parity::set_odd_parity;
    use dvb_vbi::teletext::encode_hamming_8_4;

    fn field(block: [u8; 42]) -> dvb_vbi::TeletextDataField {
        // EN 300 706 transmits each byte LSB-first; reverse to build a
        // realistic wire value for `TeletextDataField::txt_data_block`.
        dvb_vbi::TeletextDataField {
            header: dvb_vbi::LineHeader::new(true, 0),
            framing_code: dvb_vbi::FRAMING_CODE_EBU,
            txt_data_block: block.map(u8::reverse_bits),
        }
    }

    fn header() -> dvb_vbi::TeletextDataField {
        let mut b = [0u8; 42];
        b[0] = encode_hamming_8_4(0); // magazine 8, Y bit0 = 0
        b[1] = encode_hamming_8_4(0); // Y = 0
        b[2] = encode_hamming_8_4(8); // page units
        b[3] = encode_hamming_8_4(8); // page tens -> page 0x88
        b[5] = encode_hamming_8_4(0b1000); // C4 erase page
        b[7] = encode_hamming_8_4(0b1000); // C6 subtitle
        field(b)
    }

    fn row1() -> dvb_vbi::TeletextDataField {
        let mut b = [0u8; 42];
        b[0] = encode_hamming_8_4(1 << 3); // magazine 8, Y bit0 = 1
        b[1] = encode_hamming_8_4(0); // Y = 1
        let codes = [0x0B, 0x0B, b'H', b'I', 0x0A];
        for (i, &code) in codes.iter().enumerate() {
            b[2 + i] = set_odd_parity(code);
        }
        for byte in b.iter_mut().skip(2 + codes.len()) {
            *byte = set_odd_parity(0x20);
        }
        field(b)
    }

    #[test]
    fn teletext_open_cue_is_visible_mid_cue_and_gone_after_close() {
        let mut ex = TeletextCueExtractor::new(8, 0x88);
        ex.push_frame(0, &[header()]);
        ex.push_frame(1, &[row1()]);
        assert_eq!(
            ex.open_cue(),
            Some(OpenCue {
                start_pts_90k: 1,
                text: String::from("HI"),
            })
        );
        ex.finalize(2);
        assert_eq!(ex.open_cue(), None);
        assert_eq!(ex.cues().len(), 1);
        assert_eq!(ex.cues()[0].text, "HI");
        assert_eq!(ex.cues()[0].start, MediaTime::from_90khz_ticks(1));
        assert_eq!(ex.cues()[0].end, MediaTime::from_90khz_ticks(2));
    }

    fn row_with(codes: &[u8], break_parity_at: Option<usize>) -> dvb_vbi::TeletextDataField {
        let mut b = [0u8; 42];
        b[0] = encode_hamming_8_4(1 << 3);
        b[1] = encode_hamming_8_4(0);
        for (i, &code) in codes.iter().enumerate() {
            b[2 + i] = set_odd_parity(code);
        }
        for byte in b.iter_mut().skip(2 + codes.len()) {
            *byte = set_odd_parity(0x20);
        }
        if let Some(i) = break_parity_at {
            b[2 + i] ^= 0x80;
        }
        field(b)
    }

    #[test]
    fn teletext_parity_failures_and_control_codes_are_reported() {
        use crate::report::Feature;
        let mut ex = TeletextCueExtractor::new(8, 0x88);
        ex.push_frame(0, &[header()]);
        ex.push_frame(
            1,
            &[row_with(&[0x0B, 0x0B, 0x01, b'H', b'I', 0x0A], Some(4))],
        );
        ex.finalize(2);
        assert_eq!(ex.cues().len(), 1);
        assert_eq!(ex.cues()[0].text, "H\u{FFFD}");
        let report = ex.take_report();
        assert_eq!(
            report
                .get(Feature::UnmappableCharacter)
                .map(|i| i.occurrences),
            Some(1)
        );
        assert_eq!(report.get(Feature::Style).map(|i| i.occurrences), Some(1));
    }
}
