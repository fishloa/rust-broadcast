use super::*;

/// Constrained Extents Grid property (`cexg`) — ISO/IEC 23008-12:2025
/// Amd 1 6.5.41.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ConstrainedExtentsGridProperty {
    flags: u32,
    rows_minus_one: u16,
    columns_minus_one: u16,
    image_tile_width: u32,
    image_tile_height: u32,
    extent_config: Vec<u8>,
}

impl ConstrainedExtentsGridProperty {
    /// A grid of `rows` by `columns` tiles of `image_tile_width` x
    /// `image_tile_height` pixels.
    #[must_use]
    pub const fn new(
        rows_minus_one: u16,
        columns_minus_one: u16,
        image_tile_width: u32,
        image_tile_height: u32,
    ) -> Self {
        Self {
            flags: 0,
            rows_minus_one,
            columns_minus_one,
            image_tile_width,
            image_tile_height,
            extent_config: Vec::new(),
        }
    }

    /// Signal 32-bit tile dimensions (`field_length_flag`).
    #[must_use]
    pub const fn with_large_fields(mut self) -> Self {
        self.flags |= CEXG_FIELD_LENGTH;
        self
    }

    /// Carry the per-extent decoder configuration record verbatim.
    #[must_use]
    pub fn with_extent_config(mut self, extent_config: Vec<u8>) -> Self {
        self.flags |= CEXG_TILE_CONFIG_INFO_PRESENT;
        self.extent_config = extent_config;
        self
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `rows_minus_one`.
    #[must_use]
    pub const fn rows_minus_one(&self) -> u16 {
        self.rows_minus_one
    }

    /// `columns_minus_one`.
    #[must_use]
    pub const fn columns_minus_one(&self) -> u16 {
        self.columns_minus_one
    }

    /// `image_tile_width`.
    #[must_use]
    pub const fn image_tile_width(&self) -> u32 {
        self.image_tile_width
    }

    /// `image_tile_height`.
    #[must_use]
    pub const fn image_tile_height(&self) -> u32 {
        self.image_tile_height
    }

    /// The `ExtentDecoderConfigurationRecord` bytes, coding-format specific and
    /// not interpreted by this crate.
    #[must_use]
    pub fn extent_config(&self) -> &[u8] {
        &self.extent_config
    }

    fn field_len(&self) -> usize {
        if self.flags & CEXG_FIELD_LENGTH != 0 {
            U32_LEN
        } else {
            U16_LEN
        }
    }
}

impl<'a> Parse<'a> for ConstrainedExtentsGridProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = full_body(
            bytes,
            &CEXG,
            FULLBOX_EXTRA_SIZE + CEXG_GRID_FIELDS * U16_LEN,
            "cexg",
        )?;
        expect_version_zero(body, "cexg version")?;
        let flags = full_flags(body)?;
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let rows_minus_one = Reader::at(body, cursor).u16("cexg rows_minus_one")?;
        cursor += U16_LEN;
        let columns_minus_one = Reader::at(body, cursor).u16("cexg columns_minus_one")?;
        cursor += U16_LEN;
        let width = if flags & CEXG_FIELD_LENGTH != 0 {
            U32_LEN
        } else {
            U16_LEN
        };
        let image_tile_width = read_unsigned(body, cursor, width, "cexg image_tile_width")?;
        cursor += width;
        let image_tile_height = read_unsigned(body, cursor, width, "cexg image_tile_height")?;
        cursor += width;
        let extent_config = if flags & CEXG_TILE_CONFIG_INFO_PRESENT != 0 {
            body.get(cursor..)
                .ok_or(Error::InvalidInput("cexg extent config"))?
                .to_vec()
        } else {
            if cursor != body.len() {
                return Err(Error::InvalidInput("cexg trailing bytes"));
            }
            Vec::new()
        };
        Ok(Self {
            flags,
            rows_minus_one,
            columns_minus_one,
            image_tile_width,
            image_tile_height,
            extent_config,
        })
    }
}

impl Serialize for ConstrainedExtentsGridProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + CEXG_GRID_FIELDS * U16_LEN
                + CEXG_GRID_FIELDS * self.field_len()
                + self.extent_config.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let width = self.field_len();
        let body_len =
            CEXG_GRID_FIELDS * U16_LEN + CEXG_GRID_FIELDS * width + self.extent_config.len();
        let mut cursor = begin_fullbox(buf, &CEXG, 0, self.flags, body_len)?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.rows_minus_one.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.columns_minus_one.to_be_bytes());
        cursor += U16_LEN;
        for value in [self.image_tile_width, self.image_tile_height] {
            write_unsigned(buf, cursor, value, width)?;
            cursor += width;
        }
        need_out(
            buf,
            cursor + self.extent_config.len(),
            "ConstrainedExtentsGridProperty",
        )?;
        let end = cursor + self.extent_config.len();
        buf[cursor..end].copy_from_slice(&self.extent_config);
        cursor = end;
        Ok(cursor)
    }
}

/// Read a 16- or 32-bit unsigned field.
pub(super) fn read_unsigned(
    body: &[u8],
    offset: usize,
    width: usize,
    what: &'static str,
) -> Result<u32> {
    if width == U32_LEN {
        Ok(Reader::at(body, offset).u32(what)?)
    } else {
        Ok(u32::from(Reader::at(body, offset).u16(what)?))
    }
}

/// Write a 16- or 32-bit unsigned field.
pub(super) fn write_unsigned(
    buf: &mut [u8],
    offset: usize,
    value: u32,
    width: usize,
) -> Result<()> {
    if width == U32_LEN {
        need_out(buf, offset + U32_LEN, "write_unsigned")?;
        buf[offset..offset + U32_LEN].copy_from_slice(&value.to_be_bytes());
    } else {
        let narrowed = u16::try_from(value).map_err(|_| Error::InvalidInput("cexg tile size"))?;
        need_out(buf, offset + U16_LEN, "write_unsigned")?;
        buf[offset..offset + U16_LEN].copy_from_slice(&narrowed.to_be_bytes());
    }
    Ok(())
}

/// Disparity Adjustment property (`dadj`) — ISO/IEC 23008-12:2025 Amd 1
/// 6.5.42.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DisparityAdjustmentProperty {
    disparity_adjustment: i32,
}

impl DisparityAdjustmentProperty {
    /// A disparity adjustment in 1/10 000 image widths.
    #[must_use]
    pub const fn new(disparity_adjustment: i32) -> Self {
        Self {
            disparity_adjustment,
        }
    }

    /// `disparity_adjustment`.
    #[must_use]
    pub const fn disparity_adjustment(&self) -> i32 {
        self.disparity_adjustment
    }
}

impl<'a> Parse<'a> for DisparityAdjustmentProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &DADJ, FULLBOX_EXTRA_SIZE + U32_LEN, "dadj")?;
        Ok(Self {
            disparity_adjustment: read_signed(body, FULLBOX_EXTRA_SIZE, U32_LEN, "dadj")?,
        })
    }
}

impl Serialize for DisparityAdjustmentProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U32_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &DADJ, 0, 0, U32_LEN)?;
        write_signed(buf, cursor, self.disparity_adjustment, U32_LEN)?;
        cursor += U32_LEN;
        Ok(cursor)
    }
}

/// A stereo aggressor type (Amd 1 6.5.43.3 Table 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum StereoAggressorType {
    /// `0`: unspecified.
    #[default]
    Unspecified,
    /// `1`: lens occlusion.
    LensOcclusion,
    /// `2`: image condition mismatch.
    ImageConditionMismatch,
    /// `3`: stereo window violation.
    StereoWindowViolation,
    /// `4`: object too close.
    ObjectTooClose,
    /// `5`: stereo calibration error.
    StereoCalibrationError,
    /// `6`: temporal alignment mismatch.
    TemporalAlignmentMismatch,
    /// `7`: poor image quality in one or both views.
    PoorImageQuality,
    /// A reserved value.
    Reserved(u8),
}

