//! CEA-708 (DTVCC) caption decode — ANSI/CTA-708-E S-2023 §5–§8 + 47 CFR §79.102.
//!
//! Decode pipeline (`private/specs-verified/captions/cc-data/decode/cea708-decode.md`):
//! `cc_data` byte pairs → Caption Channel Packets (§5) → Service Blocks (§6) →
//! the C0/C1/G0/G1/G2/G3 command interpreter (§7/§8) driving the window + pen
//! model. Up to six services (47 CFR §79.102 (c)) are tracked; each service has
//! eight windows (DF0–DF7) and a current pen. Decoded window text is exposed.
//!
//! Decoder is panic-free on arbitrary input: short / over-length packets, bad
//! service blocks and truncated commands are ignored.

use super::set_depth::{CaptionDisparityData, SetDepth};
use crate::cc_data::{CcTriplet, CcType};
use crate::decode::screen::{
    Color, EdgeType, FontStyle, Justify, Opacity, PenOffset, PenSize, PrintDirection,
    ScrollDirection,
};
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::traits::Parse;

/// Anchor point of a CEA-708 window — which corner / edge / centre the anchor
/// coordinates refer to (CTA-708-E §8.4.6, 4-bit `ap` field, values 0–8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum AnchorPoint {
    /// Top-left corner (ap = 0).
    #[default]
    TopLeft,
    /// Top centre (ap = 1).
    TopCenter,
    /// Top-right corner (ap = 2).
    TopRight,
    /// Middle-left edge (ap = 3).
    MiddleLeft,
    /// Middle centre (ap = 4).
    MiddleCenter,
    /// Middle-right edge (ap = 5).
    MiddleRight,
    /// Bottom-left corner (ap = 6).
    BottomLeft,
    /// Bottom centre (ap = 7).
    BottomCenter,
    /// Bottom-right corner (ap = 8).
    BottomRight,
}

impl AnchorPoint {
    /// From the 4-bit `ap` wire value (§8.4.6; values 9–15 fold to `TopLeft`).
    #[must_use]
    pub fn from_bits(v: u8) -> Self {
        match v & ANCHOR_POINT_MASK {
            0 => Self::TopLeft,
            1 => Self::TopCenter,
            2 => Self::TopRight,
            3 => Self::MiddleLeft,
            4 => Self::MiddleCenter,
            5 => Self::MiddleRight,
            6 => Self::BottomLeft,
            7 => Self::BottomCenter,
            8 => Self::BottomRight,
            _ => Self::TopLeft,
        }
    }
    /// Label per the project's `name()` convention.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::TopLeft => "top_left",
            Self::TopCenter => "top_center",
            Self::TopRight => "top_right",
            Self::MiddleLeft => "middle_left",
            Self::MiddleCenter => "middle_center",
            Self::MiddleRight => "middle_right",
            Self::BottomLeft => "bottom_left",
            Self::BottomCenter => "bottom_center",
            Self::BottomRight => "bottom_right",
        }
    }
}
broadcast_core::impl_spec_display!(AnchorPoint);

// ── Service / window counts (§6.1, §8) ──────────────────────────────────────
/// Number of standard services tracked (47 CFR §79.102 (c): Caption Service #1–#6).
const NUM_SERVICES: usize = 6;
/// Caption disparity data is carried on Adjunct Service 6 (CTA-708.1 §3.1).
const ADJUNCT_SERVICE_NUMBER: usize = 6;
const SERVICE_NUMBER_BIAS: usize = 1;
const SET_DEPTH_CODE_LOWER: u8 = 0x91;
const SET_DEPTH_CODE_UPPER: u8 = 0x96;
const MIN_SERVICE_NUMBER: u8 = 1;
const MAX_SERVICE_NUMBER: u8 = 63;
/// Windows per service (DF0–DF7), CEA-708 §8.
pub const NUM_WINDOWS: usize = 8;
/// Maximum rows in a window (rc field, virtual rows − 1, max 11 → 12 rows).
const MAX_WINDOW_ROWS: usize = 12;
/// Maximum columns in a window (cc field, virtual cols − 1, max 41 → 42 cols).
const MAX_WINDOW_COLS: usize = 42;

// ── Packet layer (§5) ───────────────────────────────────────────────────────
/// `packet_size_code == 0` ⇒ 127 data bytes (§5.1).
const PACKET_FULL_DATA_LEN: usize = 127;

// ── Service block (§6.2) ──────────────────────────────────────────────────────
/// `service_number == 7` is the extended-service escape (§6.2.2).
const EXTENDED_SERVICE_ESCAPE: u8 = 7;

// ── C0 control codes (§7.1.4, Table 13) ───────────────────────────────────────
const C0_NUL: u8 = 0x00;
const C0_ETX: u8 = 0x03;
const C0_BS: u8 = 0x08;
const C0_FF: u8 = 0x0C;
const C0_CR: u8 = 0x0D;
const C0_HCR: u8 = 0x0E;
const C0_EXT1: u8 = 0x10;
const C0_P16: u8 = 0x18;

// ── C1 caption command opcodes (§7.1.5, Table 14) ─────────────────────────────
const C1_CW0: u8 = 0x80; // CW0..CW7 = 0x80..=0x87
const C1_CW7: u8 = 0x87;
const C1_CLW: u8 = 0x88;
const C1_DSW: u8 = 0x89;
const C1_HDW: u8 = 0x8A;
const C1_TGW: u8 = 0x8B;
const C1_DLW: u8 = 0x8C;
const C1_DLY: u8 = 0x8D;
const C1_DLC: u8 = 0x8E;
/// DLY is the command byte and one tenths-of-seconds byte.
const C1_DLY_LEN: usize = 2;
const C1_RST: u8 = 0x8F;
const C1_SPA: u8 = 0x90;
const C1_SPC: u8 = 0x91;
const C1_SPL: u8 = 0x92;
const C1_SWA: u8 = 0x97;
const C1_DF0: u8 = 0x98; // DF0..DF7 = 0x98..=0x9F
const C1_DF7: u8 = 0x9F;

// ── Code-space range boundaries (§7.1, Table 11) ──────────────────────────────
const C0_END: u8 = 0x1F;
const G0_START: u8 = 0x20;
const G0_END: u8 = 0x7F;
const C1_START: u8 = 0x80;
const C1_END: u8 = 0x9F;
const G1_START: u8 = 0xA0;

// ── G0 substitution (§7.1.6): 0x7F is the musical note, not DEL ───────────────
const G0_MUSIC_NOTE: u8 = 0x7F;
/// Top of the code space (`G1` runs to `0xFF`, §7.1).
const CODE_SPACE_MAX: u8 = 0xFF;
/// G3 `0xA0` is the `[CC]` icon (§7.1.9).
const G3_CC_ICON: u8 = 0xA0;

// ── Field masks / shifts of the packet, service-block and window syntax ──────
/// Mask of the 4-bit `ap` anchor point (§8.4.6).
const ANCHOR_POINT_MASK: u8 = 0x0F;
/// `packet_size_code`(6) | `sequence_number`(2) in a CCP header (§5.1).
const CCP_SIZE_CODE_MASK: u8 = 0x3F;
const CCP_SEQUENCE_SHIFT: u32 = 6;
const CCP_SEQUENCE_MASK: u8 = 0x03;
/// `data_size = size_code * 2 - 1` (§5.1).
const CCP_SIZE_CODE_FACTOR: usize = 2;
const CCP_SIZE_CODE_BIAS: usize = 1;
/// `service_number`(3) | `block_size`(5) in a Service Block Header (§6.2).
const SERVICE_NUMBER_SHIFT: u32 = 5;
const SERVICE_NUMBER_MASK: u8 = 0x07;
const BLOCK_SIZE_MASK: u8 = 0x1F;
/// 6-bit extended `service_number` (§6.2.2).
const EXTENDED_SERVICE_NUMBER_MASK: u8 = 0x3F;
/// A C3 variable-length header: command + length byte, then `N` data bytes.
const C3_VARIABLE_HEADER_LEN: usize = 3;
const C3_LENGTH_BYTE_OFFSET: usize = 2;
const C3_LENGTH_MASK: u8 = 0x1F;
/// Bytes consumed by a two-byte EXT1 element (`EXT1` + base byte).
const EXT1_ELEMENT_LEN: usize = 2;
/// Bytes consumed by a window-map command (opcode + window bitmap).
const WINDOW_MAP_CMD_LEN: usize = 2;
/// Maximum length of a UTF-8 encoded `char`.
const UTF8_MAX_LEN: usize = 4;

