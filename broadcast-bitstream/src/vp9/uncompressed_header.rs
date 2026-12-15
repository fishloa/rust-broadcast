//! `uncompressed_header()` syntax (VP9 spec v0.6 §6.2 and §6.2.1-§6.2.14,
//! transcribed in `private/specs-verified/google/vp9/`).
//!
//! [`Vp9FrameHeader::parse`] reads one frame from the start of a sample and
//! reports its length after `trailing_bits()`. It needs no state from earlier
//! frames to find that length. Dimension facts for inter frames may depend on
//! reference slots; a caller-held [`Vp9StreamState`] supplies them, and
//! without it the facts are `None`.

use super::bits::{invalid, read_byte, read_field, read_flag, read_signed};
use super::*;
use crate::error::Result;

/// `frame_type` (§6.2), `f(1)`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameType {
    /// 0: `KEY_FRAME`.
    Key,
    /// 1: `NON_KEY_FRAME` (inter or intra-only).
    Inter,
}

impl FrameType {
    /// Spec token for this frame type.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Key => "KEY_FRAME",
            Self::Inter => "NON_KEY_FRAME",
        }
    }

    fn from_wire(value: u32) -> Self {
        if value == 0 { Self::Key } else { Self::Inter }
    }
}

broadcast_core::impl_spec_display!(FrameType);

/// `interpolation_filter` (§6.2.7 and §7.3).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterpolationFilter {
    /// 0: `EIGHTTAP`.
    EightTap,
    /// 1: `EIGHTTAP_SMOOTH`.
    EightTapSmooth,
    /// 2: `EIGHTTAP_SHARP`.
    EightTapSharp,
    /// 3: `BILINEAR`.
    Bilinear,
    /// 4: `SWITCHABLE`.
    Switchable,
}

impl InterpolationFilter {
    /// Spec token for this filter.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::EightTap => "EIGHTTAP",
            Self::EightTapSmooth => "EIGHTTAP_SMOOTH",
            Self::EightTapSharp => "EIGHTTAP_SHARP",
            Self::Bilinear => "BILINEAR",
            Self::Switchable => "SWITCHABLE",
        }
    }

    fn from_wire(value: u32) -> Result<Self> {
        Ok(match value {
            0 => Self::EightTap,
            1 => Self::EightTapSmooth,
            2 => Self::EightTapSharp,
            3 => Self::Bilinear,
            4 => Self::Switchable,
            _ => return Err(invalid("interpolation_filter", u64::from(value), "0..=4")),
        })
    }
}

broadcast_core::impl_spec_display!(InterpolationFilter);

/// `color_config()` facts (§6.2.2, §7.2).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorConfig {
    /// `BitDepth`: 8, 10 or 12.
    bit_depth: u8,
    /// `color_space` (§7.2).
    color_space: u8,
    /// `color_range`: 1 = full swing.
    color_range: bool,
    /// `subsampling_x`.
    subsampling_x: bool,
    /// `subsampling_y`.
    subsampling_y: bool,
}

impl ColorConfig {
    /// The colour VP9 infers for a 4:2:0 frame of this bit depth (§6.2):
    /// `CS_BT_601`, studio range, `subsampling_x = subsampling_y = 1`.
    pub const fn for_depth(bit_depth: u8) -> Self {
        Self::new(bit_depth, COLOR_SPACE_BT601, false, true, true)
    }

    pub(super) const fn new(
        bit_depth: u8,
        color_space: u8,
        color_range: bool,
        subsampling_x: bool,
        subsampling_y: bool,
    ) -> Self {
        Self {
            bit_depth,
            color_space,
            color_range,
            subsampling_x,
            subsampling_y,
        }
    }

    /// `BitDepth`.
    #[must_use]
    pub const fn bit_depth(&self) -> u8 {
        self.bit_depth
    }

    /// `color_space`.
    #[must_use]
    pub const fn color_space(&self) -> u8 {
        self.color_space
    }

    /// `color_range`: `true` for full swing.
    #[must_use]
    pub const fn color_range(&self) -> bool {
        self.color_range
    }

    /// `subsampling_x`.
    #[must_use]
    pub const fn subsampling_x(&self) -> bool {
        self.subsampling_x
    }

    /// `subsampling_y`.
    #[must_use]
    pub const fn subsampling_y(&self) -> bool {
        self.subsampling_y
    }
}

/// `frame_size()` facts (§6.2.3, §6.2.4).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSize {
    width: u32,
    height: u32,
    render_width: u32,
    render_height: u32,
}

