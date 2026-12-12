use super::*;

impl ObuExtension {
    /// Accessor for the `temporal_id` field.
    #[must_use]
    pub const fn temporal_id(&self) -> u8 {
        self.temporal_id
    }
    /// Accessor for the `spatial_id` field.
    #[must_use]
    pub const fn spatial_id(&self) -> u8 {
        self.spatial_id
    }
    /// Accessor for the `reserved` field.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }
}

impl ObuHeader {
    /// Accessor for the `forbidden_bit` field.
    #[must_use]
    pub const fn forbidden_bit(&self) -> u8 {
        self.forbidden_bit
    }
    /// Accessor for the `obu_type` field.
    #[must_use]
    pub const fn obu_type(&self) -> ObuType {
        self.obu_type
    }
    /// Accessor for the `extension_flag` field.
    #[must_use]
    pub const fn extension_flag(&self) -> bool {
        self.extension_flag
    }
    /// Accessor for the `has_size_field` field.
    #[must_use]
    pub const fn has_size_field(&self) -> bool {
        self.has_size_field
    }
    /// Accessor for the `reserved_bit` field.
    #[must_use]
    pub const fn reserved_bit(&self) -> u8 {
        self.reserved_bit
    }
    /// Accessor for the `extension` field.
    #[must_use]
    pub const fn extension(&self) -> Option<ObuExtension> {
        self.extension
    }
}

impl TimingInfo {
    /// Accessor for the `num_units_in_display_tick` field.
    #[must_use]
    pub const fn num_units_in_display_tick(&self) -> u32 {
        self.num_units_in_display_tick
    }
    /// Accessor for the `time_scale` field.
    #[must_use]
    pub const fn time_scale(&self) -> u32 {
        self.time_scale
    }
    /// Accessor for the `equal_picture_interval` field.
    #[must_use]
    pub const fn equal_picture_interval(&self) -> bool {
        self.equal_picture_interval
    }
    /// Accessor for the `num_ticks_per_picture_minus_1` field.
    #[must_use]
    pub const fn num_ticks_per_picture_minus_1(&self) -> Option<u32> {
        self.num_ticks_per_picture_minus_1
    }
}

impl OperatingPoint {
    /// Accessor for the `idc` field.
    #[must_use]
    pub const fn idc(&self) -> u16 {
        self.idc
    }
    /// Accessor for the `level_idx` field.
    #[must_use]
    pub const fn level_idx(&self) -> u8 {
        self.level_idx
    }
    /// Accessor for the `tier` field.
    #[must_use]
    pub const fn tier(&self) -> u8 {
        self.tier
    }
    /// `decoder_model_present_for_this_op[i]`.
    #[must_use]
    pub const fn decoder_model_present(&self) -> bool {
        self.decoder_model_present
    }
    /// Accessor for the `initial_display_delay_minus_1` field.
    #[must_use]
    pub const fn initial_display_delay_minus_1(&self) -> Option<u8> {
        self.initial_display_delay_minus_1
    }
}

impl ColorConfig {
    /// Accessor for the `bit_depth` field.
    #[must_use]
    pub const fn bit_depth(&self) -> u8 {
        self.bit_depth
    }
    /// Accessor for the `mono_chrome` field.
    #[must_use]
    pub const fn mono_chrome(&self) -> bool {
        self.mono_chrome
    }
    /// Accessor for the `color_primaries` field.
    #[must_use]
    pub const fn color_primaries(&self) -> ColourPrimaries {
        self.color_primaries
    }
    /// Accessor for the `transfer_characteristics` field.
    #[must_use]
    pub const fn transfer_characteristics(&self) -> TransferCharacteristics {
        self.transfer_characteristics
    }
    /// Accessor for the `matrix_coefficients` field.
    #[must_use]
    pub const fn matrix_coefficients(&self) -> MatrixCoefficients {
        self.matrix_coefficients
    }
    /// Accessor for the `color_range` field.
    #[must_use]
    pub const fn color_range(&self) -> u8 {
        self.color_range
    }
    /// Accessor for the `subsampling_x` field.
    #[must_use]
    pub const fn subsampling_x(&self) -> u8 {
        self.subsampling_x
    }
    /// Accessor for the `subsampling_y` field.
    #[must_use]
    pub const fn subsampling_y(&self) -> u8 {
        self.subsampling_y
    }
    /// Accessor for the `chroma_sample_position` field.
    #[must_use]
    pub const fn chroma_sample_position(&self) -> Option<u8> {
        self.chroma_sample_position
    }
    /// Accessor for the `separate_uv_delta_q` field.
    #[must_use]
    pub const fn separate_uv_delta_q(&self) -> bool {
        self.separate_uv_delta_q
    }
}

