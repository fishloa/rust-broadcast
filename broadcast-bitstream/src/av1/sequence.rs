use super::*;

/// `timing_info()` (§5.5.3).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingInfo {
    /// `num_units_in_display_tick`, `f(32)`.
    pub(super) num_units_in_display_tick: u32,
    /// `time_scale`, `f(32)`.
    pub(super) time_scale: u32,
    /// `equal_picture_interval`, `f(1)`.
    pub(super) equal_picture_interval: bool,
    /// `num_ticks_per_picture_minus_1`, `uvlc()`.
    pub(super) num_ticks_per_picture_minus_1: Option<u32>,
}

/// One operating point of §5.5.1.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperatingPoint {
    /// `operating_point_idc[i]`, `f(12)`.
    pub(super) idc: u16,
    /// `seq_level_idx[i]`, `f(5)`.
    pub(super) level_idx: u8,
    /// `seq_tier[i]`, `f(1)` when `seq_level_idx > 7`.
    pub(super) tier: u8,
    /// `decoder_model_present_for_this_op[i]`, `f(1)`.
    pub(super) decoder_model_present: bool,
    /// `initial_display_delay_minus_1[i]`, `f(4)` when present.
    pub(super) initial_display_delay_minus_1: Option<u8>,
}

/// The `color_config()` of §5.5.2, with the H.273 code points kept typed.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorConfig {
    /// Coded `BitDepth` (8, 10 or 12).
    pub(super) bit_depth: u8,
    /// `mono_chrome` (§5.5.2).
    pub(super) mono_chrome: bool,
    /// `color_primaries`, `f(8)` (§5.5.2).
    pub(super) color_primaries: ColourPrimaries,
    /// `transfer_characteristics`, `f(8)` (§5.5.2).
    pub(super) transfer_characteristics: TransferCharacteristics,
    /// `matrix_coefficients`, `f(8)` (§5.5.2).
    pub(super) matrix_coefficients: MatrixCoefficients,
    /// `color_range`, `f(1)` or inferred (§5.5.2).
    pub(super) color_range: u8,
    /// `subsampling_x` (§5.5.2).
    pub(super) subsampling_x: u8,
    /// `subsampling_y` (§5.5.2).
    pub(super) subsampling_y: u8,
    /// `chroma_sample_position`, `f(2)` when present (§5.5.2).
    pub(super) chroma_sample_position: Option<u8>,
    /// `separate_uv_delta_q`, `f(1)` (§5.5.2).
    pub(super) separate_uv_delta_q: bool,
}

