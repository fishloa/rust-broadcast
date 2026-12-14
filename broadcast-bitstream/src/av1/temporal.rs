use super::*;

/// What one temporal unit contributes to a random-access decision (§7.5).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemporalUnitFacts {
    /// An `OBU_TEMPORAL_DELIMITER` was present.
    has_temporal_delimiter: bool,
    /// A sequence header OBU appeared before the unit's first frame header.
    sequence_header_first: bool,
    /// `frame_type` of the first frame header (`None` when absent or unknown).
    first_frame_type: Option<FrameType>,
    /// `show_frame` of the first frame header.
    first_show_frame: bool,
    /// `show_existing_frame` of the first frame header.
    first_show_existing_frame: bool,
    /// `temporal_id` of the first frame header's OBU (0 without extension).
    first_temporal_id: u8,
    /// A frame header appeared in this unit.
    has_frame: bool,
    /// A key frame was coded in this unit (shown or not).
    has_key_frame: bool,
    /// A `show_existing_frame` header appeared in this unit.
    show_existing_frame: bool,
    /// `RefFrameType` of the slot the unit's last `show_existing_frame`
    /// showed, `None` when absent or unknown (§7.21).
    shown_existing_frame_type: Option<FrameType>,
}

impl TemporalUnitFacts {
    const EMPTY: Self = Self {
        has_temporal_delimiter: false,
        sequence_header_first: false,
        first_frame_type: None,
        first_show_frame: false,
        first_show_existing_frame: false,
        first_temporal_id: 0,
        has_frame: false,
        has_key_frame: false,
        show_existing_frame: false,
        shown_existing_frame_type: None,
    };

    /// §7.5: the unit starts a new coded video sequence, so it is a random
    /// access point: a sequence header OBU precedes the first frame header,
    /// and that header has `frame_type == KEY_FRAME`, `show_frame == 1`,
    /// `show_existing_frame == 0` and `temporal_id == 0`.
    #[must_use]
    pub fn is_random_access_point(&self) -> bool {
        self.sequence_header_first
            && self.first_frame_type == Some(FrameType::Key)
            && self.first_show_frame
            && !self.first_show_existing_frame
            && self.first_temporal_id == 0
    }

    /// The unit shows an earlier hidden key frame through
    /// `show_existing_frame` (§7.21): decoding can start at the key frame's
    /// own temporal unit and present from this one.
    #[must_use]
    pub fn shows_existing_key_frame(&self) -> bool {
        self.shown_existing_frame_type == Some(FrameType::Key)
    }

    /// An `OBU_TEMPORAL_DELIMITER` was present.
    #[must_use]
    pub const fn has_temporal_delimiter(&self) -> bool {
        self.has_temporal_delimiter
    }
    /// A sequence header OBU appeared before the unit's first frame header.
    #[must_use]
    pub const fn sequence_header_first(&self) -> bool {
        self.sequence_header_first
    }
    /// `frame_type` of the first frame header.
    #[must_use]
    pub const fn first_frame_type(&self) -> Option<FrameType> {
        self.first_frame_type
    }
    /// `show_frame` of the first frame header.
    #[must_use]
    pub const fn first_show_frame(&self) -> bool {
        self.first_show_frame
    }
    /// `show_existing_frame` of the first frame header.
    #[must_use]
    pub const fn first_show_existing_frame(&self) -> bool {
        self.first_show_existing_frame
    }
    /// `temporal_id` of the first frame header's OBU.
    #[must_use]
    pub const fn first_temporal_id(&self) -> u8 {
        self.first_temporal_id
    }
    /// A frame header appeared in this unit.
    #[must_use]
    pub const fn has_frame(&self) -> bool {
        self.has_frame
    }
    /// A key frame was coded in this unit.
    #[must_use]
    pub const fn has_key_frame(&self) -> bool {
        self.has_key_frame
    }
    /// A `show_existing_frame` header appeared in this unit.
    #[must_use]
    pub const fn show_existing_frame(&self) -> bool {
        self.show_existing_frame
    }
    /// `RefFrameType` of the slot the unit's last `show_existing_frame` showed.
    #[must_use]
    pub const fn shown_existing_frame_type(&self) -> Option<FrameType> {
        self.shown_existing_frame_type
    }
}