impl SequenceHeader {
    /// Accessor for the `seq_profile` field.
    #[must_use]
    pub const fn seq_profile(&self) -> u8 {
        self.seq_profile
    }
    /// Accessor for the `still_picture` field.
    #[must_use]
    pub const fn still_picture(&self) -> bool {
        self.still_picture
    }
    /// Accessor for the `reduced_still_picture_header` field.
    #[must_use]
    pub const fn reduced_still_picture_header(&self) -> bool {
        self.reduced_still_picture_header
    }
    /// Accessor for the `timing_info` field.
    #[must_use]
    pub const fn timing_info(&self) -> Option<TimingInfo> {
        self.timing_info
    }
    /// Accessor for the `decoder_model` field.
    #[must_use]
    pub const fn decoder_model(&self) -> Option<DecoderModelInfo> {
        self.decoder_model
    }
    /// Accessor for the `operating_points` field.
    #[must_use]
    pub fn operating_points(&self) -> &[OperatingPoint] {
        &self.operating_points
    }
    /// Accessor for the `max_frame_width` field.
    #[must_use]
    pub const fn max_frame_width(&self) -> u32 {
        self.max_frame_width
    }
    /// Accessor for the `max_frame_height` field.
    #[must_use]
    pub const fn max_frame_height(&self) -> u32 {
        self.max_frame_height
    }
    /// Accessor for the `color_config` field.
    #[must_use]
    pub const fn color_config(&self) -> ColorConfig {
        self.color_config
    }
    /// Accessor for the `film_grain_params_present` field.
    #[must_use]
    pub const fn film_grain_params_present(&self) -> bool {
        self.film_grain_params_present
    }
    /// Accessor for the `frame_id_numbers_present` field.
    #[must_use]
    pub const fn frame_id_numbers_present(&self) -> bool {
        self.frame_id_numbers_present
    }
    /// Accessor for the `use_128x128_superblock` field.
    #[must_use]
    pub const fn use_128x128_superblock(&self) -> bool {
        self.use_128x128_superblock
    }
    /// Accessor for the `order_hint_bits` field.
    #[must_use]
    pub const fn order_hint_bits(&self) -> u32 {
        self.order_hint_bits
    }
    /// Accessor for the `enable_ref_frame_mvs` field.
    #[must_use]
    pub const fn enable_ref_frame_mvs(&self) -> bool {
        self.enable_ref_frame_mvs
    }
    /// Accessor for the `enable_warped_motion` field.
    #[must_use]
    pub const fn enable_warped_motion(&self) -> bool {
        self.enable_warped_motion
    }
    /// Accessor for the `enable_cdef` field.
    #[must_use]
    pub const fn enable_cdef(&self) -> bool {
        self.enable_cdef
    }
    /// Accessor for the `enable_restoration` field.
    #[must_use]
    pub const fn enable_restoration(&self) -> bool {
        self.enable_restoration
    }
    /// Accessor for the `decoder_model_info_present` field.
    #[must_use]
    pub const fn decoder_model_info_present(&self) -> bool {
        self.decoder_model_info_present
    }
    /// Accessor for the `equal_picture_interval` field.
    #[must_use]
    pub const fn equal_picture_interval(&self) -> bool {
        self.equal_picture_interval
    }
    /// Accessor for the `buffer_removal_time_length_minus_1` field.
    #[must_use]
    pub const fn buffer_removal_time_length_minus_1(&self) -> u8 {
        self.buffer_removal_time_length_minus_1
    }
    /// Accessor for the `frame_id_bits` field.
    #[must_use]
    pub const fn frame_id_bits(&self) -> u32 {
        self.frame_id_bits
    }
    /// Accessor for the `enable_intra_edge_filter` field.
    #[must_use]
    pub const fn enable_intra_edge_filter(&self) -> bool {
        self.enable_intra_edge_filter
    }
    /// Accessor for the `enable_superres` field.
    #[must_use]
    pub const fn enable_superres(&self) -> bool {
        self.enable_superres
    }
}