/// A `sequence_header_obu()` (§5.5.1) payload.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SequenceHeader {
    /// `seq_profile`, `f(3)` (§5.5.1).
    pub(super) seq_profile: u8,
    /// `still_picture`, `f(1)` (§5.5.1).
    pub(super) still_picture: bool,
    /// `reduced_still_picture_header`, `f(1)` (§5.5.1).
    pub(super) reduced_still_picture_header: bool,
    /// `timing_info()` (§5.5.3), present when `timing_info_present_flag`.
    pub(super) timing_info: Option<TimingInfo>,
    /// `decoder_model_info()` (§5.5.4).
    pub(super) decoder_model: Option<DecoderModelInfo>,
    /// `operating_points_cnt_minus_1` operating points (§5.5.1).
    pub(super) operating_points: Vec<OperatingPoint>,
    /// `max_frame_width_minus_1 + 1` (§5.5.1).
    pub(super) max_frame_width: u32,
    /// `max_frame_height_minus_1 + 1` (§5.5.1).
    pub(super) max_frame_height: u32,
    /// `color_config()` (§5.5.2).
    pub(super) color_config: ColorConfig,
    /// `film_grain_params_present`, `f(1)` (§5.5.1).
    pub(super) film_grain_params_present: bool,
    /// `frame_id_numbers_present_flag` (§5.5.1), needed by frame headers.
    pub(super) frame_id_numbers_present: bool,
    /// `use_128x128_superblock`, `f(1)` (§5.5.1).
    pub(super) use_128x128_superblock: bool,
    /// `enable_order_hint` / `OrderHintBits` (§5.5.1).
    pub(super) order_hint_bits: u32,
    /// `enable_ref_frame_mvs`, needed by frame headers (§5.5.1).
    pub(super) enable_ref_frame_mvs: bool,
    /// `enable_warped_motion`, needed by frame headers (§5.5.1).
    pub(super) enable_warped_motion: bool,
    /// `enable_cdef` (§5.5.1).
    pub(super) enable_cdef: bool,
    /// `enable_restoration` (§5.5.1).
    pub(super) enable_restoration: bool,
    /// `decoder_model_info_present_flag` (§5.5.1).
    pub(super) decoder_model_info_present: bool,
    /// `equal_picture_interval` (§5.5.3).
    pub(super) equal_picture_interval: bool,
    /// `buffer_removal_time_length_minus_1` (§5.5.4).
    pub(super) buffer_removal_time_length_minus_1: u8,
    /// Number of bits in `current_frame_id`, `idLen` (§5.9.2).
    pub(super) frame_id_bits: u32,
    /// `delta_frame_id_length_minus_2` (§5.5.1).
    pub(super) delta_frame_id_length_minus_2: u8,
    /// `frame_width_bits_minus_1 + 1` (§5.5.1).
    pub(super) frame_width_bits: u32,
    /// `frame_height_bits_minus_1 + 1` (§5.5.1).
    pub(super) frame_height_bits: u32,
    /// `enable_intra_edge_filter` (§5.5.1).
    pub(super) enable_intra_edge_filter: bool,
    /// `enable_superres` (§5.5.1).
    pub(super) enable_superres: bool,
    /// `seq_force_screen_content_tools` (§5.5.1); 2 selects the per-frame flag.
    pub(super) force_screen_content_tools: u8,
    /// `seq_force_integer_mv` (§5.5.1); 2 selects the per-frame flag.
    pub(super) force_integer_mv: u8,
}

/// `decoder_model_info()` (§5.5.4).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecoderModelInfo {
    /// `buffer_delay_length_minus_1`, `f(5)`.
    pub(super) buffer_delay_length_minus_1: u8,
    /// `num_units_in_decoding_tick`, `f(32)`.
    pub(super) num_units_in_decoding_tick: u32,
    /// `buffer_removal_time_length_minus_1`, `f(5)`.
    pub(super) buffer_removal_time_length_minus_1: u8,
    /// `frame_presentation_time_length_minus_1`, `f(5)`.
    pub(super) frame_presentation_time_length_minus_1: u8,
}

/// Width of `seq_profile` (§5.5.1).
const SEQ_PROFILE_BITS: u32 = 3;
/// Width of `operating_points_cnt_minus_1`, `seq_level_idx`, `seq_tier` and
/// `initial_display_delay_minus_1` (§5.5.1).
const OPERATING_POINT_BITS: u32 = 5;
/// Width of `operating_point_idc` (§5.5.1).
const OPERATING_POINT_IDC_BITS: u32 = 12;
/// Width of `frame_width_bits_minus_1` / `frame_height_bits_minus_1` (§5.5.1).
const FRAME_SIZE_BITS: u32 = 4;
/// First `seq_level_idx` that carries a `seq_tier` bit (§5.5.1).
const TIER_LEVEL_MIN: u8 = 8;
/// `seq_profile` that carries `twelve_bit` (§5.5.2).
const PROFILE_PROFESSIONAL: u8 = 2;
/// `seq_profile` whose chroma is 4:4:4 (§5.5.2).
const PROFILE_HIGH: u8 = 1;
/// `colour_primaries` value `CP_BT_709` (§5.5.2).
const CP_BT_709: u8 = 1;
/// `transfer_characteristics` value `TC_SRGB` (§5.5.2).
const TC_SRGB: u8 = 13;
/// `matrix_coefficients` value `MC_IDENTITY` (§5.5.2).
const MC_IDENTITY: u8 = 0;
/// `ColorConfig::color_range` full-range value (§5.5.2).
const COLOR_RANGE_FULL: u8 = 1;
/// `uvlc()` escape value `(1 << 32) - 1` (§4.10.3).
const UVLC_ESCAPE: u32 = u32::MAX;

