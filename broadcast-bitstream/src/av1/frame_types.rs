/// `frame_type` (§6.8.2, `f(2)`).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameType {
    /// 0: `KEY_FRAME`.
    Key,
    /// 1: `INTER_FRAME`.
    Inter,
    /// 2: `INTRA_ONLY_FRAME`.
    IntraOnly,
    /// 3: `SWITCH_FRAME`.
    Switch,
}

impl FrameType {
    /// The spec token for this frame type.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Key => "KEY_FRAME",
            Self::Inter => "INTER_FRAME",
            Self::IntraOnly => "INTRA_ONLY_FRAME",
            Self::Switch => "SWITCH_FRAME",
        }
    }

    /// The wire `frame_type` value.
    pub fn code(&self) -> u8 {
        match self {
            Self::Key => 0,
            Self::Inter => 1,
            Self::IntraOnly => 2,
            Self::Switch => 3,
        }
    }

    /// Build a frame type from its two-bit wire value.
    pub fn from_wire(code: u8) -> Self {
        match code {
            0 => Self::Key,
            1 => Self::Inter,
            2 => Self::IntraOnly,
            _ => Self::Switch,
        }
    }

    pub(super) fn is_intra(self) -> bool {
        matches!(self, Self::Key | Self::IntraOnly)
    }
}

broadcast_core::impl_spec_display!(FrameType);

/// `NUM_REF_FRAMES` (§3).
pub(super) const NUM_REF_FRAMES: usize = 8;
/// `REFS_PER_FRAME` (§3).
pub(super) const REFS_PER_FRAME: usize = 7;
/// `TOTAL_REFS_PER_FRAME` (§3).
pub(super) const TOTAL_REFS_PER_FRAME: usize = 8;
/// `PRIMARY_REF_NONE` (§3).
pub(super) const PRIMARY_REF_NONE: u8 = 7;
/// `allFrames = (1 << NUM_REF_FRAMES) - 1` (§5.9.2).
pub(super) const ALL_FRAMES: u8 = u8::MAX;
/// `MAX_SEGMENTS` (§3).
pub(super) const MAX_SEGMENTS: usize = 8;
/// `SEG_LVL_MAX` (§3).
pub(super) const SEG_LVL_MAX: usize = 8;
/// `SEG_LVL_ALT_Q` (§3).
pub(super) const SEG_LVL_ALT_Q: usize = 0;
/// `MAX_LOOP_FILTER` (§3).
const MAX_LOOP_FILTER: i32 = 63;
/// Largest quantizer index, the upper bound of `get_qindex` (§7.12.2).
pub(super) const QINDEX_RANGE_TOP: i32 = 255;
/// `Segmentation_Feature_Bits` (§5.9.14).
pub(super) const SEGMENTATION_FEATURE_BITS: [u32; SEG_LVL_MAX] = [8, 6, 6, 6, 6, 3, 0, 0];
/// `Segmentation_Feature_Signed` (§5.9.14).
pub(super) const SEGMENTATION_FEATURE_SIGNED: [bool; SEG_LVL_MAX] =
    [true, true, true, true, true, false, false, false];