impl FrameSize {
    /// `FrameWidth` and `FrameHeight`, from the explicit or inherited size.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            render_width: width,
            render_height: height,
        }
    }

    /// `FrameWidth`.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// `FrameHeight`.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// `renderWidth`.
    #[must_use]
    pub const fn render_width(&self) -> u32 {
        self.render_width
    }

    /// `renderHeight`.
    #[must_use]
    pub const fn render_height(&self) -> u32 {
        self.render_height
    }

    pub(super) fn set_render(&mut self, width: u32, height: u32) {
        self.render_width = width;
        self.render_height = height;
    }
}

/// `loop_filter_params()` facts (§6.2.8).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoopFilterParams {
    level: u8,
    sharpness: u8,
    delta_enabled: bool,
    delta_update: bool,
    ref_deltas: [i32; LOOP_FILTER_REFS],
    mode_deltas: [i32; LOOP_FILTER_MODES],
}

impl LoopFilterParams {
    pub(super) fn new(
        level: u8,
        sharpness: u8,
        delta_enabled: bool,
        delta_update: bool,
        ref_deltas: [i32; LOOP_FILTER_REFS],
        mode_deltas: [i32; LOOP_FILTER_MODES],
    ) -> Self {
        Self {
            level,
            sharpness,
            delta_enabled,
            delta_update,
            ref_deltas,
            mode_deltas,
        }
    }

    /// `loop_filter_level`.
    #[must_use]
    pub const fn level(&self) -> u8 {
        self.level
    }

    /// `loop_filter_sharpness`.
    #[must_use]
    pub const fn sharpness(&self) -> u8 {
        self.sharpness
    }

    /// `loop_filter_delta_enabled`.
    #[must_use]
    pub const fn delta_enabled(&self) -> bool {
        self.delta_enabled
    }

    /// `loop_filter_delta_update`.
    #[must_use]
    pub const fn delta_update(&self) -> bool {
        self.delta_update
    }

    /// `loop_filter_ref_deltas`.
    #[must_use]
    pub const fn ref_deltas(&self) -> [i32; LOOP_FILTER_REFS] {
        self.ref_deltas
    }

    /// `loop_filter_mode_deltas`.
    #[must_use]
    pub const fn mode_deltas(&self) -> [i32; LOOP_FILTER_MODES] {
        self.mode_deltas
    }
}

/// `quantization_params()` facts (§6.2.9, §6.2.10).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuantizationParams {
    base_q_idx: u8,
    delta_q_y_dc: i32,
    delta_q_uv_dc: i32,
    delta_q_uv_ac: i32,
}

impl QuantizationParams {
    pub(super) fn new(base_q_idx: u8, deltas: [i32; 3]) -> Self {
        Self {
            base_q_idx,
            delta_q_y_dc: deltas[0],
            delta_q_uv_dc: deltas[1],
            delta_q_uv_ac: deltas[2],
        }
    }

    /// `base_q_idx`.
    #[must_use]
    pub const fn base_q_idx(&self) -> u8 {
        self.base_q_idx
    }

    /// `delta_q_y_dc`.
    #[must_use]
    pub const fn delta_q_y_dc(&self) -> i32 {
        self.delta_q_y_dc
    }

    /// `delta_q_uv_dc`.
    #[must_use]
    pub const fn delta_q_uv_dc(&self) -> i32 {
        self.delta_q_uv_dc
    }

    /// `delta_q_uv_ac`.
    #[must_use]
    pub const fn delta_q_uv_ac(&self) -> i32 {
        self.delta_q_uv_ac
    }

    /// `Lossless` (§6.2.9).
    #[must_use]
    pub const fn lossless(&self) -> bool {
        self.base_q_idx == 0
            && self.delta_q_y_dc == 0
            && self.delta_q_uv_dc == 0
            && self.delta_q_uv_ac == 0
    }
}

/// `segmentation_params()` facts (§6.2.11).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentationParams {
    enabled: bool,
    update_map: bool,
    temporal_update: bool,
    update_data: bool,
    abs_or_delta_update: bool,
}

impl SegmentationParams {
    pub(super) fn new(
        enabled: bool,
        update_map: bool,
        temporal_update: bool,
        update_data: bool,
        abs_or_delta_update: bool,
    ) -> Self {
        Self {
            enabled,
            update_map,
            temporal_update,
            update_data,
            abs_or_delta_update,
        }
    }

