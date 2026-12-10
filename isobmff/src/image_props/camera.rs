use super::*;


/// White Balance property (`wbbr`) — ISO/IEC 23008-12:2025 6.5.23.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct WhiteBalanceProperty {
    blue_amber: u16,
    green_magenta: i8,
}

impl WhiteBalanceProperty {
    /// A white balance of `blue_amber` kelvin and `green_magenta` 1/100 Duv.
    #[must_use]
    pub const fn new(blue_amber: u16, green_magenta: i8) -> Self {
        Self {
            blue_amber,
            green_magenta,
        }
    }

    /// `blue_amber`.
    #[must_use]
    pub const fn blue_amber(&self) -> u16 {
        self.blue_amber
    }

    /// `green_magenta`.
    #[must_use]
    pub const fn green_magenta(&self) -> i8 {
        self.green_magenta
    }
}

impl<'a> Parse<'a> for WhiteBalanceProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &WBBR, FULLBOX_EXTRA_SIZE + U16_LEN + U8_LEN, "wbbr")?;
        Ok(Self {
            blue_amber: Reader::at(body, FULLBOX_EXTRA_SIZE).u16("wbbr blue_amber")?,
            green_magenta: body[FULLBOX_EXTRA_SIZE + U16_LEN] as i8,
        })
    }
}

impl Serialize for WhiteBalanceProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U16_LEN + U8_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body_len = U16_LEN + U8_LEN;
        let mut cursor = begin_fullbox(buf, &WBBR, 0, 0, body_len)?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.blue_amber.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor] = self.green_magenta as u8;
        cursor += U8_LEN;
        Ok(cursor)
    }
}

/// Focus property (`fobr`) — ISO/IEC 23008-12:2025 6.5.24.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FocusProperty {
    focus_distance_numerator: u16,
    focus_distance_denominator: u16,
}

impl FocusProperty {
    /// A focus distance of `numerator`/`denominator` metres (a zero
    /// denominator is focus at infinity, §6.5.24.3).
    #[must_use]
    pub const fn new(focus_distance_numerator: u16, focus_distance_denominator: u16) -> Self {
        Self {
            focus_distance_numerator,
            focus_distance_denominator,
        }
    }

    /// `focus_distance_numerator`.
    #[must_use]
    pub const fn focus_distance_numerator(&self) -> u16 {
        self.focus_distance_numerator
    }

    /// `focus_distance_denominator`.
    #[must_use]
    pub const fn focus_distance_denominator(&self) -> u16 {
        self.focus_distance_denominator
    }
}

impl<'a> Parse<'a> for FocusProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &FOBR, FULLBOX_EXTRA_SIZE + U16_PAIR_LEN, "fobr")?;
        Ok(Self {
            focus_distance_numerator: Reader::at(body, FULLBOX_EXTRA_SIZE).u16("fobr numerator")?,
            focus_distance_denominator: Reader::at(body, FULLBOX_EXTRA_SIZE + U16_LEN)
                .u16("fobr denominator")?,
        })
    }
}

impl Serialize for FocusProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U16_PAIR_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &FOBR, 0, 0, U16_PAIR_LEN)?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.focus_distance_numerator.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN]
            .copy_from_slice(&self.focus_distance_denominator.to_be_bytes());
        cursor += U16_LEN;
        Ok(cursor)
    }
}

/// Flash Exposure property (`afbr`) — ISO/IEC 23008-12:2025 6.5.25.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FlashExposureProperty {
    flash_exposure_numerator: i8,
    flash_exposure_denominator: i8,
}

impl FlashExposureProperty {
    /// A flash exposure of `numerator`/`denominator` f-stops.
    #[must_use]
    pub const fn new(flash_exposure_numerator: i8, flash_exposure_denominator: i8) -> Self {
        Self {
            flash_exposure_numerator,
            flash_exposure_denominator,
        }
    }

    /// `flash_exposure_numerator`.
    #[must_use]
    pub const fn flash_exposure_numerator(&self) -> i8 {
        self.flash_exposure_numerator
    }

    /// `flash_exposure_denominator`.
    #[must_use]
    pub const fn flash_exposure_denominator(&self) -> i8 {
        self.flash_exposure_denominator
    }
}

impl<'a> Parse<'a> for FlashExposureProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &AFBR, FULLBOX_EXTRA_SIZE + U8_PAIR_LEN, "afbr")?;
        Ok(Self {
            flash_exposure_numerator: body[FULLBOX_EXTRA_SIZE] as i8,
            flash_exposure_denominator: body[FULLBOX_EXTRA_SIZE + U8_LEN] as i8,
        })
    }
}

impl Serialize for FlashExposureProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_PAIR_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &AFBR, 0, 0, U8_PAIR_LEN)?;
        buf[cursor] = self.flash_exposure_numerator as u8;
        buf[cursor + U8_LEN] = self.flash_exposure_denominator as u8;
        cursor += U8_PAIR_LEN;
        Ok(cursor)
    }
}

/// Depth of Field property (`dobr`) — ISO/IEC 23008-12:2025 6.5.26.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DepthOfFieldProperty {
    f_stop_numerator: i8,
    f_stop_denominator: i8,
}

impl DepthOfFieldProperty {
    /// A depth-of-field variation of `numerator`/`denominator` stops.
    #[must_use]
    pub const fn new(f_stop_numerator: i8, f_stop_denominator: i8) -> Self {
        Self {
            f_stop_numerator,
            f_stop_denominator,
        }
    }

    /// `f_stop_numerator`.
    #[must_use]
    pub const fn f_stop_numerator(&self) -> i8 {
        self.f_stop_numerator
    }