/// Follows the OBUs of a walk in order and reads each frame header once: the
/// latest sequence header applies, and every `OBU_FRAME_HEADER` or
/// `OBU_FRAME` goes through [`FrameHeader::parse`] with one [`DecoderState`].
/// A second frame header while `SeenFrameHeader` is 1 is non-conforming
/// (§5.9.1, §7.5), so each one starts a new frame; an
/// `OBU_REDUNDANT_FRAME_HEADER` is a copy and is never read.
#[non_exhaustive]
#[derive(Clone, Debug, Default)]
pub struct FrameTracker {
    sequence: Option<SequenceHeader>,
    state: DecoderState,
    current: Option<FrameHeader>,
    seen_frame_header: bool,
    /// `TileNum` the next tile group of the current frame must start at
    /// (§6.10.1), while the frame is open and its tile count known.
    next_tile: Option<u32>,
}

/// §6.10.1: the last tile group of each frame ends at the last tile.
const FRAME_ENDS_AT_LAST_TILE: &str =
    "tg_end of the last tile group of a frame equals NumTiles - 1";
/// §6.10.1: tile groups arrive in order.
const TILE_GROUP_IN_ORDER: &str = "tg_start equals TileNum when the tile group starts";
/// §6.10.1: an `OBU_FRAME` carries the whole frame's tiles.
const FRAME_OBU_WHOLE: &str = "tile_start_and_end_present_flag is 0 in an OBU_FRAME";
/// §6.8.14: the CDF update tile exists.
const CONTEXT_TILE_EXISTS: &str = "context_update_tile_id is less than TileCols * TileRows";

impl FrameTracker {
    /// Nothing seen yet: no sequence header and no known reference slot.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The sequence header in force.
    #[must_use]
    pub fn sequence(&self) -> Option<&SequenceHeader> {
        self.sequence.as_ref()
    }

    /// The reference state after the OBUs pushed so far.
    #[must_use]
    pub fn state(&self) -> &DecoderState {
        &self.state
    }

    /// The header of the frame the last pushed OBU belongs to, `None` when
    /// no frame is open or its header could not be read.
    #[must_use]
    pub fn current(&self) -> Option<&FrameHeader> {
        self.current.as_ref()
    }

    /// Forget the open frame without losing the sequence header or reference
    /// slots, so a new sample can start with its own tile groups.
    pub fn reset_open_frame(&mut self) {
        self.current = None;
        self.next_tile = None;
        self.seen_frame_header = false;
    }

    /// Take one OBU. Returns the frame header when this OBU started a new
    /// frame (a frame header before any sequence header is not read).
    ///
    /// A malformed sequence or frame header is a [`ParseFinding`]: the
    /// sequence header (for the former) and every reference slot are
    /// forgotten, and the walk goes on. So is an `OBU_REDUNDANT_FRAME_HEADER`
    /// outside a frame (§6.8.1). A broken tile-group conformance requirement
    /// (§6.10.1: tile groups in order, the frame's last ending at its last
    /// tile, none signalled inside an `OBU_FRAME`; `context_update_tile_id`
    /// within the frame) is a [`ParseFinding::Av1Conformance`].
    pub fn push(
        &mut self,
        obu: &Obu<'_>,
        limits: &Av1Limits,
        findings: &mut Findings,
    ) -> Option<&FrameHeader> {
        match obu.header.obu_type {
            ObuType::TemporalDelimiter => {
                self.close_frame(obu.offset, findings);
                self.seen_frame_header = false;
            }
            ObuType::SequenceHeader => match SequenceHeader::parse(obu.payload, limits) {
                Ok(seq) => self.sequence = Some(seq),
                Err(error) => {
                    findings.push(ParseFinding::parameter_set("AV1 sequence header", &error));
                    self.sequence = None;
                    self.forget();
                }
            },
            ObuType::RedundantFrameHeader if !self.seen_frame_header => {
                findings.push(ParseFinding::obu(obu.offset));
            }
            ObuType::FrameHeader | ObuType::Frame => {
                self.close_frame(obu.offset, findings);
                let seq = self.sequence.as_ref()?;
                let header = match FrameHeader::parse(obu, seq, limits, &mut self.state) {
                    Ok(header) => header,
                    Err(error) => {
                        findings.push(ParseFinding::parameter_set("AV1 frame header", &error));
                        self.forget();
                        return None;
                    }
                };
                self.seen_frame_header = !header.show_existing_frame;
                self.next_tile = None;
                if let Some(tile_info) = header.tile_info()
                    && !header.show_existing_frame
                {
                    if tile_info.context_update_tile_id >= tile_info.num_tiles() {
                        findings.push(ParseFinding::av1_conformance(
                            obu.offset,
                            CONTEXT_TILE_EXISTS,
                        ));
                    }
                    self.next_tile = Some(0);
                }
                if obu.header.obu_type == ObuType::Frame {
                    let layout = TileGroupLayout::parse_frame(obu.payload, &header, limits);
                    self.tile_group(layout.ok(), obu.offset, true, findings);
                }
                self.current = Some(header);
                return self.current.as_ref();
            }
            ObuType::TileGroup => {
                let tile_info = self.current.as_ref().and_then(FrameHeader::tile_info);
                let layout = tile_info.and_then(|tile_info| {
                    TileGroupLayout::parse(obu.payload, &tile_info, limits).ok()
                });
                self.tile_group(layout, obu.offset, false, findings);
            }
            _ => {}
        }
        None
    }