    /// `segmentation_enabled`.
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    /// `segmentation_update_map`.
    #[must_use]
    pub const fn update_map(&self) -> bool {
        self.update_map
    }

    /// `segmentation_temporal_update`.
    #[must_use]
    pub const fn temporal_update(&self) -> bool {
        self.temporal_update
    }

    /// `segmentation_update_data`.
    #[must_use]
    pub const fn update_data(&self) -> bool {
        self.update_data
    }

    /// `segmentation_abs_or_delta_update`.
    #[must_use]
    pub const fn abs_or_delta_update(&self) -> bool {
        self.abs_or_delta_update
    }
}

/// `tile_info()` facts (§6.2.13, §6.2.14).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileInfo {
    columns_log2: u32,
    rows_log2: u32,
    mi_cols: u32,
    mi_rows: u32,
}

impl TileInfo {
    pub(super) fn new(columns_log2: u32, rows_log2: u32, mi_cols: u32, mi_rows: u32) -> Self {
        Self {
            columns_log2,
            rows_log2,
            mi_cols,
            mi_rows,
        }
    }

    /// `tile_cols_log2`.
    #[must_use]
    pub const fn columns_log2(&self) -> u32 {
        self.columns_log2
    }

    /// `tile_rows_log2`.
    #[must_use]
    pub const fn rows_log2(&self) -> u32 {
        self.rows_log2
    }

    /// Number of tile columns, `1 << tile_cols_log2`.
    #[must_use]
    pub const fn columns(&self) -> u32 {
        1 << self.columns_log2
    }

    /// Number of tile rows, `1 << tile_rows_log2`.
    #[must_use]
    pub const fn rows(&self) -> u32 {
        1 << self.rows_log2
    }

    /// `MiCols`.
    #[must_use]
    pub const fn mi_cols(&self) -> u32 {
        self.mi_cols
    }

    /// `MiRows`.
    #[must_use]
    pub const fn mi_rows(&self) -> u32 {
        self.mi_rows
    }
}

/// Facts that inter frames inherit from earlier frames (§7.2, §6.2.5).
///
/// The caller owns the state and updates it with [`Vp9StreamState::observe`]
/// after a successful header parse. Nothing is inferred when a slot is empty.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vp9StreamState {
    /// Per-slot colour configuration, for profile > 0 intra-only frames
    /// whose `color_config()` is omitted.
    colors: [Option<ColorConfig>; REF_SLOTS],
    /// Per-slot frame size, for `frame_size_with_refs()`.
    sizes: [Option<FrameSize>; REF_SLOTS],
}

impl Vp9StreamState {
    /// Record the facts a decoded frame writes into a reference slot.
    pub fn observe(&mut self, slot: usize, color: ColorConfig, size: FrameSize) -> Result<()> {
        if slot >= REF_SLOTS {
            return Err(invalid("ref_frame_idx", slot as u64, "0..=7"));
        }
        self.colors[slot] = Some(color);
        self.sizes[slot] = Some(size);
        Ok(())
    }

    /// Record only the frame size a reference slot carries. Colour stays
    /// unknown when the caller has no `vpcC` facts for it.
    pub fn observe_size(&mut self, slot: usize, size: FrameSize) -> Result<()> {
        if slot >= REF_SLOTS {
            return Err(invalid("ref_frame_idx", slot as u64, "0..=7"));
        }
        self.sizes[slot] = Some(size);
        Ok(())
    }

    /// Colour inherited from a reference slot.
    #[must_use]
    pub const fn slot_color(&self, slot: usize) -> Option<ColorConfig> {
        if slot >= REF_SLOTS {
            None
        } else {
            self.colors[slot]
        }
    }

    /// Frame size inherited from a reference slot.
    #[must_use]
    pub const fn slot_size(&self, slot: usize) -> Option<FrameSize> {
        if slot >= REF_SLOTS {
            None
        } else {
            self.sizes[slot]
        }
    }
}