impl StereoAggressorType {
    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::Unspecified => 0,
            Self::LensOcclusion => 1,
            Self::ImageConditionMismatch => 2,
            Self::StereoWindowViolation => 3,
            Self::ObjectTooClose => 4,
            Self::StereoCalibrationError => 5,
            Self::TemporalAlignmentMismatch => 6,
            Self::PoorImageQuality => 7,
            Self::Reserved(value) => value,
        }
    }

    /// The type a wire value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            0 => Self::Unspecified,
            1 => Self::LensOcclusion,
            2 => Self::ImageConditionMismatch,
            3 => Self::StereoWindowViolation,
            4 => Self::ObjectTooClose,
            5 => Self::StereoCalibrationError,
            6 => Self::TemporalAlignmentMismatch,
            7 => Self::PoorImageQuality,
            other => Self::Reserved(other),
        }
    }

    /// The spec token.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Unspecified => "unspecified",
            Self::LensOcclusion => "lens-occlusion",
            Self::ImageConditionMismatch => "image-condition-mismatch",
            Self::StereoWindowViolation => "stereo-window-violation",
            Self::ObjectTooClose => "object-too-close",
            Self::StereoCalibrationError => "stereo-calibration-error",
            Self::TemporalAlignmentMismatch => "temporal-alignment-mismatch",
            Self::PoorImageQuality => "poor-image-quality",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(StereoAggressorType, Reserved);

/// One aggressor of a [`StereoAggressorsProperty`] (Amd 1 6.5.43.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StereoAggressor {
    aggressor_type: StereoAggressorType,
    aggressor_severity: u8,
    sub_type_present: bool,
    sub_type_uri: Vec<u8>,
}

impl StereoAggressor {
    /// An aggressor of `aggressor_type` with severity `aggressor_severity`.
    #[must_use]
    pub fn new(aggressor_type: StereoAggressorType, aggressor_severity: u8) -> Self {
        Self {
            aggressor_type,
            aggressor_severity: aggressor_severity & STAG_SEVERITY_MASK,
            sub_type_present: false,
            sub_type_uri: Vec::new(),
        }
    }

    /// Add the absolute-metric sub-type URI.
    #[must_use]
    pub fn with_sub_type_uri(mut self, uri: &[u8]) -> Self {
        self.sub_type_present = true;
        self.sub_type_uri = uri.to_vec();
        self
    }

    /// `aggressor_type`.
    #[must_use]
    pub const fn aggressor_type(&self) -> StereoAggressorType {
        self.aggressor_type
    }

    /// `aggressor_severity`.
    #[must_use]
    pub const fn aggressor_severity(&self) -> u8 {
        self.aggressor_severity
    }

    /// Whether `sub_type_uri` is signalled, which the wire states separately
    /// from its length.
    #[must_use]
    pub const fn sub_type_present(&self) -> bool {
        self.sub_type_present
    }

    /// `sub_type_uri` (empty when absent, or when signalled and empty).
    #[must_use]
    pub fn sub_type_uri(&self) -> &[u8] {
        &self.sub_type_uri
    }
}

/// Stereo Aggressors property (`stag`) — ISO/IEC 23008-12:2025 Amd 1 6.5.43.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StereoAggressorsProperty {
    aggressors: Vec<StereoAggressor>,
}

impl StereoAggressorsProperty {
    /// A property carrying `aggressors` (at least one).
    #[must_use]
    pub fn new(aggressors: Vec<StereoAggressor>) -> Self {
        Self { aggressors }
    }

    /// The aggressors.
    #[must_use]
    pub fn aggressors(&self) -> &[StereoAggressor] {
        &self.aggressors
    }
}

impl<'a> Parse<'a> for StereoAggressorsProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = zero_full_body(bytes, &STAG, FULLBOX_EXTRA_SIZE + U8_LEN, "stag")?;
        let count = usize::from(body[FULLBOX_EXTRA_SIZE]) + 1;
        crate::box_support::check_entry_count(
            body.len() - (FULLBOX_EXTRA_SIZE + U8_LEN),
            STAG_ENTRY_FIELDS * U8_LEN,
            count,
            "stag aggressors",
        )?;
        let mut cursor = FULLBOX_EXTRA_SIZE + U8_LEN;
        let mut aggressors = Vec::with_capacity(count);
        for _ in 0..count {
            need_in(body, cursor + STAG_ENTRY_FIELDS * U8_LEN, "stag aggressor")?;
            let aggressor_type = StereoAggressorType::from_value(body[cursor]);
            cursor += U8_LEN;
            let packed = body[cursor];
            cursor += U8_LEN;
            let sub_type_present = packed & STAG_SUB_TYPE_MASK != 0;
            let sub_type_uri = if sub_type_present {
                let rest = body
                    .get(cursor..)
                    .ok_or(Error::InvalidInput("stag sub_type_uri"))?;
                let end = rest
                    .iter()
                    .position(|byte| *byte == 0)
                    .ok_or(Error::InvalidInput("stag sub_type_uri"))?;
                let uri = rest[..end].to_vec();
                cursor += end + 1;
                uri
            } else {
                Vec::new()
            };
            aggressors.push(StereoAggressor {
                aggressor_type,
                aggressor_severity: packed & STAG_SEVERITY_MASK,
                sub_type_present,
                sub_type_uri,
            });
        }
        if cursor != body.len() {
            return Err(Error::InvalidInput("stag trailing bytes"));
        }
        Ok(Self { aggressors })
    }
}