impl DecoderModelInfo {
    /// Accessor for the `buffer_delay_length_minus_1` field.
    #[must_use]
    pub const fn buffer_delay_length_minus_1(&self) -> u8 {
        self.buffer_delay_length_minus_1
    }
    /// Accessor for the `num_units_in_decoding_tick` field.
    #[must_use]
    pub const fn num_units_in_decoding_tick(&self) -> u32 {
        self.num_units_in_decoding_tick
    }
    /// Accessor for the `buffer_removal_time_length_minus_1` field.
    #[must_use]
    pub const fn buffer_removal_time_length_minus_1(&self) -> u8 {
        self.buffer_removal_time_length_minus_1
    }
    /// Accessor for the `frame_presentation_time_length_minus_1` field.
    #[must_use]
    pub const fn frame_presentation_time_length_minus_1(&self) -> u8 {
        self.frame_presentation_time_length_minus_1
    }
}

impl<'a> Obu<'a> {
    /// Accessor for the `header` field.
    #[must_use]
    pub const fn header(&self) -> ObuHeader {
        self.header
    }
    /// Accessor for the `obu_size` field.
    #[must_use]
    pub const fn obu_size(&self) -> usize {
        self.obu_size
    }
    /// Accessor for the `payload` field.
    #[must_use]
    pub const fn payload(&self) -> &'a [u8] {
        self.payload
    }
    /// Byte offset of this OBU's first header byte within the walked slice.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }
    /// Byte offset of the payload's first byte within the walked slice:
    /// add it to a payload-relative offset such as [`TileSpan::offset`] to
    /// address the walked bytes.
    #[must_use]
    pub const fn payload_offset(&self) -> usize {
        self.payload_offset
    }
    /// Accessor for the `temporal_unit` field.
    #[must_use]
    pub const fn temporal_unit(&self) -> usize {
        self.temporal_unit
    }
    /// Accessor for the `frame_unit` field.
    #[must_use]
    pub const fn frame_unit(&self) -> usize {
        self.frame_unit
    }
}

impl Av1Limits {
    /// Accessor for the `max_obus` field.
    #[must_use]
    pub const fn max_obus(&self) -> usize {
        self.max_obus
    }
    /// Accessor for the `max_obu_bytes` field.
    #[must_use]
    pub const fn max_obu_bytes(&self) -> usize {
        self.max_obu_bytes
    }
    /// Accessor for the `max_operating_points` field.
    #[must_use]
    pub const fn max_operating_points(&self) -> usize {
        self.max_operating_points
    }
    /// Accessor for the `max_tiles` field.
    #[must_use]
    pub const fn max_tiles(&self) -> usize {
        self.max_tiles
    }
    /// Accessor for the `max_temporal_units` field.
    #[must_use]
    pub const fn max_temporal_units(&self) -> usize {
        self.max_temporal_units
    }
}

impl SequenceHeader {
    /// `seq_force_screen_content_tools` (§5.5.1).
    #[must_use]
    pub const fn force_screen_content_tools(&self) -> u8 {
        self.force_screen_content_tools
    }

    /// `delta_frame_id_length_minus_2` (§5.5.1).
    #[must_use]
    pub const fn delta_frame_id_length_minus_2(&self) -> u8 {
        self.delta_frame_id_length_minus_2
    }

    /// `frame_width_bits_minus_1 + 1` (§5.5.1).
    #[must_use]
    pub const fn frame_width_bits(&self) -> u32 {
        self.frame_width_bits
    }

    /// `frame_height_bits_minus_1 + 1` (§5.5.1).
    #[must_use]
    pub const fn frame_height_bits(&self) -> u32 {
        self.frame_height_bits
    }

    /// `seq_force_integer_mv` (§5.5.1).
    #[must_use]
    pub const fn force_integer_mv(&self) -> u8 {
        self.force_integer_mv
    }
}