/// Byte offsets of the DefineWindow parameters (§8.10.5.2).
const P1_OFFSET: usize = 1;
const P2_OFFSET: usize = 2;
const P3_OFFSET: usize = 3;
const P4_OFFSET: usize = 4;
const P5_OFFSET: usize = 5;
const P6_OFFSET: usize = 6;
/// Number of parameter bytes in a DefineWindow command (§8.10.5.2).
const DEFINE_WINDOW_PARAMS: usize = 6;

/// Masks / shifts of the DefineWindow window fields (§8.10.5.2).
const WINDOW_PRIORITY_MASK: u8 = 0x07;
const COLUMN_LOCK_SHIFT: u32 = 3;
const ROW_LOCK_SHIFT: u32 = 4;
const WINDOW_STATE_SHIFT: u32 = 5;
const RELATIVE_POSITION_SHIFT: u32 = 7;
const ANCHOR_VERTICAL_MASK: u8 = 0x7F;
const ANCHOR_POINT_SHIFT: u32 = 4;
const ROW_COUNT_MASK: u8 = 0x0F;
const COLUMN_COUNT_MASK: u8 = 0x3F;
const WINDOW_STYLE_SHIFT: u32 = 3;
const WINDOW_STYLE_MASK: u8 = 0x07;
const PEN_STYLE_MASK: u8 = 0x07;
/// One-bit window flags share this mask.
const BIT_FLAG_MASK: u8 = 0x01;

/// Masks / shifts of the colour and attribute bytes (§8.10.5.8–§8.10.5.10).
const OPACITY_SHIFT: u32 = 6;
const COLOR_HI_SHIFT: u32 = 4;
const COLOR_MID_SHIFT: u32 = 2;
const COLOR_COMPONENT_MASK: u8 = 0x03;
const BORDER_TYPE_LO_SHIFT: u32 = 6;
const BORDER_TYPE_HI_SHIFT: u32 = 7;
const BORDER_TYPE_HI_IN_FIELD_SHIFT: u32 = 2;
const WORD_WRAP_SHIFT: u32 = 6;
const PRINT_DIRECTION_SHIFT: u32 = 4;
const SCROLL_DIRECTION_SHIFT: u32 = 2;
const JUSTIFY_MASK: u8 = 0x03;
const PEN_OFFSET_SHIFT: u32 = 2;
const ITALICS_SHIFT: u32 = 7;
const UNDERLINE_SHIFT: u32 = 6;
const PEN_EDGE_TYPE_SHIFT: u32 = 3;
const PEN_EDGE_TYPE_MASK: u8 = 0x07;
const FONT_STYLE_MASK: u8 = 0x07;
const TEXT_TAG_SHIFT: u32 = 4;
const TEXT_TAG_MASK: u8 = 0x0F;
const PEN_ROW_MASK: u8 = 0x0F;
const PEN_COL_MASK: u8 = 0x3F;

/// State of a window's display (§8.10.5 DisplayWindows / HideWindows / Toggle).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum WindowState {
    /// Window defined but not yet shown (default after DefineWindow).
    #[default]
    Hidden,
    /// Window is being displayed.
    Visible,
}

impl WindowState {
    /// Label per the project's `name()` convention.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Visible => "visible",
        }
    }
}
broadcast_core::impl_spec_display!(WindowState);

/// A decoded CEA-708 caption window (§8.4 window model).
///
/// Holds the window attributes set by `DefineWindow` / `SetWindowAttributes`,
/// the pen attributes set by `SetPenAttributes` / `SetPenColor`, and the painted
/// text grid. Only created when a `DefineWindow` for its ID is received.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Window {
    /// Whether the window is currently displayed.
    pub state: WindowState,
    /// Window priority, 0 (highest) – 7.
    pub priority: u8,
    /// Anchor point (which corner/edge/centre the anchor coordinates refer to).
    pub anchor_point: AnchorPoint,
    /// Anchor vertical coordinate.
    pub anchor_vertical: u8,
    /// Anchor horizontal coordinate.
    pub anchor_horizontal: u8,
    /// `true` if the anchor coordinates are relative (percent).
    pub relative_position: bool,
    /// Row count (virtual rows; = rc + 1).
    pub row_count: u8,
    /// Column count (virtual cols; = cc + 1).
    pub column_count: u8,
    /// Row lock.
    pub row_lock: bool,
    /// Column lock.
    pub column_lock: bool,
    /// Window-style preset ID (0–7) requested in the last DefineWindow.
    pub window_style: u8,
    /// Pen-style preset ID (0–7) requested in the last DefineWindow.
    pub pen_style: u8,
    /// Justification.
    pub justify: Justify,
    /// Print direction.
    pub print_direction: PrintDirection,
    /// Scroll direction.
    pub scroll_direction: ScrollDirection,
    /// Word wrap.
    pub word_wrap: bool,
    /// Window fill colour.
    pub fill_color: Color,
    /// Window fill opacity.
    pub fill_opacity: Opacity,
    /// Border colour.
    pub border_color: Color,
    /// Border type (none / raised / depressed / uniform / shadow).
    pub border_type: EdgeType,
    /// Pen size.
    pub pen_size: PenSize,
    /// Pen offset (subscript/normal/superscript).
    pub pen_offset: PenOffset,
    /// Font style.
    pub font_style: FontStyle,
    /// Pen italics.
    pub italics: bool,
    /// Pen underline.
    pub underline: bool,
    /// Pen edge type.
    pub edge_type: EdgeType,
    /// Pen edge colour (SPC parm3, §8.10.5.10) — distinct from the window's
    /// `border_color` (SWA parm2, §8.10.5.8): the edge is drawn around each
    /// glyph per `edge_type`, the border is drawn around the whole window.
    pub edge_color: Color,
    /// Pen foreground colour.
    pub fg_color: Color,
    /// Pen foreground opacity.
    pub fg_opacity: Opacity,
    /// Pen background colour.
    pub bg_color: Color,
    /// Pen background opacity.
    pub bg_opacity: Opacity,
    /// Text grid, `row_count` rows of `column_count` chars (rows are `String`s).
    rows: Vec<String>,
    /// The six DefineWindow parameter bytes of the last applied definition.
    definition: Option<[u8; DEFINE_WINDOW_PARAMS]>,
    /// Current pen row.
    pen_row: usize,
    /// Current pen column.
    pen_col: usize,
    /// Latest SetDepth command applied to this window (§3.2).
    pub set_depth: Option<CaptionDisparityData>,
}

impl Window {
    fn new() -> Self {
        Window {
            state: WindowState::Hidden,
            priority: 0,
            anchor_point: AnchorPoint::TopLeft,
            anchor_vertical: 0,
            anchor_horizontal: 0,
            relative_position: false,
            row_count: 1,
            column_count: 1,
            row_lock: false,
            column_lock: false,
            window_style: 0,
            pen_style: 0,
            justify: Justify::Left,
            print_direction: PrintDirection::LeftToRight,
            scroll_direction: ScrollDirection::BottomToTop,
            word_wrap: false,
            fill_color: Color::BLACK,
            fill_opacity: Opacity::Solid,
            border_color: Color::BLACK,
            border_type: EdgeType::None,
            pen_size: PenSize::Standard,
            pen_offset: PenOffset::Normal,
            font_style: FontStyle::Default,
            italics: false,
            underline: false,
            edge_type: EdgeType::None,
            edge_color: Color::BLACK,
            fg_color: Color::WHITE,
            fg_opacity: Opacity::Solid,
            bg_color: Color::BLACK,
            bg_opacity: Opacity::Solid,
            rows: Vec::new(),
            definition: None,
            pen_row: 0,
            pen_col: 0,
            set_depth: None,
        }
    }

    fn ensure_grid(&mut self) {
        let rows = (self.row_count as usize).clamp(1, MAX_WINDOW_ROWS);
        if self.rows.len() > rows {
            let dropped_above = (self.pen_row + 1).saturating_sub(rows);
            self.rows.drain(..dropped_above);
            self.rows.truncate(rows);
            self.pen_row -= dropped_above;
        } else {
            self.rows.resize(rows, String::new());
        }
        self.pen_row = self.pen_row.min(rows - 1);
        self.pen_col = self.pen_col.min(self.cols());
    }

    fn clear_text(&mut self) {
        for r in &mut self.rows {
            r.clear();
        }
        self.pen_row = 0;
        self.pen_col = 0;
    }

    fn cols(&self) -> usize {
        (self.column_count as usize).clamp(1, MAX_WINDOW_COLS)
    }