/// `Segmentation_Feature_Max` (§5.9.14).
pub(super) const SEGMENTATION_FEATURE_MAX: [i32; SEG_LVL_MAX] = [
    QINDEX_RANGE_TOP,
    MAX_LOOP_FILTER,
    MAX_LOOP_FILTER,
    MAX_LOOP_FILTER,
    MAX_LOOP_FILTER,
    7,
    0,
    0,
];
/// `MAX_TILE_WIDTH` (§3).
pub(super) const MAX_TILE_WIDTH: u32 = 4096;
/// `MAX_TILE_AREA` (§3).
pub(super) const MAX_TILE_AREA: u32 = 4096 * 2304;
/// `MAX_TILE_COLS` (§3).
pub(super) const MAX_TILE_COLS: u32 = 64;
/// `MAX_TILE_ROWS` (§3).
pub(super) const MAX_TILE_ROWS: u32 = 64;
/// `SUPERRES_NUM` (§3).
pub(super) const SUPERRES_NUM: u32 = 8;
/// `SUPERRES_DENOM_MIN` (§3).
pub(super) const SUPERRES_DENOM_MIN: u32 = 9;
/// `SUPERRES_DENOM_BITS` (§3).
pub(super) const SUPERRES_DENOM_BITS: u32 = 3;
/// `WARPEDMODEL_PREC_BITS` (§3).
pub(super) const WARPEDMODEL_PREC_BITS: u32 = 16;
/// `GM_ABS_ALPHA_BITS` (§3).
pub(super) const GM_ABS_ALPHA_BITS: u32 = 12;
/// `GM_ALPHA_PREC_BITS` (§3).
pub(super) const GM_ALPHA_PREC_BITS: u32 = 15;
/// `GM_ABS_TRANS_ONLY_BITS` (§3).
pub(super) const GM_ABS_TRANS_ONLY_BITS: u32 = 9;
/// `GM_TRANS_ONLY_PREC_BITS` (§3).
pub(super) const GM_TRANS_ONLY_PREC_BITS: u32 = 3;
/// `GM_ABS_TRANS_BITS` (§3).
pub(super) const GM_ABS_TRANS_BITS: u32 = 12;
/// `GM_TRANS_PREC_BITS` (§3).
pub(super) const GM_TRANS_PREC_BITS: u32 = 6;
/// Entries of one `gm_params[ref]` row (§5.9.24).
pub(super) const GM_PARAM_COUNT: usize = 6;
/// `gm_params` entries per matrix row; `idx % 3 == 2` is a diagonal entry (§5.9.25).
pub(super) const GM_ROW_LENGTH: usize = 3;
/// Column of the diagonal entry within a `gm_params` row (§5.9.25).
pub(super) const GM_DIAGONAL_COLUMN: usize = 2;
/// The translation entries are `gm_params[ref][0..2]` (§5.9.25).
pub(super) const GM_TRANSLATION_ENTRIES: usize = 2;
/// `gm_params` index pairs read for `ROTZOOM` and above, then `AFFINE` (§5.9.24).
pub(super) const GM_ROTZOOM_ENTRIES: [usize; 2] = [2, 3];
/// `gm_params` indices read only for `AFFINE` (§5.9.24).
pub(super) const GM_AFFINE_ENTRIES: [usize; 2] = [4, 5];
/// `GmType` `TRANSLATION` (§3).
pub(super) const GM_TRANSLATION: u8 = 1;
/// `GmType` `ROTZOOM` (§3).
pub(super) const GM_ROTZOOM: u8 = 2;
/// `GmType` `AFFINE` (§3).
pub(super) const GM_AFFINE: u8 = 3;
/// `k` of `decode_subexp` (§5.9.28).
pub(super) const SUBEXP_K: u32 = 3;
/// `numSyms <= mk + 3 * a` ends a `decode_subexp` (§5.9.28).
pub(super) const SUBEXP_FINAL_SPAN: u32 = 3;
/// `loop_filter_ref_deltas` after `setup_past_independence` (§6.8.2) and the
/// lossless/intrabc branch of `loop_filter_params` (§5.9.11), in
/// `INTRA_FRAME..ALTREF_FRAME` order.
const LOOP_FILTER_DEFAULT_REF_DELTAS: [i8; TOTAL_REFS_PER_FRAME] = [1, 0, 0, 0, -1, 0, -1, -1];
/// Entries of `loop_filter_mode_deltas` (§5.9.11).
pub(super) const LOOP_FILTER_MODE_DELTAS: usize = 2;
/// Width of `frame_type` (§5.9.2).
pub(super) const FRAME_TYPE_BITS: u32 = 2;
/// Width of `frame_to_show_map_idx`, `primary_ref_frame`, `ref_frame_idx`,
/// `last_frame_idx`, `gold_frame_idx` and `film_grain_params_ref_idx` (§5.9.2).
pub(super) const REF_INDEX_BITS: u32 = 3;
/// Width of `refresh_frame_flags` (§5.9.2).
pub(super) const REFRESH_FLAGS_BITS: u32 = 8;
/// Width of `render_width_minus_1` / `render_height_minus_1` (§5.9.6).
pub(super) const RENDER_SIZE_BITS: u32 = 16;
/// Width of `interpolation_filter` (§5.9.10).
pub(super) const INTERPOLATION_FILTER_BITS: u32 = 2;
/// Width of `base_q_idx` (§5.9.12).
pub(super) const BASE_Q_IDX_BITS: u32 = 8;
/// Width of `qm_y`, `qm_u`, `qm_v` (§5.9.12).
pub(super) const QM_LEVEL_BITS: u32 = 4;
/// Width of `delta_q` and of the loop filter deltas, `su(1+6)` (§5.9.11, §5.9.13).
pub(super) const SIGNED_DELTA_BITS: u32 = 7;
/// Width of `delta_q_res` and `delta_lf_res` (§5.9.17, §5.9.18).
pub(super) const DELTA_RES_BITS: u32 = 2;
/// Width of `loop_filter_level[i]` (§5.9.11).
pub(super) const LOOP_FILTER_LEVEL_BITS: u32 = 6;
/// Width of `loop_filter_sharpness` (§5.9.11).
pub(super) const LOOP_FILTER_SHARPNESS_BITS: u32 = 3;
/// Width of `cdef_damping_minus_3` and `cdef_bits` (§5.9.19).
pub(super) const CDEF_PARAM_BITS: u32 = 2;
/// Width of `cdef_*_pri_strength` (§5.9.19).
pub(super) const CDEF_PRI_STRENGTH_BITS: u32 = 4;
/// Width of `cdef_*_sec_strength` (§5.9.19).
pub(super) const CDEF_SEC_STRENGTH_BITS: u32 = 2;
/// Width of `lr_type` (§5.9.20).
pub(super) const LR_TYPE_BITS: u32 = 2;
/// Width of `tile_size_bytes_minus_1` (§5.9.15).
pub(super) const TILE_SIZE_BYTES_BITS: u32 = 2;
/// `MiCols = 2 * ((FrameWidth + 7) >> 3)` (§5.9.9): frames align to 8 samples.
const MI_ALIGN_LOG2: u32 = 3;
/// `sbShift` with 128x128 superblocks (§5.9.15).
pub(super) const SB128_MI_SHIFT: u32 = 5;
/// `sbShift` with 64x64 superblocks (§5.9.15).
pub(super) const SB64_MI_SHIFT: u32 = 4;
/// `sbSize = sbShift + 2`: an MI unit is 4 samples (§5.9.15).
pub(super) const MI_SIZE_LOG2: u32 = 2;
/// Shift of `operating_point_idc` spatial bits: `spatial_id + 8` (§5.9.2).
pub(super) const OPERATING_POINT_SPATIAL_SHIFT: u32 = 8;
/// Width of `grain_seed` (§5.9.30).
pub(super) const GRAIN_SEED_BITS: u32 = 16;
/// Width of `num_y_points`, `num_cb_points`, `num_cr_points` (§5.9.30).
pub(super) const GRAIN_POINT_COUNT_BITS: u32 = 4;
/// Width of one `point_*_value` plus `point_*_scaling` pair (§5.9.30).
pub(super) const GRAIN_POINT_BITS: usize = 16;
/// Width of `grain_scaling_minus_8`, `ar_coeff_lag`, `ar_coeff_shift_minus_6`
/// and `grain_scale_shift` (§5.9.30).
pub(super) const GRAIN_PARAM_BITS: u32 = 2;
/// Width of one `ar_coeffs_*_plus_128` (§5.9.30).
pub(super) const GRAIN_COEFF_BITS: usize = 8;
/// Width of `cb_mult` + `cb_luma_mult` + `cb_offset` (and the `cr_` trio) (§5.9.30).
pub(super) const GRAIN_CHROMA_MULT_BITS: usize = 25;