/// The facts of `uncompressed_header()` (§6.2), with private fields.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vp9FrameHeader {
    frame_marker: u8,
    profile: u8,
    show_existing_frame: bool,
    frame_to_show_map_idx: Option<u8>,
    frame_type: Option<FrameType>,
    show_frame: bool,
    error_resilient_mode: Option<bool>,
    color_config: Option<ColorConfig>,
    frame_size: Option<FrameSize>,
    intra_only: Option<bool>,
    reset_frame_context: Option<u8>,
    refresh_frame_flags: Option<u8>,
    ref_frame_idx: Option<[u8; REF_CANDIDATES]>,
    ref_frame_sign_bias: Option<[bool; REF_CANDIDATES]>,
    allow_high_precision_mv: Option<bool>,
    interpolation_filter: Option<InterpolationFilter>,
    refresh_frame_context: Option<bool>,
    frame_parallel_decoding_mode: Option<bool>,
    frame_context_idx: Option<u8>,
    loop_filter_params: Option<LoopFilterParams>,
    quantization_params: Option<QuantizationParams>,
    segmentation_params: Option<SegmentationParams>,
    tile_info: Option<TileInfo>,
    header_size_in_bytes: u16,
    header_len: usize,
}

impl Vp9FrameHeader {
    /// `frame_marker`, `f(2)` (must be `0b10`).
    #[must_use]
    pub const fn frame_marker(&self) -> u8 {
        self.frame_marker
    }

    /// `Profile` (§6.2).
    #[must_use]
    pub const fn profile(&self) -> u8 {
        self.profile
    }

    /// `show_existing_frame`.
    #[must_use]
    pub const fn show_existing_frame(&self) -> bool {
        self.show_existing_frame
    }

    /// `frame_to_show_map_idx`, present only on a `show_existing_frame`.
    #[must_use]
    pub const fn frame_to_show_map_idx(&self) -> Option<u8> {
        self.frame_to_show_map_idx
    }

    /// `frame_type`; `None` on a `show_existing_frame`.
    #[must_use]
    pub const fn frame_type(&self) -> Option<FrameType> {
        self.frame_type
    }

    /// `show_frame`, `true` on a `show_existing_frame`.
    #[must_use]
    pub const fn show_frame(&self) -> bool {
        self.show_frame
    }

    /// `error_resilient_mode`; `None` on a `show_existing_frame`.
    #[must_use]
    pub const fn error_resilient_mode(&self) -> Option<bool> {
        self.error_resilient_mode
    }

    /// `color_config()`; `None` on a `show_existing_frame` or when the
    /// caller's state has no inherited colour.
    #[must_use]
    pub const fn color_config(&self) -> Option<ColorConfig> {
        self.color_config
    }

    /// `frame_size()`; `None` when no state was supplied for a reference.
    #[must_use]
    pub const fn frame_size(&self) -> Option<FrameSize> {
        self.frame_size
    }

    /// `intra_only`, read or inferred (§6.2).
    #[must_use]
    pub const fn intra_only(&self) -> Option<bool> {
        self.intra_only
    }

    /// `reset_frame_context`, read or inferred (§6.2).
    #[must_use]
    pub const fn reset_frame_context(&self) -> Option<u8> {
        self.reset_frame_context
    }

    /// `refresh_frame_flags` (§6.2).
    #[must_use]
    pub const fn refresh_frame_flags(&self) -> Option<u8> {
        self.refresh_frame_flags
    }

    /// `ref_frame_idx[0..2]` of an inter frame.
    #[must_use]
    pub const fn ref_frame_idx(&self) -> Option<[u8; REF_CANDIDATES]> {
        self.ref_frame_idx
    }

    /// `ref_frame_sign_bias[LAST_FRAME..LAST_FRAME+2]`.
    #[must_use]
    pub const fn ref_frame_sign_bias(&self) -> Option<[bool; REF_CANDIDATES]> {
        self.ref_frame_sign_bias
    }

    /// `allow_high_precision_mv` of an inter frame.
    #[must_use]
    pub const fn allow_high_precision_mv(&self) -> Option<bool> {
        self.allow_high_precision_mv
    }

    /// `interpolation_filter` of an inter frame.
    #[must_use]
    pub const fn interpolation_filter(&self) -> Option<InterpolationFilter> {
        self.interpolation_filter
    }

    /// `refresh_frame_context` (0 when error resilient).
    #[must_use]
    pub const fn refresh_frame_context(&self) -> Option<bool> {
        self.refresh_frame_context
    }

    /// `frame_parallel_decoding_mode` (1 when error resilient).
    #[must_use]
    pub const fn frame_parallel_decoding_mode(&self) -> Option<bool> {
        self.frame_parallel_decoding_mode
    }

    /// `frame_context_idx`, before the intra reset rule of §6.2.
    #[must_use]
    pub const fn frame_context_idx(&self) -> Option<u8> {
        self.frame_context_idx
    }