fn read_uvlc(reader: &mut BitReader<'_>) -> Result<u32> {
    let mut leading_zeros = 0u32;
    loop {
        let done = reader
            .read_bool("uvlc done")
            .map_err(BitError::into_error::<Error>)?;
        if done {
            break;
        }
        leading_zeros += 1;
    }
    if leading_zeros >= u32::BITS {
        return Ok(UVLC_ESCAPE);
    }
    let low = reader
        .read_bits(leading_zeros, "uvlc value")
        .map_err(BitError::into_error::<Error>)?;
    let base = (1u64 << leading_zeros) - 1;
    let value = base.saturating_add(low).min(u64::from(UVLC_ESCAPE));
    Ok(value as u32)
}

fn read_timing_and_decoder_model(
    reader: &mut BitReader,
) -> Result<(Option<TimingInfo>, Option<DecoderModelInfo>, bool)> {
    let mut timing_info = None;
    let mut decoder_model = None;
    let mut equal_picture_interval = false;
    let timing_present = read_flag(reader, "timing_info_present_flag")?;
    let mut decoder_model_present = false;
    if timing_present {
        let num_units_in_display_tick =
            read_field(reader, u32::BITS, "num_units_in_display_tick")? as u32;
        let time_scale = read_field(reader, u32::BITS, "time_scale")? as u32;
        equal_picture_interval = read_flag(reader, "equal_picture_interval")?;
        let num_ticks_per_picture_minus_1 = if equal_picture_interval {
            Some(read_uvlc(reader)?)
        } else {
            None
        };
        timing_info = Some(TimingInfo {
            num_units_in_display_tick,
            time_scale,
            equal_picture_interval,
            num_ticks_per_picture_minus_1,
        });
        decoder_model_present = read_flag(reader, "decoder_model_info_present_flag")?;
    }
    if decoder_model_present {
        decoder_model = Some(DecoderModelInfo {
            buffer_delay_length_minus_1: read_field(
                reader,
                OPERATING_POINT_BITS,
                "buffer_delay_length_minus_1",
            )? as u8,
            num_units_in_decoding_tick: read_field(reader, u32::BITS, "num_units_in_decoding_tick")?
                as u32,
            buffer_removal_time_length_minus_1: read_field(
                reader,
                OPERATING_POINT_BITS,
                "buffer_removal_time_length_minus_1",
            )? as u8,
            frame_presentation_time_length_minus_1: read_field(
                reader,
                OPERATING_POINT_BITS,
                "frame_presentation_time_length_minus_1",
            )? as u8,
        });
    }
    Ok((timing_info, decoder_model, equal_picture_interval))
}