/// The frame size facts of §5.9.5 to §5.9.8.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSize {
    /// `FrameWidth`, after superres downscaling (§5.9.8).
    pub(super) frame_width: u32,
    /// `FrameHeight` (§5.9.5).
    pub(super) frame_height: u32,
    /// `UpscaledWidth` (§5.9.8).
    pub(super) upscaled_width: u32,
    /// `RenderWidth` (§5.9.6).
    pub(super) render_width: u32,
    /// `RenderHeight` (§5.9.6).
    pub(super) render_height: u32,
}

impl FrameSize {
    /// `FrameWidth`, after superres downscaling (§5.9.8).
    #[must_use]
    pub const fn frame_width(&self) -> u32 {
        self.frame_width
    }
    /// `FrameHeight` (§5.9.5).
    #[must_use]
    pub const fn frame_height(&self) -> u32 {
        self.frame_height
    }
    /// `UpscaledWidth` (§5.9.8).
    #[must_use]
    pub const fn upscaled_width(&self) -> u32 {
        self.upscaled_width
    }
    /// `RenderWidth` (§5.9.6).
    #[must_use]
    pub const fn render_width(&self) -> u32 {
        self.render_width
    }
    /// `RenderHeight` (§5.9.6).
    #[must_use]
    pub const fn render_height(&self) -> u32 {
        self.render_height
    }
    /// `MiCols` (§5.9.9).
    #[must_use]
    pub const fn mi_cols(&self) -> u32 {
        mi_units(self.frame_width)
    }
    /// `MiRows` (§5.9.9).
    #[must_use]
    pub const fn mi_rows(&self) -> u32 {
        mi_units(self.frame_height)
    }
}