    /// `loop_filter_params()`.
    #[must_use]
    pub const fn loop_filter_params(&self) -> Option<LoopFilterParams> {
        self.loop_filter_params
    }

    /// `quantization_params()`.
    #[must_use]
    pub const fn quantization_params(&self) -> Option<QuantizationParams> {
        self.quantization_params
    }

    /// `segmentation_params()`.
    #[must_use]
    pub const fn segmentation_params(&self) -> Option<SegmentationParams> {
        self.segmentation_params
    }

    /// `tile_info()`.
    #[must_use]
    pub const fn tile_info(&self) -> Option<TileInfo> {
        self.tile_info
    }

    /// `header_size_in_bytes`, `f(16)`.
    #[must_use]
    pub const fn header_size_in_bytes(&self) -> u16 {
        self.header_size_in_bytes
    }

    /// Bytes of the uncompressed header, rounded up past `trailing_bits()`.
    ///
    /// This needs no state from earlier frames.
    #[must_use]
    pub const fn uncompressed_header_len(&self) -> usize {
        self.header_len
    }
}

/// Byte length of the uncompressed header at the start of `frame`, after
/// `trailing_bits()` (§6.1.1). Needs no state from earlier frames.
///
/// `state` supplies inherited colour and reference sizes; without it those
/// facts are `None`, but the length is still exact.
pub fn uncompressed_header_len(frame: &[u8], state: Option<&Vp9StreamState>) -> Result<usize> {
    Vp9FrameHeader::parse(frame, state, None).map(|header| header.header_len)
}

impl Vp9FrameHeader {
    /// Read `uncompressed_header()` (§6.2) from the start of `frame`.
    ///
    /// `state` supplies the facts an inter frame inherits; `limits` is the
    /// caller's bound on a frame's size, used to reject a header that claims
    /// more bytes than the caller admits. A malformed header is a typed
    /// error, never a guess.
    pub fn parse(
        frame: &[u8],
        state: Option<&Vp9StreamState>,
        limits: Option<&Vp9Limits>,
    ) -> Result<Self> {
        let mut reader = broadcast_core::bits::BitReader::new(frame);
        if let Some(limits) = limits
            && frame.len() > limits.max_sample_bytes()
        {
            return Err(invalid(
                "frame length",
                frame.len() as u64,
                "the caller's frame limit",
            ));
        }
        let mut header = Self {
            frame_marker: 0,
            profile: 0,
            show_existing_frame: false,
            frame_to_show_map_idx: None,
            frame_type: None,
            show_frame: false,
            error_resilient_mode: None,
            color_config: None,
            frame_size: None,
            intra_only: None,
            reset_frame_context: None,
            refresh_frame_flags: None,
            ref_frame_idx: None,
            ref_frame_sign_bias: None,
            allow_high_precision_mv: None,
            interpolation_filter: None,
            refresh_frame_context: None,
            frame_parallel_decoding_mode: None,
            frame_context_idx: None,
            loop_filter_params: None,
            quantization_params: None,
            segmentation_params: None,
            tile_info: None,
            header_size_in_bytes: 0,
            header_len: 0,
        };
        let marker = read_field(&mut reader, FLAG_PAIR_BITS, "frame_marker")?;
        if u64::from(marker) != FRAME_MARKER {
            return Err(invalid("frame_marker", u64::from(marker), "0b10"));
        }
        header.frame_marker = marker as u8;
        let low = read_field(&mut reader, 1, "profile_low_bit")?;
        let high = read_field(&mut reader, 1, "profile_high_bit")?;
        header.profile = ((high << 1) | low) as u8;
        if header.profile == LAST_CHROMA_PROFILE && read_flag(&mut reader, "reserved_zero")? {
            return Err(invalid("reserved_zero", 1, "0"));
        }
        header.show_existing_frame = read_flag(&mut reader, "show_existing_frame")?;
        if header.show_existing_frame {
            header.frame_to_show_map_idx =
                Some(read_field(&mut reader, FRAME_TO_SHOW_BITS, "frame_to_show_map_idx")? as u8);
            header.show_frame = true;
            header.refresh_frame_flags = Some(0);
            header.header_len = reader.bits_read().div_ceil(BITS_PER_BYTE);
            return Ok(header);
        }
        let frame_type = FrameType::from_wire(read_field(&mut reader, 1, "frame_type")?);
        header.frame_type = Some(frame_type);
        header.show_frame = read_flag(&mut reader, "show_frame")?;
        let error_resilient = read_flag(&mut reader, "error_resilient_mode")?;
        header.error_resilient_mode = Some(error_resilient);
        let (color, size) = if frame_type == FrameType::Key {
            read_sync_code(&mut reader)?;
            let color = read_color_config(&mut reader, header.profile, None)?;
            let mut size = read_frame_size(&mut reader)?;
            read_render_size(&mut reader, &mut size)?;
            header.refresh_frame_flags = Some(ALL_REF_SLOTS);
            header.intra_only = Some(true);
            (Some(color), Some(size))
        } else {
            read_inter_header(&mut reader, &mut header, state, error_resilient)?
        };
        header.color_config = color;
        header.frame_size = size;
        if !error_resilient {
            header.refresh_frame_context = Some(read_flag(&mut reader, "refresh_frame_context")?);
            header.frame_parallel_decoding_mode =
                Some(read_flag(&mut reader, "frame_parallel_decoding_mode")?);
        } else {
            header.refresh_frame_context = Some(false);
            header.frame_parallel_decoding_mode = Some(true);
        }
        header.frame_context_idx =
            Some(read_field(&mut reader, FLAG_PAIR_BITS, "frame_context_idx")? as u8);
        header.loop_filter_params = Some(read_loop_filter(&mut reader)?);
        header.quantization_params = Some(read_quantization(&mut reader)?);
        header.segmentation_params = Some(read_segmentation(&mut reader)?);
        let mi = size.map(|size| {
            (
                size.width().div_ceil(MI_BLOCK_SIZE),
                size.height().div_ceil(MI_BLOCK_SIZE),
            )
        });
        header.tile_info = Some(read_tile_info(&mut reader, mi)?);

        let declared = read_field(&mut reader, HEADER_SIZE_BITS, "header_size_in_bytes")?;
        header.header_size_in_bytes = declared as u16;
        while !reader.is_byte_aligned() {
            if read_flag(&mut reader, "trailing_bits")? {
                return Err(invalid("trailing_bits", 1, "0"));
            }
        }
        header.header_len = reader.bits_read().div_ceil(BITS_PER_BYTE);
        Ok(header)
    }
}