    /// Write a character at the current pen position (overwriting any cell there), advancing the pen.
    fn put_char(&mut self, ch: char) {
        self.ensure_grid();
        let cols = self.cols();
        if self.pen_row >= self.rows.len() {
            return;
        }
        // pad row out to pen_col with spaces
        let row = &mut self.rows[self.pen_row];
        while row.chars().count() < self.pen_col {
            row.push(' ');
        }
        if self.pen_col < cols {
            match row.char_indices().nth(self.pen_col) {
                Some((at, old)) => row.replace_range(
                    at..at + old.len_utf8(),
                    ch.encode_utf8(&mut [0; UTF8_MAX_LEN]),
                ),
                None => row.push(ch),
            }
            self.pen_col += 1;
        }
    }

    /// Back Space (C0 BS): the pen moves back one cell and that cell is
    /// erased; the rest of the row stays.
    fn back_space(&mut self) {
        if self.pen_col > 0 {
            self.pen_col -= 1;
            if let Some(row) = self.rows.get_mut(self.pen_row)
                && let Some((at, old)) = row.char_indices().nth(self.pen_col)
            {
                row.replace_range(at..at + old.len_utf8(), " ");
            }
        }
    }

    /// Carriage Return (C0 CR): start of next row; roll up if past the bottom.
    fn carriage_return(&mut self) {
        self.ensure_grid();
        self.pen_col = 0;
        if self.pen_row + 1 < self.rows.len() {
            self.pen_row += 1;
        } else if !self.rows.is_empty() {
            // roll up: drop the top row, append a blank at the bottom
            self.rows.remove(0);
            self.rows.push(String::new());
            self.pen_row = self.rows.len() - 1;
        }
    }

    /// Horizontal Carriage Return (C0 HCR): start of current row, erase the row.
    fn horizontal_cr(&mut self) {
        self.ensure_grid();
        if self.pen_row < self.rows.len() {
            self.rows[self.pen_row].clear();
        }
        self.pen_col = 0;
    }

    fn set_pen_location(&mut self, row: usize, col: usize) {
        self.ensure_grid();
        self.pen_row = row.min(self.rows.len().saturating_sub(1));
        self.pen_col = col.min(self.cols());
    }

    /// The window's visible text, non-empty rows joined with `\n`, per-row
    /// trailing spaces removed. Blank rows (interior or trailing) are dropped
    /// entirely rather than emitted as an empty line: a run of them would
    /// otherwise produce consecutive `\n`s, which downstream consumers (e.g.
    /// `timed-metadata`'s WebVTT cue writer) read as a cue-block terminator.
    #[must_use]
    pub fn text(&self) -> String {
        let lines: Vec<&str> = self
            .rows
            .iter()
            .map(|r| r.trim_end())
            .filter(|l| !l.is_empty())
            .collect();
        lines.join("\n")
    }
}

/// One DTVCC service (§6.1): up to eight windows + a current-window pointer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
struct Service {
    windows: [Option<Window>; NUM_WINDOWS],
    /// Current window ID (0–7), or `None` when unknown.
    current_window: Option<usize>,
    /// DLY and DLC commands met on this service (§8.10.5.12, §8.10.5.13),
    /// which this decoder does not apply; a running total that survives a
    /// reset.
    delay_commands_ignored: usize,
}

impl Service {
    fn reset(&mut self) {
        *self = Service {
            delay_commands_ignored: self.delay_commands_ignored,
            ..Service::default()
        };
    }

    fn current(&mut self) -> Option<&mut Window> {
        let id = self.current_window?;
        self.windows.get_mut(id)?.as_mut()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct DamageCounts {
    uninterpreted: usize,
    truncated: usize,
}

impl DamageCounts {
    fn observe(&mut self, kind: DamageKind) {
        match kind {
            DamageKind::MetadataUninterpreted => {
                self.uninterpreted = self.uninterpreted.saturating_add(1)
            }
            DamageKind::InputTruncated => self.truncated = self.truncated.saturating_add(1),
            _ => {}
        }
    }

    fn take(&mut self) -> Vec<Damage> {
        let mut out = Vec::new();
        if self.uninterpreted > 0 {
            out.push(
                Damage::new(
                    DamageKind::MetadataUninterpreted,
                    Severity::Informational,
                    "C3 variable-length command",
                )
                .with_ordinal(self.uninterpreted as u64),
            );
        }
        if self.truncated > 0 {
            out.push(
                Damage::new(
                    DamageKind::InputTruncated,
                    Severity::Degraded,
                    "C3 variable-length command",
                )
                .with_ordinal(self.truncated as u64),
            );
        }
        *self = Self::default();
        out
    }
}

/// CEA-708 (DTVCC) caption decoder.
///
/// Feed it [`CcTriplet`]s (or raw `cc_data` byte pairs) from the DTVCC stream
/// (`cc_type` 2/3); read decoded window text per service via
/// [`service_text`](Cea708Decoder::service_text) / [`windows`](Cea708Decoder::windows).
///
/// ```
/// use cc_data::decode::Cea708Decoder;
/// let mut dec = Cea708Decoder::new();
/// // A CCP (header + service-1 block) carrying the DefineWindow worked example
/// // for window 2: 0x9A 38 4A D1 8B 0F 11.
/// dec.push_packet(&[0x05, 0x27, 0x9A, 0x38, 0x4A, 0xD1, 0x8B, 0x0F, 0x11]);
/// let w = &dec.windows(1)[2];
/// assert!(w.is_some());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Cea708Decoder {
    services: [Service; NUM_SERVICES],
    /// Accumulated CCP data for the in-progress packet.
    packet: Vec<u8>,
    /// Last sequence number seen (for discontinuity detection).
    last_seq: Option<u8>,
    /// Bit `n` set once a service block with content has arrived for service
    /// `n` (1 to 63), whether or not this decoder models that service.
    services_seen: u64,
    /// One counter per kind of report: the decoder never holds more than the
    /// two reports it can emit, whatever the length of the input stream.
    #[cfg_attr(feature = "serde", serde(skip))]
    damage: DamageCounts,
}

impl Default for Cea708Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Cea708Decoder {
    /// A new decoder with no services defined.
    #[must_use]
    pub fn new() -> Self {
        Cea708Decoder {
            services: Default::default(),
            packet: Vec::new(),
            last_seq: None,
            services_seen: 0,
            damage: DamageCounts::default(),
        }
    }

    /// The service numbers (1 to 63) for which a service block carrying at
    /// least one non-null byte has been received, ascending. Covers every
    /// service number the wire can address, not only the 1 to 6 this decoder
    /// interprets.
    #[must_use]
    pub fn services_seen(&self) -> Vec<u8> {
        (MIN_SERVICE_NUMBER..=MAX_SERVICE_NUMBER)
            .filter(|n| self.services_seen & (1u64 << n) != 0)
            .collect()
    }

    /// Reset every service (§8.9.5 packet-loss recovery / RST).
    pub fn reset(&mut self) {
        for s in &mut self.services {
            s.reset();
        }
        self.packet.clear();
        self.last_seq = None;
    }

    /// Feed the decoder the 708 (DTVCC) triplets of a [`crate::CcData`].
    ///
    /// A `cc_type == Dtvcc708Start` triplet begins a new Caption Channel Packet;
    /// `Dtvcc708Data` triplets continue it. Invalid triplets are skipped. A CCP
    /// is not required to fit in one call (CEA-708 §4/§5: a `cc_data()` access
    /// unit typically carries far fewer DTVCC bytes than a full CCP), so the
    /// partial packet buffer is kept across calls and only decoded once it is
    /// complete (its declared `packet_size_code` worth of bytes has arrived)
    /// or a new packet starts.
    pub fn push_triplets<'a, I>(&mut self, triplets: I)
    where
        I: IntoIterator<Item = &'a CcTriplet>,
    {
        for t in triplets {
            if !t.cc_valid {
                continue;
            }
            match t.cc_type {
                CcType::Dtvcc708Start => {
                    // A new CCP starts; flush whatever the previous one
                    // accumulated first (§5.1) rather than silently merging
                    // it with the new packet's bytes.
                    self.flush_packet();
                    self.packet.clear();
                    self.packet.push(t.cc_data_1);
                    self.packet.push(t.cc_data_2);
                }
                CcType::Dtvcc708Data => {
                    if self.packet.is_empty() {
                        // Data with no open packet (e.g. the Start triplet
                        // was lost, or right after a reset): a lone Data
                        // byte pair is not a valid CCP header, so it must
                        // not seed one (§4) -- drop it instead of decoding
                        // it as a header on the next flush.
                        continue;
                    }
                    self.packet.push(t.cc_data_1);
                    self.packet.push(t.cc_data_2);
                }
                _ => {}
            }
        }
        // Flush only once the buffered bytes form a complete CCP; a partial
        // packet is left in the buffer for the next call. This is the fix
        // for issue #1042: the previous unconditional flush here decoded
        // (and cleared) every still-partial CCP at the end of every single
        // call, destroying any packet that spanned more than one call.
        if self.packet_is_complete() {
            self.flush_packet();
        }
    }