const fn mi_units(samples: u32) -> u32 {
    (samples.saturating_add((1 << MI_ALIGN_LOG2) - 1) >> MI_ALIGN_LOG2) << 1
}

/// The loop filter deltas a reference slot saves (§7.20
/// `save_loop_filter_params`); an entry is `None` when the frame that wrote it
/// inherited a value the caller's state did not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LoopFilterDeltas {
    pub(super) ref_deltas: [Option<i8>; TOTAL_REFS_PER_FRAME],
    pub(super) mode_deltas: [Option<i8>; LOOP_FILTER_MODE_DELTAS],
}

impl LoopFilterDeltas {
    pub(super) const UNKNOWN: Self = Self {
        ref_deltas: [None; TOTAL_REFS_PER_FRAME],
        mode_deltas: [None; LOOP_FILTER_MODE_DELTAS],
    };

    pub(super) fn defaults() -> Self {
        Self {
            ref_deltas: LOOP_FILTER_DEFAULT_REF_DELTAS.map(Some),
            mode_deltas: [Some(0); LOOP_FILTER_MODE_DELTAS],
        }
    }
}

/// `FeatureEnabled` / `FeatureData` (§5.9.14), saved per slot by §7.20.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SegmentationFeatures {
    pub(super) enabled: [[bool; SEG_LVL_MAX]; MAX_SEGMENTS],
    pub(super) data: [[i32; SEG_LVL_MAX]; MAX_SEGMENTS],
}

impl SegmentationFeatures {
    pub(super) const CLEARED: Self = Self {
        enabled: [[false; SEG_LVL_MAX]; MAX_SEGMENTS],
        data: [[0; SEG_LVL_MAX]; MAX_SEGMENTS],
    };
}

pub(super) type GmParams = [i32; GM_PARAM_COUNT];