impl Serialize for StereoAggressorsProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let entries: usize = self
            .aggressors
            .iter()
            .map(|entry| {
                STAG_ENTRY_FIELDS * U8_LEN
                    + if entry.sub_type_present {
                        entry.sub_type_uri.len() + 1
                    } else {
                        0
                    }
            })
            .sum();
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_LEN + entries)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let entries: usize = self
            .aggressors
            .iter()
            .map(|entry| {
                STAG_ENTRY_FIELDS * U8_LEN
                    + if entry.sub_type_present {
                        entry.sub_type_uri.len() + 1
                    } else {
                        0
                    }
            })
            .sum();
        let body_len = U8_LEN + entries;
        let mut cursor = begin_fullbox(buf, &STAG, 0, 0, body_len)?;
        let count = self.aggressors.len();
        if count == 0 {
            return Err(Error::InvalidInput("stag needs one aggressor"));
        }
        buf[cursor] = fit_u8(count - 1, "stag aggressor_count_minus_one")?;
        cursor += U8_LEN;
        for entry in &self.aggressors {
            buf[cursor] = entry.aggressor_type.value();
            cursor += U8_LEN;
            let present = if entry.sub_type_present {
                STAG_SUB_TYPE_MASK
            } else {
                0
            };
            let severity = fit_mask(
                u32::from(entry.aggressor_severity),
                u32::from(STAG_SEVERITY_MASK),
                "stag severity",
            )?;
            buf[cursor] = present | severity as u8;
            cursor += U8_LEN;
            if entry.sub_type_present {
                let end = cursor + entry.sub_type_uri.len() + 1;
                need_out(buf, end, "StereoAggressorsProperty")?;
                buf[cursor..cursor + entry.sub_type_uri.len()].copy_from_slice(&entry.sub_type_uri);
                buf[cursor + entry.sub_type_uri.len()] = 0;
                cursor = end;
            }
        }
        Ok(cursor)
    }
}

/// The body length of a reference viewing environment property: two luminance
/// values and four chromaticity coordinates (Amd 1 6.5.44.2).
pub(super) const REVE_LEN: usize = 2 * U32_LEN + 4 * U16_LEN;
/// `ndwt` body length: one luminance value (Amd 1 6.5.45.2).
pub(super) const NDWT_LEN: usize = U32_LEN;

/// Reference Viewing Environment property (`reve`) — ISO/IEC 23008-12:2025
/// Amd 1 6.5.44.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ReferenceViewingEnvironmentProperty {
    surround_luminance: u32,
    surround_light_x: u16,
    surround_light_y: u16,
    periphery_luminance: u32,
    periphery_light_x: u16,
    periphery_light_y: u16,
}

impl ReferenceViewingEnvironmentProperty {
    /// A reference viewing environment. Luminances are in 0.0001 cd/m^2 and
    /// chromaticities in 0.0001 steps.
    #[must_use]
    pub const fn new(
        surround_luminance: u32,
        surround_light_x: u16,
        surround_light_y: u16,
        periphery_luminance: u32,
        periphery_light_x: u16,
        periphery_light_y: u16,
    ) -> Self {
        Self {
            surround_luminance,
            surround_light_x,
            surround_light_y,
            periphery_luminance,
            periphery_light_x,
            periphery_light_y,
        }
    }

    /// `surround_luminance`.
    #[must_use]
    pub const fn surround_luminance(&self) -> u32 {
        self.surround_luminance
    }

    /// `surround_light_x`.
    #[must_use]
    pub const fn surround_light_x(&self) -> u16 {
        self.surround_light_x
    }

    /// `surround_light_y`.
    #[must_use]
    pub const fn surround_light_y(&self) -> u16 {
        self.surround_light_y
    }

    /// `periphery_luminance`.
    #[must_use]
    pub const fn periphery_luminance(&self) -> u32 {
        self.periphery_luminance
    }