    /// Feed one complete Caption Channel Packet (the CCP header byte followed by
    /// its data bytes). Useful for testing / when packets are pre-assembled.
    pub fn push_packet(&mut self, ccp: &[u8]) {
        self.decode_packet(ccp);
    }

    /// Whether the accumulated packet buffer holds a full CCP: the header
    /// byte plus its declared `data_size` bytes (§5, the same accounting
    /// `decode_packet` uses).
    fn packet_is_complete(&self) -> bool {
        let Some(&header) = self.packet.first() else {
            return false;
        };
        let size_code = header & CCP_SIZE_CODE_MASK;
        let data_size = if size_code == 0 {
            PACKET_FULL_DATA_LEN
        } else {
            (size_code as usize) * CCP_SIZE_CODE_FACTOR - CCP_SIZE_CODE_BIAS
        };
        self.packet.len() > data_size
    }

    /// Flush the accumulated packet buffer if it forms a complete CCP.
    fn flush_packet(&mut self) {
        if self.packet.is_empty() {
            return;
        }
        let packet = core::mem::take(&mut self.packet);
        self.decode_packet(&packet);
    }

    /// Decode a Caption Channel Packet (§5): header byte + service blocks.
    fn decode_packet(&mut self, ccp: &[u8]) {
        let Some((&header, rest)) = ccp.split_first() else {
            return;
        };
        let seq = (header >> CCP_SEQUENCE_SHIFT) & CCP_SEQUENCE_MASK;
        let size_code = header & CCP_SIZE_CODE_MASK;
        let data_size = if size_code == 0 {
            PACKET_FULL_DATA_LEN
        } else {
            (size_code as usize) * CCP_SIZE_CODE_FACTOR - CCP_SIZE_CODE_BIAS
        };
        // discontinuity check (§5.1): non-consecutive seq ⇒ reset every service
        if let Some(prev) = self.last_seq
            && seq != (prev + 1) & CCP_SEQUENCE_MASK
        {
            for s in &mut self.services {
                s.reset();
            }
        }
        self.last_seq = Some(seq);
        let end = data_size.min(rest.len());
        self.decode_service_blocks(&rest[..end]);
    }

    /// Walk the service blocks of a CCP (§6.2).
    fn decode_service_blocks(&mut self, mut data: &[u8]) {
        loop {
            let Some((&header, rest)) = data.split_first() else {
                return;
            };
            // Null Service Block Header (§6.2.3): all-zero ⇒ no more blocks.
            if header == 0 {
                return;
            }
            let mut service_number =
                u16::from((header >> SERVICE_NUMBER_SHIFT) & SERVICE_NUMBER_MASK);
            let block_size = (header & BLOCK_SIZE_MASK) as usize;
            let mut body = rest;
            if service_number == u16::from(EXTENDED_SERVICE_ESCAPE) && block_size != 0 {
                // Extended Service Block Header (§6.2.2): 2nd byte low 6 bits.
                let Some((&ext, after)) = rest.split_first() else {
                    return;
                };
                service_number = u16::from(ext & EXTENDED_SERVICE_NUMBER_MASK);
                body = after;
                if service_number < u16::from(EXTENDED_SERVICE_ESCAPE) {
                    service_number = 0;
                }
            }
            if block_size > body.len() {
                // truncated block — process what we have, then stop
                self.dispatch_service(service_number, body);
                return;
            }
            let (block, next) = body.split_at(block_size);
            self.dispatch_service(service_number, block);
            data = next;
        }
    }

    fn dispatch_service(&mut self, service_number: u16, block: &[u8]) {
        if (u16::from(MIN_SERVICE_NUMBER)..=u16::from(MAX_SERVICE_NUMBER)).contains(&service_number)
            && block.iter().any(|&b| b != 0)
        {
            self.services_seen |= 1u64 << service_number;
        }
        // We track standard services 1–6 (47 CFR §79.102 (c)).
        if service_number == 0 || service_number as usize > NUM_SERVICES {
            return;
        }
        Self::interpret(
            &mut self.services,
            service_number as usize - 1,
            block,
            &mut self.damage,
        );
    }

    /// The C0/C1/G0/G1/G2/G3 command interpreter (§7/§8) for one service block.
    fn interpret(
        services: &mut [Service; NUM_SERVICES],
        index: usize,
        block: &[u8],
        damage: &mut DamageCounts,
    ) {
        let mut i = 0usize;
        while i < block.len() {
            let b = block[i];
            let consumed = match b {
                0x00..=C0_END => Self::handle_c0(services, index, &block[i..], damage),
                G0_START..=G0_END => {
                    Self::put(&mut services[index], Self::g0_char(b));
                    1
                }
                C1_START..=C1_END => Self::handle_c1(&mut services[index], &block[i..]),
                G1_START..=CODE_SPACE_MAX => {
                    // G1 = ISO 8859-1 Latin-1: byte value is the code point.
                    Self::put(&mut services[index], char::from(b));
                    1
                }
            };
            i += consumed.max(1);
        }
    }

    /// Handle a C0 control code (§7.1.4). Returns bytes consumed (≥1).
    fn handle_c0(
        services: &mut [Service; NUM_SERVICES],
        index: usize,
        data: &[u8],
        damage: &mut DamageCounts,
    ) -> usize {
        let b = data[0];
        match b {
            C0_NUL => 1,
            C0_ETX => 1,
            // Each of BS/FF/CR/HCR is a no-op when there's no current window
            // (falls through to the trailing `_ => 1`, same as the guard-true
            // arms below — every path through this match returns 1).
            C0_BS if let Some(w) = services[index].current() => {
                w.back_space();
                1
            }
            C0_FF if let Some(w) = services[index].current() => {
                w.clear_text();
                1
            }
            C0_CR if let Some(w) = services[index].current() => {
                w.carriage_return();
                1
            }
            C0_HCR if let Some(w) = services[index].current() => {
                w.horizontal_cr();
                1
            }
            C0_EXT1 => Self::handle_ext1(services, index, data, damage),
            // P16: command + 2 bytes (16-bit char addressing).
            C0_P16 => 3,
            // Undefined codes: 0x11–0x17 ⇒ 2 bytes; 0x19–0x1F ⇒ 3 bytes; all
            // other (undefined 0x00–0x0F) ⇒ 1 byte (§7.1.4).
            0x11..=0x17 => 2,
            0x19..=0x1F => 3,
            _ => 1,
        }
    }

    /// EXT1 (0x10) prefix → C2/G2/C3/G3 (§7.1.1). Returns total bytes consumed
    /// including the EXT1 byte.
    fn handle_ext1(
        services: &mut [Service; NUM_SERVICES],
        index: usize,
        data: &[u8],
        damage: &mut DamageCounts,
    ) -> usize {
        let Some(&base) = data.get(1) else {
            return 1;
        };
        match base {
            // C2 (0x00–0x1F): EXT1 + base + 0..=3 data bytes (Table 20).
            0x00..=0x07 => 2,
            0x08..=0x0F => 3,
            0x10..=0x17 => 4,
            0x18..=0x1F => 5,
            // G2 (0x20–0x7F): EXT1 + base (two-byte element).
            0x20..=0x7F => {
                Self::put(&mut services[index], Self::g2_char(base));
                EXT1_ELEMENT_LEN
            }
            // C3 (0x80–0x9F): fixed/variable length (Tables 22/23).
            0x80..=0x87 => 6,
            0x88..=0x8F => 7,
            SET_DEPTH_CODE_LOWER..=SET_DEPTH_CODE_UPPER
                if index + SERVICE_NUMBER_BIAS == ADJUNCT_SERVICE_NUMBER =>
            {
                Self::handle_set_depth(services, data, damage)
            }
            0x90..=0x9F => {
                // Other C3 variable-length commands: skip by the Type/Length header.
                let n = data
                    .get(C3_LENGTH_BYTE_OFFSET)
                    .map_or(0, |d| (d & C3_LENGTH_MASK) as usize);
                let consumed = C3_VARIABLE_HEADER_LEN + n;
                if consumed <= data.len() {
                    damage.observe(DamageKind::MetadataUninterpreted);
                } else {
                    damage.observe(DamageKind::InputTruncated);
                }
                consumed
            }
            // G3 (0xA0–0xFF): EXT1 + base (two-byte element).
            _ => {
                Self::put(&mut services[index], Self::g3_char(base));
                EXT1_ELEMENT_LEN
            }
        }
    }