fn read_sync_code(reader: &mut broadcast_core::bits::BitReader<'_>) -> Result<()> {
    for (index, expected) in FRAME_SYNC_BYTES.iter().enumerate() {
        let byte = read_byte(reader, "frame_sync_code")?;
        if byte != *expected {
            return Err(invalid(
                "frame_sync_code",
                u64::from(byte),
                match index {
                    0 => "the first sync byte",
                    1 => "the second sync byte",
                    _ => "the third sync byte",
                },
            ));
        }
    }
    Ok(())
}

fn read_color_config(
    reader: &mut broadcast_core::bits::BitReader<'_>,
    profile: u8,
    inherited: Option<ColorConfig>,
) -> Result<ColorConfig> {
    if let Some(color) = inherited {
        return Ok(color);
    }
    let bit_depth = if profile >= FIRST_HIGH_DEPTH_PROFILE {
        if read_flag(reader, "ten_or_twelve_bit")? {
            DEPTH_EXTENDED
        } else {
            DEPTH_HIGH
        }
    } else {
        DEPTH_STANDARD
    };
    let color_space = read_field(reader, REF_INDEX_BITS, "color_space")? as u8;
    let rgb = color_space == COLOR_SPACE_RGB;
    let color_range = if rgb {
        true
    } else {
        read_flag(reader, "color_range")?
    };
    let (x, y) = if rgb {
        if profile % FIRST_HIGH_DEPTH_PROFILE == 1
            && profile <= LAST_CHROMA_PROFILE
            && read_flag(reader, "reserved_zero")?
        {
            return Err(invalid("reserved_zero", 1, "0"));
        }
        (false, false)
    } else if profile % FIRST_HIGH_DEPTH_PROFILE == 1 && profile <= LAST_CHROMA_PROFILE {
        let x = read_flag(reader, "subsampling_x")?;
        let y = read_flag(reader, "subsampling_y")?;
        if read_flag(reader, "reserved_zero")? {
            return Err(invalid("reserved_zero", 1, "0"));
        }
        (x, y)
    } else {
        (true, true)
    };
    Ok(ColorConfig::new(bit_depth, color_space, color_range, x, y))
}