fn read_operating_points(
    reader: &mut BitReader,
    max_operating_points: usize,
    decoder_model: &Option<DecoderModelInfo>,
) -> Result<Vec<OperatingPoint>> {
    let mut points = Vec::new();
    let initial_delay_present = read_flag(reader, "initial_display_delay_present_flag")?;
    let count_minus_1 =
        read_field(reader, OPERATING_POINT_BITS, "operating_points_cnt_minus_1")? as usize;
    if count_minus_1 >= max_operating_points {
        return Err(Error::InvalidInput(
            "operating_points_cnt_minus_1 exceeds caller limit",
        ));
    }
    for _ in 0..=count_minus_1 {
        let idc = read_field(reader, OPERATING_POINT_IDC_BITS, "operating_point_idc")? as u16;
        let level_idx = read_field(reader, OPERATING_POINT_BITS, "seq_level_idx")? as u8;
        let tier = if level_idx > TIER_LEVEL_MIN - 1 {
            read_field(reader, 1, "seq_tier")? as u8
        } else {
            0
        };
        let mut decoder_model_present = false;
        if decoder_model.is_some() {
            decoder_model_present = read_flag(reader, "decoder_model_present_for_this_op")?;
            if decoder_model_present {
                let n = decoder_model
                    .as_ref()
                    .ok_or(Error::InvalidInput("missing decoder model"))?
                    .buffer_delay_length_minus_1
                    .saturating_add(1);
                skip_field(
                    reader,
                    n.saturating_mul(OPERATING_PARAM_DELAYS).saturating_add(1) as usize,
                    "operating_parameters_info",
                )?;
            }
        }
        let initial_display_delay_minus_1 = if initial_delay_present
            && read_flag(reader, "initial_display_delay_present_for_this_op")?
        {
            Some(read_field(
                reader,
                OPERATING_POINT_BITS - 1,
                "initial_display_delay_minus_1",
            )? as u8)
        } else {
            None
        };
        points.push(OperatingPoint {
            idc,
            level_idx,
            tier,
            decoder_model_present,
            initial_display_delay_minus_1,
        });
    }
    Ok(points)
}

fn read_frame_size_and_id_fields(
    reader: &mut BitReader,
    reduced: bool,
) -> Result<(u32, u32, u32, u32, bool, u32, u8)> {
    let width_bits = read_field(reader, FRAME_SIZE_BITS, "frame_width_bits_minus_1")? as u32 + 1;
    let height_bits = read_field(reader, FRAME_SIZE_BITS, "frame_height_bits_minus_1")? as u32 + 1;
    let max_frame_width = read_field(reader, width_bits, "max_frame_width_minus_1")? as u32 + 1;
    let max_frame_height = read_field(reader, height_bits, "max_frame_height_minus_1")? as u32 + 1;
    let frame_id_numbers_present = if reduced {
        false
    } else {
        read_flag(reader, "frame_id_numbers_present_flag")?
    };
    let (mut id_bits, mut delta_frame_id_length_minus_2) = (0u32, 0u8);
    if frame_id_numbers_present {
        let delta = read_field(
            reader,
            DELTA_FRAME_ID_LENGTH_BITS,
            "delta_frame_id_length_minus_2",
        )?;
        let additional = read_field(
            reader,
            SMALL_LENGTH_BITS,
            "additional_frame_id_length_minus_1",
        )?;
        delta_frame_id_length_minus_2 = delta as u8;
        id_bits = delta + additional + FRAME_ID_LENGTH_EXTRA;
    }
    Ok((
        width_bits,
        height_bits,
        max_frame_width,
        max_frame_height,
        frame_id_numbers_present,
        id_bits,
        delta_frame_id_length_minus_2,
    ))
}

struct ToolFlags {
    use_128x128_superblock: bool,
    enable_intra_edge_filter: bool,
    order_hint_bits: u32,
    enable_ref_frame_mvs: bool,
    enable_warped_motion: bool,
    enable_superres: bool,
    enable_cdef: bool,
    enable_restoration: bool,
    force_tools: u8,
    force_integer_mv: u8,
}