    /// CTA-708.1 §3.2 SetDepth: EXT1, service-link code 0x91..=0x96, then
    /// `110LLLLL` and `L` body bytes. The linked service may differ from the
    /// adjunct service (6) that carried the command.
    fn handle_set_depth(
        services: &mut [Service; NUM_SERVICES],
        data: &[u8],
        damage: &mut DamageCounts,
    ) -> usize {
        let Some(&header) = data.get(C3_LENGTH_BYTE_OFFSET) else {
            damage.observe(DamageKind::InputTruncated);
            return data.len().max(1);
        };
        const SET_DEPTH_HEADER_PREFIX: u8 = 0xC0;
        if header & SET_DEPTH_HEADER_PREFIX != SET_DEPTH_HEADER_PREFIX {
            damage.observe(DamageKind::MetadataUninterpreted);
            let len = usize::from(header & C3_LENGTH_MASK);
            let consumed = C3_VARIABLE_HEADER_LEN + len;
            return if consumed <= data.len() {
                consumed
            } else {
                damage.observe(DamageKind::InputTruncated);
                data.len().max(1)
            };
        }
        let len = usize::from(header & C3_LENGTH_MASK);
        let consumed = C3_VARIABLE_HEADER_LEN + len;
        if consumed > data.len() {
            damage.observe(DamageKind::InputTruncated);
            return data.len().max(1);
        }
        match SetDepth::parse(&data[..consumed]) {
            Ok(command) => {
                let target = usize::from(command.service_link.number()) - 1;
                let ids = if command.data.all_windows {
                    (0..NUM_WINDOWS).collect::<Vec<_>>()
                } else {
                    alloc::vec![usize::from(command.data.caption_window_id)]
                };
                for id in ids {
                    if let Some(window) = services[target].windows.get_mut(id)
                        && let Some(window) = window.as_mut()
                    {
                        window.set_depth = Some(command.data.clone());
                    }
                }
            }
            Err(_) => damage.observe(DamageKind::MetadataUninterpreted),
        }
        consumed
    }

    /// Handle a C1 caption command (§7.1.5 / §8.10.5). Returns bytes consumed.
    fn handle_c1(service: &mut Service, data: &[u8]) -> usize {
        let op = data[0];
        match op {
            C1_CW0..=C1_CW7 => {
                let id = (op - C1_CW0) as usize;
                if service.windows.get(id).and_then(|w| w.as_ref()).is_some() {
                    service.current_window = Some(id);
                }
                1
            }
            C1_CLW => Self::window_map_cmd(service, data, WindowMapOp::Clear),
            C1_DSW => Self::window_map_cmd(service, data, WindowMapOp::Display),
            C1_HDW => Self::window_map_cmd(service, data, WindowMapOp::Hide),
            C1_TGW => Self::window_map_cmd(service, data, WindowMapOp::Toggle),
            C1_DLW => Self::window_map_cmd(service, data, WindowMapOp::Delete),
            // DLY: command + tenths-of-seconds.
            C1_DLY => {
                service.delay_commands_ignored += 1;
                C1_DLY_LEN
            }
            C1_DLC => {
                service.delay_commands_ignored += 1;
                1
            }
            C1_RST => {
                service.reset();
                1
            }
            C1_SPA => Self::set_pen_attributes(service, data),
            C1_SPC => Self::set_pen_color(service, data),
            C1_SPL => Self::set_pen_location(service, data),
            C1_SWA => Self::set_window_attributes(service, data),
            C1_DF0..=C1_DF7 => Self::define_window(service, data),
            // 0x93–0x96 reserved 1-byte window commands (§7.1.5.1).
            _ => 1,
        }
    }

    fn window_map_cmd(service: &mut Service, data: &[u8], op: WindowMapOp) -> usize {
        let Some(&map) = data.get(1) else {
            return 1;
        };
        for id in 0..NUM_WINDOWS {
            if map & (1 << id) == 0 {
                continue;
            }
            match op {
                WindowMapOp::Clear if let Some(w) = service.windows[id].as_mut() => {
                    w.clear_text();
                }
                WindowMapOp::Clear => {}
                WindowMapOp::Display if let Some(w) = service.windows[id].as_mut() => {
                    w.state = WindowState::Visible;
                }
                WindowMapOp::Display => {}
                WindowMapOp::Hide if let Some(w) = service.windows[id].as_mut() => {
                    w.state = WindowState::Hidden;
                }
                WindowMapOp::Hide => {}
                WindowMapOp::Toggle if let Some(w) = service.windows[id].as_mut() => {
                    w.state = match w.state {
                        WindowState::Visible => WindowState::Hidden,
                        WindowState::Hidden => WindowState::Visible,
                    };
                }
                WindowMapOp::Toggle => {}
                WindowMapOp::Delete => {
                    service.windows[id] = None;
                    if service.current_window == Some(id) {
                        service.current_window = None;
                    }
                }
            }
        }
        WINDOW_MAP_CMD_LEN
    }

    /// DefineWindow DF0–DF7 (§8.10.5.2): 6 parameter bytes. A repeat of the
    /// stored definition is ignored, including its style presets.
    fn define_window(service: &mut Service, data: &[u8]) -> usize {
        const TOTAL: usize = 7;
        if data.len() < TOTAL {
            return data.len().max(1);
        }
        let id = (data[0] - C1_DF0) as usize;
        let p1 = data[P1_OFFSET];
        let p2 = data[P2_OFFSET];
        let p3 = data[P3_OFFSET];
        let p4 = data[P4_OFFSET];
        let p5 = data[P5_OFFSET];
        let p6 = data[P6_OFFSET];

        let params = [p1, p2, p3, p4, p5, p6];
        let creating = service.windows[id].is_none();
        let w = service.windows[id].get_or_insert_with(Window::new);
        if !creating && w.definition == Some(params) {
            service.current_window = Some(id);
            return TOTAL;
        }
        w.definition = Some(params);

        w.priority = p1 & WINDOW_PRIORITY_MASK;
        w.column_lock = (p1 >> COLUMN_LOCK_SHIFT) & BIT_FLAG_MASK != 0;
        w.row_lock = (p1 >> ROW_LOCK_SHIFT) & BIT_FLAG_MASK != 0;
        w.state = if (p1 >> WINDOW_STATE_SHIFT) & BIT_FLAG_MASK != 0 {
            WindowState::Visible
        } else {
            WindowState::Hidden
        };
        w.relative_position = (p2 >> RELATIVE_POSITION_SHIFT) & BIT_FLAG_MASK != 0;
        w.anchor_vertical = p2 & ANCHOR_VERTICAL_MASK;
        w.anchor_horizontal = p3;
        w.anchor_point = AnchorPoint::from_bits((p4 >> ANCHOR_POINT_SHIFT) & ANCHOR_POINT_MASK);
        let rc = ((p4 & ROW_COUNT_MASK) as usize).min(MAX_WINDOW_ROWS - 1) as u8;
        let cc = ((p5 & COLUMN_COUNT_MASK) as usize).min(MAX_WINDOW_COLS - 1) as u8;
        w.row_count = rc + 1;
        w.column_count = cc + 1;
        w.window_style = (p6 >> WINDOW_STYLE_SHIFT) & WINDOW_STYLE_MASK;
        w.pen_style = p6 & PEN_STYLE_MASK;

        if creating {
            // On create: apply preset window/pen styles, fill, pen at (0,0).
            apply_window_style(
                w,
                if w.window_style == 0 {
                    1
                } else {
                    w.window_style
                },
            );
            apply_pen_style(w, if w.pen_style == 0 { 1 } else { w.pen_style });
            w.ensure_grid();
            w.clear_text();
        } else {
            // On update: a non-zero style preset is re-applied; pen unaffected.
            if w.window_style != 0 {
                apply_window_style(w, w.window_style);
            }
            if w.pen_style != 0 {
                apply_pen_style(w, w.pen_style);
            }
            w.ensure_grid();
        }
        service.current_window = Some(id);
        TOTAL
    }