fn read_frame_size(reader: &mut broadcast_core::bits::BitReader<'_>) -> Result<FrameSize> {
    let width = read_field(reader, SIZE_BITS, "frame_width_minus_1")?
        .checked_add(1)
        .ok_or_else(|| invalid("frame_width_minus_1", u64::from(u32::MAX), "a frame width"))?;
    let height = read_field(reader, SIZE_BITS, "frame_height_minus_1")?
        .checked_add(1)
        .ok_or_else(|| {
            invalid(
                "frame_height_minus_1",
                u64::from(u32::MAX),
                "a frame height",
            )
        })?;
    Ok(FrameSize::new(width, height))
}

fn read_render_size(
    reader: &mut broadcast_core::bits::BitReader<'_>,
    size: &mut FrameSize,
) -> Result<()> {
    if read_flag(reader, "render_and_frame_size_different")? {
        let width = read_field(reader, SIZE_BITS, "render_width_minus_1")?
            .checked_add(1)
            .ok_or_else(|| {
                invalid(
                    "render_width_minus_1",
                    u64::from(u32::MAX),
                    "a render width",
                )
            })?;
        let height = read_field(reader, SIZE_BITS, "render_height_minus_1")?
            .checked_add(1)
            .ok_or_else(|| {
                invalid(
                    "render_height_minus_1",
                    u64::from(u32::MAX),
                    "a render height",
                )
            })?;
        size.set_render(width, height);
    }
    Ok(())
}

fn read_inter_header(
    reader: &mut broadcast_core::bits::BitReader<'_>,
    header: &mut Vp9FrameHeader,
    state: Option<&Vp9StreamState>,
    error_resilient: bool,
) -> Result<(Option<ColorConfig>, Option<FrameSize>)> {
    let intra_only = if header.show_frame {
        false
    } else {
        read_flag(reader, "intra_only")?
    };
    header.intra_only = Some(intra_only);
    header.reset_frame_context = Some(if error_resilient {
        0
    } else {
        read_field(reader, FLAG_PAIR_BITS, "reset_frame_context")? as u8
    });
    if intra_only {
        read_sync_code(reader)?;
        let color = if header.profile > 0 {
            Some(read_color_config(reader, header.profile, None)?)
        } else {
            Some(ColorConfig::new(
                DEPTH_STANDARD,
                COLOR_SPACE_BT601,
                false,
                true,
                true,
            ))
        };
        header.refresh_frame_flags = Some(read_byte(reader, "refresh_frame_flags")?);
        let mut size = read_frame_size(reader)?;
        read_render_size(reader, &mut size)?;
        Ok((color, Some(size)))
    } else {
        header.refresh_frame_flags = Some(read_byte(reader, "refresh_frame_flags")?);
        let mut idx = [0u8; REF_CANDIDATES];
        let mut bias = [false; REF_CANDIDATES];
        for slot in 0..REF_CANDIDATES {
            idx[slot] = read_field(reader, REF_INDEX_BITS, "ref_frame_idx")? as u8;
            bias[slot] = read_flag(reader, "ref_frame_sign_bias")?;
        }
        header.ref_frame_idx = Some(idx);
        header.ref_frame_sign_bias = Some(bias);
        let mut found = None;
        let mut used_ref = false;
        for ref_index in &idx {
            if read_flag(reader, "found_ref")? {
                used_ref = true;
                found = state.and_then(|state| state.slot_size(usize::from(*ref_index)));
                break;
            }
        }
        let color = found.and_then(|size| {
            let _ = size;
            state.and_then(|state| state.slot_color(idx[0] as usize))
        });
        let mut dimensions = if used_ref {
            found
        } else {
            Some(read_frame_size(reader)?)
        };
        if let Some(dimensions) = dimensions.as_mut() {
            read_render_size(reader, dimensions)?;
        }
        header.allow_high_precision_mv = Some(read_flag(reader, "allow_high_precision_mv")?);
        let switchable = read_flag(reader, "is_filter_switchable")?;
        let filter = if switchable {
            INTERP_SWITCHABLE
        } else {
            INTERP_LITERAL_TO_TYPE
                [read_field(reader, INTERP_BITS, "raw_interpolation_filter")? as usize]
        };
        header.interpolation_filter = Some(InterpolationFilter::from_wire(u32::from(filter))?);
        Ok((color, dimensions))
    }
}