fn read_tool_flags(reader: &mut BitReader, reduced: bool) -> Result<ToolFlags> {
    let use_128x128_superblock = read_flag(reader, "use_128x128_superblock")?;
    skip_field(reader, 1, "enable_filter_intra")?;
    let enable_intra_edge_filter = read_flag(reader, "enable_intra_edge_filter")?;
    let (mut order_hint_bits, mut enable_ref_frame_mvs, mut enable_warped_motion) =
        (0, false, false);
    let (mut force_tools, mut force_integer_mv) = (SELECT_TOOLS, SELECT_TOOLS);
    if !reduced {
        skip_field(
            reader,
            COMPOUND_TOOL_FLAGS,
            "enable_interintra_compound and enable_masked_compound",
        )?;
        enable_warped_motion = read_flag(reader, "enable_warped_motion")?;
        skip_field(reader, 1, "enable_dual_filter")?;
        let order_hint = read_flag(reader, "enable_order_hint")?;
        if order_hint {
            skip_field(reader, 1, "enable_jnt_comp")?;
            enable_ref_frame_mvs = read_flag(reader, "enable_ref_frame_mvs")?;
        }
        let choose_tools = read_flag(reader, "seq_choose_screen_content_tools")?;
        force_tools = if choose_tools {
            SELECT_TOOLS
        } else {
            read_field(reader, 1, "seq_force_screen_content_tools")? as u8
        };
        force_integer_mv = SELECT_TOOLS;
        if force_tools > 0 {
            let choose_mv = read_flag(reader, "seq_choose_integer_mv")?;
            if !choose_mv {
                force_integer_mv = read_field(reader, 1, "seq_force_integer_mv")? as u8;
            }
        }
        if order_hint {
            order_hint_bits =
                read_field(reader, SMALL_LENGTH_BITS, "order_hint_bits_minus_1")? as u32 + 1;
        }
    }
    let enable_superres = read_flag(reader, "enable_superres")?;
    let enable_cdef = read_flag(reader, "enable_cdef")?;
    let enable_restoration = read_flag(reader, "enable_restoration")?;
    Ok(ToolFlags {
        use_128x128_superblock,
        enable_intra_edge_filter,
        order_hint_bits,
        enable_ref_frame_mvs,
        enable_warped_motion,
        enable_superres,
        enable_cdef,
        enable_restoration,
        force_tools,
        force_integer_mv,
    })
}

/// The largest `operating_points_cnt_minus_1 + 1` the 5-bit field can state
/// (§5.5.1): `operating_points_cnt_minus_1` is `f(5)`.
const OPERATING_POINTS_SPEC_MAX: usize = 1 << OPERATING_POINT_BITS;

/// The `color_config()` of the first `OBU_SEQUENCE_HEADER` in a low-overhead
/// AV1 bitstream (`obu_has_size_field = 1`, §5.2): an AV1 sample or the
/// `configOBUs` of an `av1C` record. `None` when the stream has no sequence
/// header; a malformed OBU ends the walk and is recorded in `findings`.
///
/// The sequence header is parsed with the field's own ceiling
/// (`operating_points_cnt_minus_1` is `f(5)`, §5.5.1), so no caller limits
/// apply.
pub fn sequence_colour_config(bytes: &[u8], findings: &mut Findings) -> Option<ColorConfig> {
    let payload = sequence_header_obu(bytes, findings)?;
    let mut reader = BitReader::new(payload);
    let seq_profile = read_field(&mut reader, SEQ_PROFILE_BITS, "seq_profile").ok()? as u8;
    let _still_picture = read_flag(&mut reader, "still_picture").ok()?;
    let reduced = read_flag(&mut reader, "reduced_still_picture_header").ok()?;
    let decoder_model = if reduced {
        None
    } else {
        read_timing_and_decoder_model(&mut reader).ok()?.1
    };
    if reduced {
        let _level = read_field(&mut reader, OPERATING_POINT_BITS, "seq_level_idx").ok()?;
    } else {
        read_operating_points(&mut reader, OPERATING_POINTS_SPEC_MAX, &decoder_model).ok()?;
    }
    let _ = read_frame_size_and_id_fields(&mut reader, reduced).ok()?;
    let _ = read_tool_flags(&mut reader, reduced).ok()?;
    parse_color_config(&mut reader, seq_profile).ok()
}