pub(super) fn default_gm_params() -> GmParams {
    let mut params = [0; GM_PARAM_COUNT];
    for (index, value) in params.iter_mut().enumerate() {
        if index % GM_ROW_LENGTH == GM_DIAGONAL_COLUMN {
            *value = 1 << WARPEDMODEL_PREC_BITS;
        }
    }
    params
}

/// One reference slot as the §7.20 reference frame update process saves it.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefSlot {
    /// `RefValid[i]` (§6.8.3).
    pub(super) valid: bool,
    /// `RefFrameId[i]`.
    pub(super) frame_id: u32,
    /// `RefFrameType[i]`.
    pub(super) frame_type: FrameType,
    /// `RefOrderHint[i]`.
    pub(super) order_hint: u32,
    /// `RefUpscaledWidth`, `RefFrameWidth`, `RefFrameHeight`,
    /// `RefRenderWidth`, `RefRenderHeight`.
    pub(super) size: Option<FrameSize>,
    /// `SavedOrderHints[i][LAST_FRAME..]`.
    pub(super) saved_order_hints: [Option<u32>; REFS_PER_FRAME],
    /// `SavedGmParams[i][LAST_FRAME..]`.
    pub(super) gm_params: [Option<GmParams>; REFS_PER_FRAME],
    /// `save_loop_filter_params(i)`.
    pub(super) loop_filter: LoopFilterDeltas,
    /// `save_segmentation_params(i)`.
    pub(super) segmentation: Option<SegmentationFeatures>,
}

impl RefSlot {
    /// `RefValid[i]` (§6.8.3).
    #[must_use]
    pub const fn valid(&self) -> bool {
        self.valid
    }
    /// `RefFrameId[i]` (0 without frame id numbers).
    #[must_use]
    pub const fn frame_id(&self) -> u32 {
        self.frame_id
    }
    /// `RefFrameType[i]`.
    #[must_use]
    pub const fn frame_type(&self) -> FrameType {
        self.frame_type
    }
    /// `RefOrderHint[i]`.
    #[must_use]
    pub const fn order_hint(&self) -> u32 {
        self.order_hint
    }
    /// The saved frame, upscaled and render sizes, when known.
    #[must_use]
    pub const fn size(&self) -> Option<FrameSize> {
        self.size
    }
    /// `SavedOrderHints[i][LAST_FRAME + j]` for `j = 0..REFS_PER_FRAME`.
    #[must_use]
    pub const fn saved_order_hints(&self) -> [Option<u32>; REFS_PER_FRAME] {
        self.saved_order_hints
    }
    /// `SavedGmParams[i][LAST_FRAME + j]` for `j = 0..REFS_PER_FRAME`.
    #[must_use]
    pub const fn gm_params(&self) -> [Option<[i32; GM_PARAM_COUNT]>; REFS_PER_FRAME] {
        self.gm_params
    }
}

/// Reference-frame state a frame header needs (§7.20, §7.21). The caller owns
/// it and threads it through consecutive frame headers of one coded video
/// sequence; a slot the caller has not seen written is `None`, and a fact that
/// needs it is reported as `None`, never guessed.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecoderState {
    /// The eight reference slots.
    pub(super) slots: [Option<RefSlot>; NUM_REF_FRAMES],
    /// `OrderHints[LAST_FRAME..]` of the last frame (§5.9.2), saved into the
    /// slots it refreshes.
    pub(super) order_hints: [Option<u32>; REFS_PER_FRAME],
}

impl Default for DecoderState {
    fn default() -> Self {
        Self::new()
    }
}

impl DecoderState {
    /// No reference slot is known yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slots: [None; NUM_REF_FRAMES],
            order_hints: [None; REFS_PER_FRAME],
        }
    }

    /// The reference slot `index` (`0..8`), when its writer was seen.
    #[must_use]
    pub fn slot(&self, index: usize) -> Option<RefSlot> {
        self.slots.get(index).copied().flatten()
    }

    pub(super) fn forget(&mut self) {
        *self = Self::new();
    }
}