    fn forget(&mut self) {
        self.state.forget();
        self.current = None;
        self.seen_frame_header = false;
        self.next_tile = None;
    }

    /// A frame still waiting for tiles when the next frame or temporal unit
    /// starts never reached its last tile (§6.10.1).
    fn close_frame(&mut self, offset: usize, findings: &mut Findings) {
        if self.next_tile.take().is_some() {
            findings.push(ParseFinding::av1_conformance(
                offset,
                FRAME_ENDS_AT_LAST_TILE,
            ));
        }
    }

    fn tile_group(
        &mut self,
        layout: Option<TileGroupLayout>,
        offset: usize,
        in_frame_obu: bool,
        findings: &mut Findings,
    ) {
        let Some(layout) = layout else {
            self.next_tile = None;
            return;
        };
        if in_frame_obu && layout.tile_start_and_end_present {
            findings.push(ParseFinding::av1_conformance(offset, FRAME_OBU_WHOLE));
        }
        if let Some(expected) = self.next_tile
            && layout.tg_start != expected
        {
            findings.push(ParseFinding::av1_conformance(offset, TILE_GROUP_IN_ORDER));
        }
        if layout.ends_frame() {
            self.next_tile = None;
            self.seen_frame_header = false;
        } else {
            self.next_tile = Some(layout.tg_end.saturating_add(1));
        }
    }
}

/// Classify the temporal units of a walk from its start (§7.5), reading the
/// frame headers through one [`FrameTracker`]; a malformed header is a
/// finding, not a failed walk. Only the caller's temporal-unit limit fails it.
pub fn classify_temporal_units(
    obus: &[Obu<'_>],
    limits: &Av1Limits,
    findings: &mut Findings,
) -> Result<Vec<TemporalUnitFacts>> {
    let mut facts: Vec<TemporalUnitFacts> = Vec::new();
    let mut tracker = FrameTracker::new();
    let mut unit = None;
    for obu in obus {
        if unit != Some(obu.temporal_unit) {
            if facts.len() >= limits.max_temporal_units {
                return Err(Error::InvalidInput("temporal units exceed caller limit"));
            }
            facts.push(TemporalUnitFacts::EMPTY);
            unit = Some(obu.temporal_unit);
        }
        let Some(entry) = facts.last_mut() else {
            continue;
        };
        match obu.header.obu_type {
            ObuType::TemporalDelimiter => entry.has_temporal_delimiter = true,
            ObuType::SequenceHeader if !entry.has_frame => entry.sequence_header_first = true,
            _ => {}
        }
        let is_frame = matches!(
            obu.header.obu_type,
            ObuType::FrameHeader | ObuType::RedundantFrameHeader | ObuType::Frame
        );
        let first = is_frame && !entry.has_frame;
        entry.has_frame |= is_frame;
        let Some(header) = tracker.push(obu, limits, findings) else {
            continue;
        };
        if first {
            entry.first_frame_type = header.frame_type;
            entry.first_show_frame = header.show_frame;
            entry.first_show_existing_frame = header.show_existing_frame;
            entry.first_temporal_id = obu
                .header
                .extension
                .map_or(0, |extension| extension.temporal_id);
        }
        if header.show_existing_frame {
            entry.show_existing_frame = true;
            entry.shown_existing_frame_type = header.frame_type;
        } else {
            entry.has_key_frame |= header.frame_type == Some(FrameType::Key);
        }
    }
    Ok(facts)
}