fn read_loop_filter(reader: &mut broadcast_core::bits::BitReader<'_>) -> Result<LoopFilterParams> {
    let level = read_field(reader, LOOP_FILTER_BITS, "loop_filter_level")? as u8;
    let sharpness = read_field(reader, REF_INDEX_BITS, "loop_filter_sharpness")? as u8;
    let enabled = read_flag(reader, "loop_filter_delta_enabled")?;
    let mut ref_deltas = [0i32; LOOP_FILTER_REFS];
    let mut mode_deltas = [0i32; LOOP_FILTER_MODES];
    let mut update = false;
    if enabled {
        update = read_flag(reader, "loop_filter_delta_update")?;
        if update {
            for delta in ref_deltas.iter_mut() {
                if read_flag(reader, "update_ref_delta")? {
                    *delta = read_signed(reader, LOOP_FILTER_BITS, "loop_filter_ref_deltas")?;
                }
            }
            for delta in mode_deltas.iter_mut() {
                if read_flag(reader, "update_mode_delta")? {
                    *delta = read_signed(reader, LOOP_FILTER_BITS, "loop_filter_mode_deltas")?;
                }
            }
        }
    }
    Ok(LoopFilterParams::new(
        level,
        sharpness,
        enabled,
        update,
        ref_deltas,
        mode_deltas,
    ))
}

fn read_quantization(
    reader: &mut broadcast_core::bits::BitReader<'_>,
) -> Result<QuantizationParams> {
    let base = read_byte(reader, "base_q_idx")?;
    let mut deltas = [0i32; DELTA_Q_COUNT];
    for delta in deltas.iter_mut() {
        if read_flag(reader, "delta_coded")? {
            *delta = read_signed(reader, DELTA_Q_BITS, "delta_q")?;
        }
    }
    Ok(QuantizationParams::new(base, deltas))
}

fn read_segmentation(
    reader: &mut broadcast_core::bits::BitReader<'_>,
) -> Result<SegmentationParams> {
    let enabled = read_flag(reader, "segmentation_enabled")?;
    let mut update_map = false;
    let mut temporal = false;
    let mut update_data = false;
    let mut abs_or_delta = false;
    if enabled {
        update_map = read_flag(reader, "segmentation_update_map")?;
        if update_map {
            for _ in 0..SEGMENTATION_TREE_PROBS {
                read_prob(reader)?;
            }
            temporal = read_flag(reader, "segmentation_temporal_update")?;
            for _ in 0..SEGMENTATION_PRED_PROBS {
                if temporal {
                    read_prob(reader)?;
                }
            }
        }
        update_data = read_flag(reader, "segmentation_update_data")?;
        if update_data {
            abs_or_delta = read_flag(reader, "segmentation_abs_or_delta_update")?;
            for _ in 0..MAX_SEGMENTS {
                for (level, &width) in SEGMENTATION_FEATURE_BITS.iter().enumerate() {
                    if read_flag(reader, "feature_enabled")? && width > 0 {
                        read_field(reader, width, "feature_value")?;
                        if SEGMENTATION_FEATURE_SIGNED[level] {
                            read_flag(reader, "feature_sign")?;
                        }
                    }
                }
            }
        }
    }
    Ok(SegmentationParams::new(
        enabled,
        update_map,
        temporal,
        update_data,
        abs_or_delta,
    ))
}

fn read_prob(reader: &mut broadcast_core::bits::BitReader<'_>) -> Result<()> {
    if read_flag(reader, "prob_coded")? {
        read_byte(reader, "prob")?;
    }
    Ok(())
}

fn read_tile_info(
    reader: &mut broadcast_core::bits::BitReader<'_>,
    mi: Option<(u32, u32)>,
) -> Result<TileInfo> {
    let (mi_cols, mi_rows) = mi.unwrap_or((0, 0));
    let sb64_cols = mi_cols.div_ceil(MI_BLOCK_SIZE);
    let mut min = 0u32;
    while (MAX_TILE_WIDTH_B64 << min) < u64::from(sb64_cols) {
        min += 1;
    }
    let mut max = 1u32;
    while (sb64_cols >> max) >= MIN_TILE_WIDTH_B64 {
        max += 1;
    }
    max = max.saturating_sub(1);
    let mut columns = min;
    while columns < max {
        if read_flag(reader, "increment_tile_cols_log2")? {
            columns += 1;
        } else {
            break;
        }
    }
    let mut rows = 0u32;
    if read_flag(reader, "tile_rows_log2")? {
        rows = 1 + u32::from(read_flag(reader, "increment_tile_rows_log2")?);
    }
    Ok(TileInfo::new(columns, rows, mi_cols, mi_rows))
}