/// The payload of the first `OBU_SEQUENCE_HEADER` of a low-overhead AV1
/// bitstream (`obu_has_size_field = 1`, §5.2). A malformed OBU ends the walk
/// and is recorded in `findings`.
fn sequence_header_obu<'a>(bytes: &'a [u8], findings: &mut Findings) -> Option<&'a [u8]> {
    let mut at = 0usize;
    while at < bytes.len() {
        let start = at;
        let Ok(header) = ObuHeader::parse(&bytes[at..]) else {
            findings.push(ParseFinding::obu(start));
            return None;
        };
        at += header.serialized_len();
        if !header.has_size_field {
            findings.push(ParseFinding::obu(start));
            return None;
        }
        let Ok((size, _, after_size)) = read_leb128(bytes, at) else {
            findings.push(ParseFinding::obu(start));
            return None;
        };
        let end = after_size.saturating_add(size as usize);
        if end > bytes.len() {
            findings.push(ParseFinding::obu(start));
            return None;
        }
        if header.obu_type == ObuType::SequenceHeader {
            return Some(&bytes[after_size..end]);
        }
        at = end;
    }
    None
}

impl SequenceHeader {
    /// Parse a `sequence_header_obu()` payload (§5.5.1) bounded by `limits`.
    pub fn parse(bytes: &[u8], limits: &Av1Limits) -> Result<Self> {
        let mut reader = BitReader::new(bytes);
        let seq_profile = read_field(&mut reader, SEQ_PROFILE_BITS, "seq_profile")? as u8;
        let still_picture = read_flag(&mut reader, "still_picture")?;
        let reduced = read_flag(&mut reader, "reduced_still_picture_header")?;
        let (timing_info, decoder_model, equal_picture_interval) = if reduced {
            (None, None, false)
        } else {
            read_timing_and_decoder_model(&mut reader)?
        };
        let mut operating_points = Vec::new();
        if reduced {
            let level = read_field(&mut reader, OPERATING_POINT_BITS, "seq_level_idx")? as u8;
            operating_points.push(OperatingPoint {
                idc: 0,
                level_idx: level,
                tier: 0,
                decoder_model_present: false,
                initial_display_delay_minus_1: None,
            });
        } else {
            operating_points =
                read_operating_points(&mut reader, limits.max_operating_points, &decoder_model)?;
        }
        let (
            width_bits,
            height_bits,
            max_frame_width,
            max_frame_height,
            frame_id_numbers_present,
            id_bits,
            delta_frame_id_length_minus_2,
        ) = read_frame_size_and_id_fields(&mut reader, reduced)?;
        let flags = read_tool_flags(&mut reader, reduced)?;
        let color_config = parse_color_config(&mut reader, seq_profile)?;
        let film_grain_params_present = read_flag(&mut reader, "film_grain_params_present")?;
        Ok(Self {
            seq_profile,
            still_picture,
            reduced_still_picture_header: reduced,
            timing_info,
            decoder_model,
            operating_points,
            max_frame_width,
            max_frame_height,
            color_config,
            film_grain_params_present,
            frame_id_numbers_present,
            use_128x128_superblock: flags.use_128x128_superblock,
            order_hint_bits: flags.order_hint_bits,
            enable_ref_frame_mvs: flags.enable_ref_frame_mvs,
            enable_warped_motion: flags.enable_warped_motion,
            enable_cdef: flags.enable_cdef,
            enable_restoration: flags.enable_restoration,
            decoder_model_info_present: decoder_model.is_some(),
            equal_picture_interval,
            buffer_removal_time_length_minus_1: decoder_model
                .map(|model| model.buffer_removal_time_length_minus_1)
                .unwrap_or(0),
            frame_id_bits: id_bits,
            delta_frame_id_length_minus_2,
            frame_width_bits: width_bits,
            frame_height_bits: height_bits,
            enable_intra_edge_filter: flags.enable_intra_edge_filter,
            enable_superres: flags.enable_superres,
            force_screen_content_tools: flags.force_tools,
            force_integer_mv: flags.force_integer_mv,
        })
    }
}