    /// SetWindowAttributes SWA (§8.10.5.8): 4 parameter bytes.
    fn set_window_attributes(service: &mut Service, data: &[u8]) -> usize {
        const TOTAL: usize = 5;
        if data.len() < TOTAL {
            return data.len().max(1);
        }
        let p1 = data[P1_OFFSET];
        let p2 = data[P2_OFFSET];
        let p3 = data[P3_OFFSET];
        let p4 = data[P4_OFFSET];
        if let Some(w) = service.current() {
            w.fill_opacity = Opacity::from_bits((p1 >> OPACITY_SHIFT) & COLOR_COMPONENT_MASK);
            w.fill_color = Color::new(
                (p1 >> COLOR_HI_SHIFT) & COLOR_COMPONENT_MASK,
                (p1 >> COLOR_MID_SHIFT) & COLOR_COMPONENT_MASK,
                p1 & COLOR_COMPONENT_MASK,
            );
            let bt_lo = (p2 >> BORDER_TYPE_LO_SHIFT) & COLOR_COMPONENT_MASK;
            w.border_color = Color::new(
                (p2 >> COLOR_HI_SHIFT) & COLOR_COMPONENT_MASK,
                (p2 >> COLOR_MID_SHIFT) & COLOR_COMPONENT_MASK,
                p2 & COLOR_COMPONENT_MASK,
            );
            let bt_hi = (p3 >> BORDER_TYPE_HI_SHIFT) & BIT_FLAG_MASK;
            w.border_type = EdgeType::from_bits((bt_hi << BORDER_TYPE_HI_IN_FIELD_SHIFT) | bt_lo);
            w.word_wrap = (p3 >> WORD_WRAP_SHIFT) & BIT_FLAG_MASK != 0;
            w.print_direction =
                PrintDirection::from_bits((p3 >> PRINT_DIRECTION_SHIFT) & COLOR_COMPONENT_MASK);
            w.scroll_direction =
                ScrollDirection::from_bits((p3 >> SCROLL_DIRECTION_SHIFT) & COLOR_COMPONENT_MASK);
            w.justify = Justify::from_bits(p3 & JUSTIFY_MASK);
            // p4: effect speed / direction / display effect — not rendered here.
            let _ = p4;
        }
        TOTAL
    }

    /// SetPenAttributes SPA (§8.10.5.9): 2 parameter bytes. A non-zero text
    /// tag takes priority, so the other attributes in the command are ignored.
    fn set_pen_attributes(service: &mut Service, data: &[u8]) -> usize {
        const TOTAL: usize = 3;
        if data.len() < TOTAL {
            return data.len().max(1);
        }
        let p1 = data[P1_OFFSET];
        let p2 = data[P2_OFFSET];
        let text_tag = (p1 >> TEXT_TAG_SHIFT) & TEXT_TAG_MASK;
        if let Some(w) = service.current()
            && text_tag == 0
        {
            w.pen_offset = PenOffset::from_bits((p1 >> PEN_OFFSET_SHIFT) & COLOR_COMPONENT_MASK);
            w.pen_size = PenSize::from_bits(p1 & COLOR_COMPONENT_MASK);
            w.italics = (p2 >> ITALICS_SHIFT) & BIT_FLAG_MASK != 0;
            w.underline = (p2 >> UNDERLINE_SHIFT) & BIT_FLAG_MASK != 0;
            w.edge_type = EdgeType::from_bits((p2 >> PEN_EDGE_TYPE_SHIFT) & PEN_EDGE_TYPE_MASK);
            w.font_style = FontStyle::from_bits(p2 & FONT_STYLE_MASK);
        }
        TOTAL
    }

    /// SetPenColor SPC (§8.10.5.10): 3 parameter bytes.
    fn set_pen_color(service: &mut Service, data: &[u8]) -> usize {
        const TOTAL: usize = 4;
        if data.len() < TOTAL {
            return data.len().max(1);
        }
        let p1 = data[P1_OFFSET];
        let p2 = data[P2_OFFSET];
        let p3 = data[P3_OFFSET];
        if let Some(w) = service.current() {
            w.fg_opacity = Opacity::from_bits((p1 >> OPACITY_SHIFT) & COLOR_COMPONENT_MASK);
            w.fg_color = Color::new(
                (p1 >> COLOR_HI_SHIFT) & COLOR_COMPONENT_MASK,
                (p1 >> COLOR_MID_SHIFT) & COLOR_COMPONENT_MASK,
                p1 & COLOR_COMPONENT_MASK,
            );
            w.bg_opacity = Opacity::from_bits((p2 >> OPACITY_SHIFT) & COLOR_COMPONENT_MASK);
            w.bg_color = Color::new(
                (p2 >> COLOR_HI_SHIFT) & COLOR_COMPONENT_MASK,
                (p2 >> COLOR_MID_SHIFT) & COLOR_COMPONENT_MASK,
                p2 & COLOR_COMPONENT_MASK,
            );
            // p3 = edge colour (the pen's own edge, not the window border).
            w.edge_color = Color::new(
                (p3 >> COLOR_HI_SHIFT) & COLOR_COMPONENT_MASK,
                (p3 >> COLOR_MID_SHIFT) & COLOR_COMPONENT_MASK,
                p3 & COLOR_COMPONENT_MASK,
            );
        }
        TOTAL
    }

    /// SetPenLocation SPL (§8.10.5.11): 2 parameter bytes.
    fn set_pen_location(service: &mut Service, data: &[u8]) -> usize {
        const TOTAL: usize = 3;
        if data.len() < TOTAL {
            return data.len().max(1);
        }
        let row = (data[P1_OFFSET] & PEN_ROW_MASK) as usize;
        let col = (data[P2_OFFSET] & PEN_COL_MASK) as usize;
        if let Some(w) = service.current() {
            w.set_pen_location(row, col);
        }
        TOTAL
    }

    fn put(service: &mut Service, ch: char) {
        if let Some(w) = service.current() {
            w.put_char(ch);
        }
    }

    /// G0 byte → glyph (§7.1.6): ASCII printable, 0x7F = musical note ♪.
    fn g0_char(b: u8) -> char {
        if b == G0_MUSIC_NOTE {
            '\u{266A}'
        } else {
            char::from(b)
        }
    }

    /// G2 byte → glyph (§7.1.8 / Table 17), with substitution for the rest.
    fn g2_char(b: u8) -> char {
        match b {
            0x20 | 0x21 => ' ', // TSP / NBTSP — transparent space
            0x25 => '\u{2026}', // …
            0x2A => '\u{0160}', // Š
            0x2C => '\u{0152}', // Œ
            0x30 => '\u{25A0}', // ■ solid block
            0x31 => '\u{2018}', // ‘
            0x32 => '\u{2019}', // ’
            0x33 => '\u{201C}', // "
            0x34 => '\u{201D}', // "
            0x35 => '\u{2022}', // • bullet
            0x39 => '\u{2122}', // ™
            0x3A => '\u{0161}', // š
            0x3C => '\u{0153}', // œ
            0x3D => '\u{2120}', // ℠
            0x3F => '\u{0178}', // Ÿ
            0x76 => '\u{215B}', // ⅛
            0x77 => '\u{215C}', // ⅜
            0x78 => '\u{215D}', // ⅝
            0x79 => '\u{215E}', // ⅞
            0x7A => '\u{2502}',
            0x7B => '\u{2510}',
            0x7C => '\u{2514}',
            0x7D => '\u{2014}',
            0x7E => '\u{2518}',
            0x7F => '\u{250C}',
            _ => '_', // unsupported G2 ⇒ underscore (Table 28 floor)
        }
    }

    /// G3 byte → glyph (§7.1.9): 0xA0 = [CC] icon; the rest substitute `_`.
    fn g3_char(b: u8) -> char {
        if b == G3_CC_ICON {
            '\u{1F4FA}' // 📺 stand-in for the [CC] icon
        } else {
            '_'
        }
    }

    /// Read the windows of a service (`1`–`6`). Returns an empty array view for
    /// an out-of-range service number.
    #[must_use]
    pub fn windows(&self, service_number: usize) -> &[Option<Window>; NUM_WINDOWS] {
        const EMPTY: [Option<Window>; NUM_WINDOWS] =
            [None, None, None, None, None, None, None, None];
        if service_number == 0 || service_number > NUM_SERVICES {
            return &EMPTY;
        }
        &self.services[service_number - 1].windows
    }

    /// How many `DLY` and `DLC` commands service `service_number` (`1`–`6`)
    /// has carried. The decoder reads past them and applies no delay, so text
    /// shows at the time its packet arrives, not after the delay the source
    /// asked for. `0` for an out-of-range service number.
    #[must_use]
    pub fn delay_commands_ignored(&self, service_number: usize) -> usize {
        if service_number == 0 || service_number > NUM_SERVICES {
            return 0;
        }
        self.services[service_number - 1].delay_commands_ignored
    }

    /// Take the damage reports accumulated since the last call. One report
    /// per kind is emitted, with the count of observations in its ordinal, so
    /// the decoder's state stays bounded whatever the input length.
    pub fn take_damage(&mut self) -> Vec<Damage> {
        self.damage.take()
    }