    /// `periphery_light_x`.
    #[must_use]
    pub const fn periphery_light_x(&self) -> u16 {
        self.periphery_light_x
    }

    /// `periphery_light_y`.
    #[must_use]
    pub const fn periphery_light_y(&self) -> u16 {
        self.periphery_light_y
    }
}

impl<'a> Parse<'a> for ReferenceViewingEnvironmentProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &REVE, FULLBOX_EXTRA_SIZE + REVE_LEN, "reve")?;
        let at = FULLBOX_EXTRA_SIZE;
        Ok(Self {
            surround_luminance: Reader::at(body, at).u32("reve surround_luminance")?,
            surround_light_x: Reader::at(body, at + U32_LEN).u16("reve surround_light_x")?,
            surround_light_y: Reader::at(body, at + U32_LEN + U16_LEN)
                .u16("reve surround_light_y")?,
            periphery_luminance: Reader::at(body, at + U32_LEN + U16_PAIR_LEN)
                .u32("reve periphery_luminance")?,
            periphery_light_x: Reader::at(body, at + U32_PAIR_LEN + U16_PAIR_LEN)
                .u16("reve periphery_light_x")?,
            periphery_light_y: Reader::at(body, at + U32_PAIR_LEN + U16_TRIPLE_LEN)
                .u16("reve periphery_light_y")?,
        })
    }
}

impl Serialize for ReferenceViewingEnvironmentProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + REVE_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &REVE, 0, 0, REVE_LEN)?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.surround_luminance.to_be_bytes());
        cursor += U32_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.surround_light_x.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.surround_light_y.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.periphery_luminance.to_be_bytes());
        cursor += U32_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.periphery_light_x.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.periphery_light_y.to_be_bytes());
        cursor += U16_LEN;
        Ok(cursor)
    }
}

/// Nominal Diffuse White property (`ndwt`) — ISO/IEC 23008-12:2025 Amd 1
/// 6.5.45.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NominalDiffuseWhiteProperty {
    diffuse_white_luminance: u32,
}

impl NominalDiffuseWhiteProperty {
    /// A nominal diffuse white of `diffuse_white_luminance` in 0.0001 cd/m^2
    /// (0 selects the ISO/TS 22028-5 default, Amd 1 6.5.45.3).
    #[must_use]
    pub const fn new(diffuse_white_luminance: u32) -> Self {
        Self {
            diffuse_white_luminance,
        }
    }

    /// `diffuse_white_luminance`.
    #[must_use]
    pub const fn diffuse_white_luminance(&self) -> u32 {
        self.diffuse_white_luminance
    }
}

impl<'a> Parse<'a> for NominalDiffuseWhiteProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &NDWT, FULLBOX_EXTRA_SIZE + NDWT_LEN, "ndwt")?;
        Ok(Self {
            diffuse_white_luminance: Reader::at(body, FULLBOX_EXTRA_SIZE).u32("ndwt")?,
        })
    }
}

impl Serialize for NominalDiffuseWhiteProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + NDWT_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &NDWT, 0, 0, NDWT_LEN)?;
        buf[cursor..cursor + NDWT_LEN].copy_from_slice(&self.diffuse_white_luminance.to_be_bytes());
        cursor += NDWT_LEN;
        Ok(cursor)
    }
}

/// Mask Configuration property (`mskC`) — ISO/IEC 23008-12:2025 11.2.2.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MaskConfigurationProperty {
    bits_per_pixel: u8,
}

impl MaskConfigurationProperty {
    /// A mask of `bits_per_pixel` bits per pixel (1, 2, 4, 8, 16 or 24).
    #[must_use]
    pub const fn new(bits_per_pixel: u8) -> Self {
        Self { bits_per_pixel }
    }

    /// `bits_per_pixel`.
    #[must_use]
    pub const fn bits_per_pixel(&self) -> u8 {
        self.bits_per_pixel
    }
}

impl<'a> Parse<'a> for MaskConfigurationProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &MSKC, FULLBOX_EXTRA_SIZE + U8_LEN, "mskC")?;
        Ok(Self {
            bits_per_pixel: body[FULLBOX_EXTRA_SIZE],
        })
    }
}

impl Serialize for MaskConfigurationProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &MSKC, 0, 0, U8_LEN)?;
        buf[cursor] = self.bits_per_pixel;
        cursor += U8_LEN;
        Ok(cursor)
    }
}