fn parse_color_config(reader: &mut BitReader<'_>, seq_profile: u8) -> Result<ColorConfig> {
    let high_bitdepth = read_flag(&mut *reader, "high_bitdepth")?;
    let bit_depth = if seq_profile == PROFILE_PROFESSIONAL && high_bitdepth {
        let twelve_bit = read_flag(&mut *reader, "twelve_bit")?;
        if twelve_bit {
            DEPTH_EXTENDED
        } else {
            DEPTH_HIGH
        }
    } else if seq_profile <= PROFILE_PROFESSIONAL {
        if high_bitdepth {
            DEPTH_HIGH
        } else {
            DEPTH_STANDARD
        }
    } else {
        return Err(Error::Unsupported("seq_profile above 2"));
    };
    let mono_chrome = if seq_profile == PROFILE_HIGH {
        false
    } else {
        read_flag(&mut *reader, "mono_chrome")?
    };
    let description_present = read_flag(&mut *reader, "color_description_present_flag")?;
    let (color_primaries, transfer_characteristics, matrix_coefficients) = if description_present {
        let primaries = read_field(&mut *reader, COLOR_CODE_BITS, "color_primaries")? as u8;
        let transfer = read_field(&mut *reader, COLOR_CODE_BITS, "transfer_characteristics")? as u8;
        let matrix = read_field(&mut *reader, COLOR_CODE_BITS, "matrix_coefficients")? as u8;
        (
            ColourPrimaries::from_wire(primaries),
            TransferCharacteristics::from_wire(transfer),
            MatrixCoefficients::from_wire(matrix),
        )
    } else {
        (
            ColourPrimaries::from_wire(UNSPECIFIED_CODE),
            TransferCharacteristics::from_wire(UNSPECIFIED_CODE),
            MatrixCoefficients::from_wire(UNSPECIFIED_CODE),
        )
    };
    if mono_chrome {
        let color_range = read_field(&mut *reader, 1, "color_range")? as u8;
        return Ok(ColorConfig {
            bit_depth,
            mono_chrome,
            color_primaries,
            transfer_characteristics,
            matrix_coefficients,
            color_range,
            subsampling_x: 1,
            subsampling_y: 1,
            chroma_sample_position: None,
            separate_uv_delta_q: false,
        });
    }
    let identity = color_primaries.code() == CP_BT_709
        && transfer_characteristics.code() == TC_SRGB
        && matrix_coefficients.code() == MC_IDENTITY;
    let color_range = if identity {
        COLOR_RANGE_FULL
    } else {
        read_field(&mut *reader, 1, "color_range")? as u8
    };
    let (subsampling_x, subsampling_y) = if identity {
        (0, 0)
    } else if seq_profile == 0 {
        (1, 1)
    } else if seq_profile == PROFILE_HIGH {
        (0, 0)
    } else if bit_depth == DEPTH_EXTENDED {
        let x = read_field(&mut *reader, 1, "subsampling_x")? as u8;
        let y = if x == 1 {
            read_field(&mut *reader, 1, "subsampling_y")? as u8
        } else {
            0
        };
        (x, y)
    } else {
        (1, 0)
    };
    let chroma_sample_position = if subsampling_x == 1 && subsampling_y == 1 && !identity {
        Some(read_field(&mut *reader, CHROMA_POSITION_BITS, "chroma_sample_position")? as u8)
    } else {
        None
    };
    let separate_uv_delta_q = reader.read_bool("separate_uv_delta_q").map_err(|_| {
        Error::from(InvalidValue::new(
            "color_config bit position",
            reader.bits_read() as u64,
            "enough bits for separate_uv_delta_q",
        ))
    })?;
    Ok(ColorConfig {
        bit_depth,
        mono_chrome,
        color_primaries,
        transfer_characteristics,
        matrix_coefficients,
        color_range,
        subsampling_x,
        subsampling_y,
        chroma_sample_position,
        separate_uv_delta_q,
    })
}