    /// All decoded text for a service (`1`–`6`), visible-window text joined with
    /// `\n` in window-priority order (0 = highest first), then by window ID.
    #[must_use]
    pub fn service_text(&self, service_number: usize) -> String {
        if service_number == 0 || service_number > NUM_SERVICES {
            return String::new();
        }
        let svc = &self.services[service_number - 1];
        let mut idxs: Vec<usize> = (0..NUM_WINDOWS)
            .filter(|&i| {
                svc.windows[i]
                    .as_ref()
                    .is_some_and(|w| w.state == WindowState::Visible)
            })
            .collect();
        idxs.sort_by_key(|&i| {
            svc.windows[i]
                .as_ref()
                .map_or((u8::MAX, i), |w| (w.priority, i))
        });
        let mut out = String::new();
        for i in idxs {
            if let Some(w) = svc.windows[i].as_ref() {
                let t = w.text();
                if t.is_empty() {
                    continue;
                }
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&t);
            }
        }
        out
    }
}

/// The window-map command kinds that share the CLW/DSW/HDW/TGW/DLW bitmap byte.
#[derive(Clone, Copy)]
enum WindowMapOp {
    Clear,
    Display,
    Hide,
    Toggle,
    Delete,
}

/// Apply a predefined window style 1–7 (Table 26).
fn apply_window_style(w: &mut Window, id: u8) {
    // All presets: print dir L→R (except 7), scroll BOTTOM→TOP (except 7),
    // border NONE, display effect SNAP. justify + wordwrap + fill vary.
    w.border_type = EdgeType::None;
    match id {
        1 => style(w, Justify::Left, false, Some(Color::BLACK), Opacity::Solid),
        2 => style(w, Justify::Left, false, None, Opacity::Transparent),
        3 => style(
            w,
            Justify::Center,
            false,
            Some(Color::BLACK),
            Opacity::Solid,
        ),
        4 => style(w, Justify::Left, true, Some(Color::BLACK), Opacity::Solid),
        5 => style(w, Justify::Left, true, None, Opacity::Transparent),
        6 => style(w, Justify::Center, true, Some(Color::BLACK), Opacity::Solid),
        7 => {
            w.justify = Justify::Left;
            w.word_wrap = false;
            w.print_direction = PrintDirection::TopToBottom;
            w.scroll_direction = ScrollDirection::RightToLeft;
            w.fill_color = Color::BLACK;
            w.fill_opacity = Opacity::Solid;
        }
        _ => {}
    }
}

fn style(w: &mut Window, j: Justify, ww: bool, fill: Option<Color>, op: Opacity) {
    w.justify = j;
    w.word_wrap = ww;
    w.print_direction = PrintDirection::LeftToRight;
    w.scroll_direction = ScrollDirection::BottomToTop;
    w.fill_opacity = op;
    if let Some(c) = fill {
        w.fill_color = c;
    }
}

/// Apply a predefined pen style 1–7 (Table 27).
fn apply_pen_style(w: &mut Window, id: u8) {
    w.pen_size = PenSize::Standard;
    w.pen_offset = PenOffset::Normal;
    w.italics = false;
    w.underline = false;
    w.fg_color = Color::WHITE;
    w.fg_opacity = Opacity::Solid;
    match id {
        1 => pen(
            w,
            FontStyle::Default,
            EdgeType::None,
            Color::BLACK,
            Opacity::Solid,
        ),
        2 => pen(
            w,
            FontStyle::MonospacedSerif,
            EdgeType::None,
            Color::BLACK,
            Opacity::Solid,
        ),
        3 => pen(
            w,
            FontStyle::ProportionalSerif,
            EdgeType::None,
            Color::BLACK,
            Opacity::Solid,
        ),
        4 => pen(
            w,
            FontStyle::MonospacedSansSerif,
            EdgeType::None,
            Color::BLACK,
            Opacity::Solid,
        ),
        5 => pen(
            w,
            FontStyle::ProportionalSansSerif,
            EdgeType::None,
            Color::BLACK,
            Opacity::Solid,
        ),
        6 => pen(
            w,
            FontStyle::MonospacedSansSerif,
            EdgeType::Uniform,
            Color::BLACK,
            Opacity::Transparent,
        ),
        7 => pen(
            w,
            FontStyle::ProportionalSansSerif,
            EdgeType::Uniform,
            Color::BLACK,
            Opacity::Transparent,
        ),
        _ => {}
    }
}