    /// `f_stop_denominator`.
    #[must_use]
    pub const fn f_stop_denominator(&self) -> i8 {
        self.f_stop_denominator
    }
}

impl<'a> Parse<'a> for DepthOfFieldProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &DOBR, FULLBOX_EXTRA_SIZE + U8_PAIR_LEN, "dobr")?;
        Ok(Self {
            f_stop_numerator: body[FULLBOX_EXTRA_SIZE] as i8,
            f_stop_denominator: body[FULLBOX_EXTRA_SIZE + U8_LEN] as i8,
        })
    }
}

impl Serialize for DepthOfFieldProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_PAIR_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &DOBR, 0, 0, U8_PAIR_LEN)?;
        buf[cursor] = self.f_stop_numerator as u8;
        buf[cursor + U8_LEN] = self.f_stop_denominator as u8;
        cursor += U8_PAIR_LEN;
        Ok(cursor)
    }
}

/// The scanning order of a panorama (6.5.27.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PanoramaDirection {
    /// `0`: left-to-right horizontal.
    #[default]
    LeftToRight,
    /// `1`: right-to-left horizontal.
    RightToLeft,
    /// `2`: bottom-to-top vertical.
    BottomToTop,
    /// `3`: top-to-bottom vertical.
    TopToBottom,
    /// `4`: grid in raster-scan order.
    GridRaster,
    /// `5`: grid in continuous (boustrophedon) order.
    GridContinuous,
    /// A reserved value.
    Reserved(u8),
}

impl PanoramaDirection {
    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::LeftToRight => 0,
            Self::RightToLeft => 1,
            Self::BottomToTop => 2,
            Self::TopToBottom => 3,
            Self::GridRaster => PANO_DIRECTION_GRID,
            Self::GridContinuous => PANO_DIRECTION_GRID_CONTINUOUS,
            Self::Reserved(value) => value,
        }
    }

    /// The direction a wire value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            0 => Self::LeftToRight,
            1 => Self::RightToLeft,
            2 => Self::BottomToTop,
            3 => Self::TopToBottom,
            PANO_DIRECTION_GRID => Self::GridRaster,
            PANO_DIRECTION_GRID_CONTINUOUS => Self::GridContinuous,
            other => Self::Reserved(other),
        }
    }

    /// Whether the direction carries the optional grid fields (6.5.27.2).
    #[must_use]
    pub const fn is_grid(self) -> bool {
        matches!(self, Self::GridRaster | Self::GridContinuous)
    }

    /// The spec token for the direction.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::LeftToRight => "left-to-right",
            Self::RightToLeft => "right-to-left",
            Self::BottomToTop => "bottom-to-top",
            Self::TopToBottom => "top-to-bottom",
            Self::GridRaster => "grid-raster",
            Self::GridContinuous => "grid-continuous",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(PanoramaDirection, Reserved);

/// Panorama property (`pano`) — ISO/IEC 23008-12:2025 6.5.27.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PanoramaProperty {
    direction: PanoramaDirection,
    grid: Option<(u8, u8)>,
}

impl PanoramaProperty {
    /// A property for `direction`.
    #[must_use]
    pub const fn new(direction: PanoramaDirection) -> Self {
        Self {
            direction,
            grid: None,
        }
    }

    /// Add the grid dimensions a grid direction requires (6.5.27.2).
    #[must_use]
    pub const fn with_grid(mut self, rows_minus_one: u8, columns_minus_one: u8) -> Self {
        self.grid = Some((rows_minus_one, columns_minus_one));
        self
    }

    /// `panorama_direction`.
    #[must_use]
    pub const fn direction(&self) -> PanoramaDirection {
        self.direction
    }

    /// `rows_minus_one`, when the direction is a grid.
    #[must_use]
    pub const fn rows_minus_one(&self) -> Option<u8> {
        match self.grid {
            Some((rows, _)) => Some(rows),
            None => None,
        }
    }

    /// `columns_minus_one`, when the direction is a grid.
    #[must_use]
    pub const fn columns_minus_one(&self) -> Option<u8> {
        match self.grid {
            Some((_, columns)) => Some(columns),
            None => None,
        }
    }
}

impl<'a> Parse<'a> for PanoramaProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = zero_full_body(bytes, &PANO, FULLBOX_EXTRA_SIZE + PANO_BASE_LEN, "pano")?;
        let direction = PanoramaDirection::from_value(body[FULLBOX_EXTRA_SIZE]);
        let body_len = FULLBOX_EXTRA_SIZE
            + if direction.is_grid() {
                PANO_GRID_LEN
            } else {
                PANO_BASE_LEN
            };
        if body.len() != body_len {
            return Err(Error::InvalidInput("pano trailing bytes"));
        }
        let grid = if direction.is_grid() {
            let at = FULLBOX_EXTRA_SIZE + PANO_BASE_LEN;
            need_in(body, at + U8_PAIR_LEN, "pano grid")?;
            Some((body[at], body[at + U8_LEN]))
        } else {
            None
        };
        Ok(Self { direction, grid })
    }
}

impl Serialize for PanoramaProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let body = if self.grid.is_some() {
            PANO_GRID_LEN
        } else {
            PANO_BASE_LEN
        };
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + body)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body = if self.grid.is_some() {
            PANO_GRID_LEN
        } else {
            PANO_BASE_LEN
        };
        let mut cursor = begin_fullbox(buf, &PANO, 0, 0, body)?;
        buf[cursor] = self.direction.value();
        cursor += U8_LEN;
        if let Some((rows, columns)) = self.grid {
            buf[cursor] = rows;
            buf[cursor + U8_LEN] = columns;
            cursor += U8_PAIR_LEN;
        }
        Ok(cursor)
    }
}