fn pen(w: &mut Window, font: FontStyle, edge: EdgeType, bg: Color, bg_op: Opacity) {
    w.font_style = font;
    w.edge_type = edge;
    w.bg_color = bg;
    w.bg_opacity = bg_op;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a single-service CCP carrying `cmds` as service `svc`'s block.
    fn ccp(svc: u8, cmds: &[u8]) -> Vec<u8> {
        let mut sb = alloc::vec![(svc << 5) | (cmds.len() as u8)];
        sb.extend_from_slice(cmds);
        // size_code = number of byte-pairs including the header byte.
        let size_code = (sb.len().div_ceil(2) + 1) as u8 & 0x3F;
        let mut packet = alloc::vec![size_code];
        packet.extend_from_slice(&sb);
        packet
    }

    /// CTA-708-E DefineWindow worked example (`cea708-decode.md`, p.66–67):
    /// `0x9A 38 4A D1 8B 0F 11` → window id=2, visible=YES, rl=YES, cl=YES,
    /// priority=0, rp=0, av=74, ah=209, ap=8, rc=11 (→12 rows), cc=15 (→16 cols),
    /// ws=2, ps=1.
    #[test]
    fn define_window_worked_example() {
        let mut dec = Cea708Decoder::new();
        let packet = ccp(1, &[0x9A, 0x38, 0x4A, 0xD1, 0x8B, 0x0F, 0x11]);
        dec.push_packet(&packet);
        let w = dec.windows(1)[2].as_ref().expect("window 2 defined");
        assert_eq!(w.state, WindowState::Visible);
        assert!(w.row_lock);
        assert!(w.column_lock);
        assert_eq!(w.priority, 0);
        assert!(!w.relative_position);
        assert_eq!(w.anchor_vertical, 74);
        assert_eq!(w.anchor_horizontal, 209);
        assert_eq!(w.anchor_point, AnchorPoint::BottomRight);
        assert_eq!(w.row_count, 12);
        assert_eq!(w.column_count, 16);
        assert_eq!(w.window_style, 2);
        assert_eq!(w.pen_style, 1);
    }

    /// SWA worked example (`cea708-decode.md`, p.76):
    /// `0x97,0x64,0x53,0x88,0x22` → border type = 5 (SHADOW_RIGHT).
    #[test]
    fn swa_border_type_split() {
        let mut dec = Cea708Decoder::new();
        // define a window first (so there is a current window), then SWA.
        let packet = ccp(
            1,
            &[
                0x98, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, // DF0 visible, defaults
                0x97, 0x64, 0x53, 0x88, 0x22, // SWA
            ],
        );
        dec.push_packet(&packet);
        let w = dec.windows(1)[0].as_ref().expect("window 0");
        assert_eq!(w.border_type, EdgeType::RightDropShadow);
    }

    /// A simple caption: define a window (visible), write "Hi", read service text.
    #[test]
    fn decode_text() {
        let mut dec = Cea708Decoder::new();
        let packet = ccp(
            1,
            &[
                0x98, 0x20, 0x00, 0x00, 0x02, 0x0F, 0x00, // DF0 visible, 3 rows × 16
                b'H', b'i',
            ],
        );
        dec.push_packet(&packet);
        assert_eq!(dec.service_text(1), "Hi");
    }

    /// ≥2 services + multi-window exercised in one packet.
    #[test]
    fn two_services_multi_window() {
        let mut dec = Cea708Decoder::new();
        // Service 1: define window 0 visible, write "S1".
        let s1_block = [0x98, 0x20, 0x00, 0x00, 0x00, 0x0F, 0x00, b'S', b'1'];
        // Service 2: define window 1 visible, write "S2".
        let s2_block = [0x99, 0x20, 0x00, 0x00, 0x00, 0x0F, 0x00, b'S', b'2'];
        let mut data = Vec::new();
        data.push((1 << 5) | (s1_block.len() as u8));
        data.extend_from_slice(&s1_block);
        data.push((2 << 5) | (s2_block.len() as u8));
        data.extend_from_slice(&s2_block);
        let size_code = (data.len().div_ceil(2) + 1) as u8 & 0x3F;
        let mut packet = alloc::vec![size_code];
        packet.extend_from_slice(&data);
        dec.push_packet(&packet);
        assert_eq!(dec.service_text(1), "S1");
        assert_eq!(dec.service_text(2), "S2");
        assert!(dec.windows(1)[0].is_some());
        assert!(dec.windows(2)[1].is_some());
    }

    #[test]
    fn services_seen_covers_unmodelled_and_extended_services() {
        let mut dec = Cea708Decoder::new();
        dec.push_packet(&ccp(1, b"A"));
        dec.push_packet(&ccp(2, &[0x00, 0x00]));
        let extended = [(7 << 5) | 1, 63, b'Z'];
        let size_code = (extended.len().div_ceil(2) + 1) as u8 & 0x3F;
        let mut packet = alloc::vec![size_code];
        packet.extend_from_slice(&extended);
        dec.push_packet(&packet);
        assert_eq!(dec.services_seen(), alloc::vec![1, 63]);
    }

    #[test]
    fn carriage_return_rolls_up() {
        let mut w = Window::new();
        w.row_count = 2;
        w.column_count = 10;
        w.ensure_grid();
        w.put_char('A');
        w.carriage_return();
        w.put_char('B');
        w.carriage_return(); // now at bottom; should roll up
        w.put_char('C');
        assert_eq!(w.text(), "B\nC");
    }

    #[test]
    fn g0_music_note() {
        assert_eq!(Cea708Decoder::g0_char(0x7F), '\u{266A}');
        assert_eq!(Cea708Decoder::g0_char(b'A'), 'A');
    }

    #[test]
    fn no_panic_on_arbitrary_input() {
        // Feed adversarial / truncated / malformed bytes; must never panic.
        let inputs: &[&[u8]] = &[
            &[],
            &[0x00],
            &[0xFF],
            &[0x01, 0x98],                               // DefineWindow truncated
            &[0x3F, 0x80, 0x90, 0x91, 0x92, 0x97, 0x98], // size_code huge, partial cmds
            &[0x20, 0xEE, (7 << 5) | 1],                 // extended service escape truncated
            &[0x10, 0x9A],                               // C0 EXT1 → C3 variable, truncated
            &[0x18, 0x00],                               // P16 truncated
        ];
        for inp in inputs {
            let mut dec = Cea708Decoder::new();
            dec.push_packet(inp);
        }
        // a long pseudo-random stream
        let mut dec = Cea708Decoder::new();
        let mut x: u32 = 0x1234_5678;
        let mut buf = Vec::new();
        for _ in 0..4096 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            buf.push((x >> 16) as u8);
        }
        dec.push_packet(&buf);
        // also drive it via triplets
        let mut dec2 = Cea708Decoder::new();
        let triplets: Vec<CcTriplet> = buf
            .chunks(2)
            .map(|c| CcTriplet {
                cc_valid: true,
                cc_type: CcType::Dtvcc708Data,
                cc_data_1: c[0],
                cc_data_2: *c.get(1).unwrap_or(&0),
            })
            .collect();
        dec2.push_triplets(&triplets);
    }

    #[test]
    fn set_pen_location_back_over_existing_text_overwrites() {
        let mut d = Cea708Decoder::new();
        d.push_packet(&[0x05, 0x27, 0x9A, 0x38, 0x4A, 0xD1, 0x8B, 0x0F, 0x11, 0x00]);
        d.push_packet(&[0x45, 0x26, b'A', b'B', b'C', 0x92, 0x00, 0x00, 0x00, 0x00]);
        d.push_packet(&[0x82, 0x22, b'X', 0x00]);
        let w = d.windows(1)[2].as_ref().unwrap();
        assert_eq!(w.text(), "XBC");
    }

    const DF0_3_ROWS: [u8; 7] = [0x98, 0x20, 0x00, 0x00, 0x02, 0x0F, 0x00];
    const DF0_2_ROWS: [u8; 7] = [0x98, 0x20, 0x00, 0x00, 0x01, 0x0F, 0x00];

    /// R12-4: re-defining a window with fewer rows keeps the text on screen
    /// and leaves the pen writable.
    #[test]
    fn shrinking_a_window_keeps_its_text_and_the_pen() {
        let mut dec = Cea708Decoder::new();
        let mut cmds = DF0_3_ROWS.to_vec();
        cmds.extend_from_slice(&[b'A', 0x0D, b'B', 0x0D, b'C']);
        cmds.extend_from_slice(&DF0_2_ROWS);
        cmds.push(b'X');
        dec.push_packet(&ccp(1, &cmds));
        assert_eq!(dec.service_text(1), "B\nCX");
    }

    #[test]
    fn growing_a_window_keeps_its_text() {
        let mut dec = Cea708Decoder::new();
        let mut cmds = DF0_2_ROWS.to_vec();
        cmds.extend_from_slice(&[b'A', 0x0D, b'B']);
        cmds.extend_from_slice(&DF0_3_ROWS);
        dec.push_packet(&ccp(1, &cmds));
        assert_eq!(dec.service_text(1), "A\nB");
    }

    /// R12-9: BS erases the cell it backs over, not the rest of the row.
    #[test]
    fn back_space_erases_one_cell() {
        let mut dec = Cea708Decoder::new();
        let mut cmds = DF0_3_ROWS.to_vec();
        cmds.extend_from_slice(b"HELLO");
        cmds.extend_from_slice(&[0x92, 0x00, 0x02, 0x08]);
        dec.push_packet(&ccp(1, &cmds));
        assert_eq!(dec.service_text(1), "H LLO");
    }

    /// R12-14: an extended service header below 7 is not permitted; its
    /// block is not routed to the standard service of that number.
    #[test]
    fn extended_service_number_below_seven_is_ignored() {
        let mut cmds = DF0_3_ROWS.to_vec();
        cmds.extend_from_slice(b"HI");
        let mut sb = alloc::vec![(7u8 << 5) | cmds.len() as u8, 0x01];
        sb.extend_from_slice(&cmds);
        let mut packet = alloc::vec![(sb.len().div_ceil(2) + 1) as u8 & 0x3F];
        packet.extend_from_slice(&sb);
        let mut dec = Cea708Decoder::new();
        dec.push_packet(&packet);
        assert_eq!(dec.service_text(1), "");
        assert!(dec.windows(1)[0].is_none());
    }

    #[test]
    fn spa_nonzero_text_tag_takes_priority() {
        let mut dec = Cea708Decoder::new();
        let mut cmds = DF0_3_ROWS.to_vec();
        cmds.extend_from_slice(&[0x90, 0x4A, 0xCA]);
        dec.push_packet(&ccp(1, &cmds));
        let w = dec.windows(1)[0].as_ref().unwrap();
        assert_eq!(w.pen_size, PenSize::Standard);
        assert_eq!(w.font_style, FontStyle::Default);
        assert!(!w.italics);
        assert!(!w.underline);
        assert_eq!(w.edge_type, EdgeType::None);
    }

    #[test]
    fn spa_zero_text_tag_applies_pen_attributes() {
        let mut dec = Cea708Decoder::new();
        let mut cmds = DF0_3_ROWS.to_vec();
        cmds.extend_from_slice(&[0x90, 0x0A, 0xCA]);
        dec.push_packet(&ccp(1, &cmds));
        let w = dec.windows(1)[0].as_ref().unwrap();
        assert_eq!(w.pen_size, PenSize::Large);
        assert_eq!(w.font_style, FontStyle::ProportionalSerif);
        assert!(w.italics);
        assert!(w.underline);
        assert_eq!(w.edge_type, EdgeType::Raised);
    }

    #[test]
    fn identical_define_window_does_not_reapply_styles() {
        let mut dec = Cea708Decoder::new();
        let df = [0x9A, 0x38, 0x4A, 0xD1, 0x8B, 0x0F, 0x11];
        let mut cmds = df.to_vec();
        cmds.extend_from_slice(&[0x97, 0x64, 0x53, 0x88, 0x22]);
        cmds.extend_from_slice(&df);
        dec.push_packet(&ccp(1, &cmds));
        let w = dec.windows(1)[2].as_ref().unwrap();
        assert_eq!(w.border_type, EdgeType::RightDropShadow);
    }

    #[test]
    fn define_window_counts_stay_within_spec_ranges() {
        let mut dec = Cea708Decoder::new();
        dec.push_packet(&ccp(1, &[0x98, 0x20, 0x00, 0x00, 0x8F, 0x3F, 0x00]));
        let w = dec.windows(1)[0].as_ref().unwrap();
        assert_eq!(w.row_count, 12);
        assert_eq!(w.column_count, 42);
    }

    #[test]
    fn g2_box_drawing_characters_are_decoded() {
        let mut dec = Cea708Decoder::new();
        let mut cmds = DF0_3_ROWS.to_vec();
        cmds.extend_from_slice(&[0x10, 0x7A, 0x10, 0x7D]);
        dec.push_packet(&ccp(1, &cmds));
        assert_eq!(dec.service_text(1), "│—");
    }
}
