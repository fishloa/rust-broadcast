use super::*;


/// Target Output Layer Set property (`tols`) — ISO/IEC 23008-12:2025 6.5.29.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TargetOutputLayerSetProperty {
    target_ols_idx: u16,
}

impl TargetOutputLayerSetProperty {
    /// A property naming output layer set `target_ols_idx`.
    #[must_use]
    pub const fn new(target_ols_idx: u16) -> Self {
        Self { target_ols_idx }
    }

    /// `target_ols_idx`.
    #[must_use]
    pub const fn target_ols_idx(&self) -> u16 {
        self.target_ols_idx
    }
}

impl<'a> Parse<'a> for TargetOutputLayerSetProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &TOLS, FULLBOX_EXTRA_SIZE + U16_LEN, "tols")?;
        Ok(Self {
            target_ols_idx: Reader::at(body, FULLBOX_EXTRA_SIZE).u16("tols target_ols_idx")?,
        })
    }
}

impl Serialize for TargetOutputLayerSetProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U16_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &TOLS, 0, 0, U16_LEN)?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.target_ols_idx.to_be_bytes());
        cursor += U16_LEN;
        Ok(cursor)
    }
}

/// Four-CC of the Wipe Transition Effect property (6.5.30).
pub const WIPE: [u8; BOX_TYPE_SIZE] = *b"wipe";
/// Four-CC of the Zoom Transition Effect property (6.5.31).
pub const ZOOM: [u8; BOX_TYPE_SIZE] = *b"zoom";
/// Four-CC of the Fade Transition Effect property (6.5.32).
pub const FADE: [u8; BOX_TYPE_SIZE] = *b"fade";
/// Four-CC of the Split Transition Effect property (6.5.33).
pub const SPLT: [u8; BOX_TYPE_SIZE] = *b"splt";
/// Four-CC of the Suggested Transition Period property (6.5.34).
pub const STPE: [u8; BOX_TYPE_SIZE] = *b"stpe";
/// Four-CC of the Suggested Time Display Duration property (6.5.35).
pub const SSLD: [u8; BOX_TYPE_SIZE] = *b"ssld";

/// The wipe transition direction (6.5.30.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum WipeDirection {
    /// `0`: from the left.
    #[default]
    FromLeft,
    /// `1`: from the right.
    FromRight,
    /// `2`: from the top.
    FromTop,
    /// `3`: from the bottom.
    FromBottom,
    /// `4`: from the left top.
    FromLeftTop,
    /// `5`: from the right top.
    FromRightTop,
    /// `6`: from the left bottom.
    FromLeftBottom,
    /// `7`: from the right bottom.
    FromRightBottom,
    /// A reserved value.
    Reserved(u8),
}

impl WipeDirection {
    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::FromLeft => 0,
            Self::FromRight => 1,
            Self::FromTop => 2,
            Self::FromBottom => 3,
            Self::FromLeftTop => 4,
            Self::FromRightTop => 5,
            Self::FromLeftBottom => 6,
            Self::FromRightBottom => 7,
            Self::Reserved(value) => value,
        }
    }

    /// The direction a wire value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            0 => Self::FromLeft,
            1 => Self::FromRight,
            2 => Self::FromTop,
            3 => Self::FromBottom,
            4 => Self::FromLeftTop,
            5 => Self::FromRightTop,
            6 => Self::FromLeftBottom,
            7 => Self::FromRightBottom,
            other => Self::Reserved(other),
        }
    }

    /// The spec token.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::FromLeft => "from-left",
            Self::FromRight => "from-right",
            Self::FromTop => "from-top",
            Self::FromBottom => "from-bottom",
            Self::FromLeftTop => "from-left-top",
            Self::FromRightTop => "from-right-top",
            Self::FromLeftBottom => "from-left-bottom",
            Self::FromRightBottom => "from-right-bottom",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(WipeDirection, Reserved);

/// Wipe Transition Effect property (`wipe`) — ISO/IEC 23008-12:2025 6.5.30.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct WipeTransitionEffectProperty {
    direction: WipeDirection,
}

impl WipeTransitionEffectProperty {
    /// A wipe in `direction`.
    #[must_use]
    pub const fn new(direction: WipeDirection) -> Self {
        Self { direction }
    }

    /// `transition_direction`.
    #[must_use]
    pub const fn direction(&self) -> WipeDirection {
        self.direction
    }
}

impl<'a> Parse<'a> for WipeTransitionEffectProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &WIPE, FULLBOX_EXTRA_SIZE + U8_LEN, "wipe")?;
        Ok(Self {
            direction: WipeDirection::from_value(body[FULLBOX_EXTRA_SIZE]),
        })
    }
}

impl Serialize for WipeTransitionEffectProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &WIPE, 0, 0, U8_LEN)?;
        buf[cursor] = self.direction.value();
        cursor += U8_LEN;
        Ok(cursor)
    }
}

/// The zoom transition direction (6.5.31.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ZoomDirection {
    /// `0`: zoom in.
    #[default]
    In,
    /// `1`: zoom out.
    Out,
}

impl ZoomDirection {
    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::In => 0,
            Self::Out => 1,
        }
    }

    /// The direction a wire bit names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        if value == 0 { Self::In } else { Self::Out }
    }

    /// The spec token.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
        }
    }
}

broadcast_core::impl_spec_display!(ZoomDirection);

/// The zoom transition shape (6.5.31.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ZoomShape {
    /// `0`: rectangular.
    #[default]
    Rectangular,
    /// `1`: circle.
    Circle,
    /// `2`: star.
    Star,
    /// A reserved value.
    Reserved(u8),
}

impl ZoomShape {
    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::Rectangular => 0,
            Self::Circle => 1,
            Self::Star => 2,
            Self::Reserved(value) => value,
        }
    }

    /// The shape a wire value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            0 => Self::Rectangular,
            1 => Self::Circle,
            2 => Self::Star,
            other => Self::Reserved(other),
        }
    }

    /// The spec token.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rectangular => "rectangular",
            Self::Circle => "circle",
            Self::Star => "star",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(ZoomShape, Reserved);

/// Zoom Transition Effect property (`zoom`) — ISO/IEC 23008-12:2025 6.5.31.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ZoomTransitionEffectProperty {
    direction: ZoomDirection,
    shape: ZoomShape,
}

impl ZoomTransitionEffectProperty {
    /// A zoom in `direction` using `shape`.
    #[must_use]
    pub const fn new(direction: ZoomDirection, shape: ZoomShape) -> Self {
        Self { direction, shape }
    }

    /// `transition_direction`.
    #[must_use]
    pub const fn direction(&self) -> ZoomDirection {
        self.direction
    }

    /// `transition_shape`.
    #[must_use]
    pub const fn shape(&self) -> ZoomShape {
        self.shape
    }
}

impl<'a> Parse<'a> for ZoomTransitionEffectProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &ZOOM, FULLBOX_EXTRA_SIZE + U8_LEN, "zoom")?;
        let packed = body[FULLBOX_EXTRA_SIZE];
        Ok(Self {
            direction: ZoomDirection::from_value(packed & ZOOM_DIRECTION_MASK),
            shape: ZoomShape::from_value(packed & ZOOM_SHAPE_MASK),
        })
    }
}

impl Serialize for ZoomTransitionEffectProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &ZOOM, 0, 0, U8_LEN)?;
        let direction = fit_mask(u32::from(self.direction.value()), 1, "zoom direction")?;
        let shape = fit_mask(
            u32::from(self.shape.value()),
            u32::from(ZOOM_SHAPE_MASK),
            "zoom shape",
        )?;
        let packed = fit_mask(
            (direction * u32::from(ZOOM_DIRECTION_MASK)) | shape,
            u32::from(u8::MAX),
            "zoom",
        )?;
        buf[cursor] = packed as u8;
        cursor += U8_LEN;
        Ok(cursor)
    }
}

/// The fade transition direction (6.5.32.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum FadeDirection {
    /// `0`: through white.
    #[default]
    ThroughWhite,
    /// `1`: through black.
    ThroughBlack,
    /// `2`: dissolve.
    Dissolve,
    /// A reserved value.
    Reserved(u8),
}

impl FadeDirection {
    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::ThroughWhite => 0,
            Self::ThroughBlack => 1,
            Self::Dissolve => 2,
            Self::Reserved(value) => value,
        }
    }

    /// The direction a wire value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            0 => Self::ThroughWhite,
            1 => Self::ThroughBlack,
            2 => Self::Dissolve,
            other => Self::Reserved(other),
        }
    }

    /// The spec token.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ThroughWhite => "through-white",
            Self::ThroughBlack => "through-black",
            Self::Dissolve => "dissolve",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(FadeDirection, Reserved);

/// Fade Transition Effect property (`fade`) — ISO/IEC 23008-12:2025 6.5.32.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FadeTransitionEffectProperty {
    direction: FadeDirection,
}

impl FadeTransitionEffectProperty {
    /// A fade in `direction`.
    #[must_use]
    pub const fn new(direction: FadeDirection) -> Self {
        Self { direction }
    }

    /// `transition_direction`.
    #[must_use]
    pub const fn direction(&self) -> FadeDirection {
        self.direction
    }
}

impl<'a> Parse<'a> for FadeTransitionEffectProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &FADE, FULLBOX_EXTRA_SIZE + U8_LEN, "fade")?;
        Ok(Self {
            direction: FadeDirection::from_value(body[FULLBOX_EXTRA_SIZE]),
        })
    }
}

impl Serialize for FadeTransitionEffectProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &FADE, 0, 0, U8_LEN)?;
        buf[cursor] = self.direction.value();
        cursor += U8_LEN;
        Ok(cursor)
    }
}

/// The split transition direction (6.5.33.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SplitDirection {
    /// `0`: vertical in.
    #[default]
    VerticalIn,
    /// `1`: vertical out.
    VerticalOut,
    /// `2`: horizontal in.
    HorizontalIn,
    /// `3`: horizontal out.
    HorizontalOut,
    /// A reserved value.
    Reserved(u8),
}

impl SplitDirection {
    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::VerticalIn => 0,
            Self::VerticalOut => 1,
            Self::HorizontalIn => 2,
            Self::HorizontalOut => 3,
            Self::Reserved(value) => value,
        }
    }

    /// The direction a wire value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            0 => Self::VerticalIn,
            1 => Self::VerticalOut,
            2 => Self::HorizontalIn,
            3 => Self::HorizontalOut,
            other => Self::Reserved(other),
        }
    }

    /// The spec token.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::VerticalIn => "vertical-in",
            Self::VerticalOut => "vertical-out",
            Self::HorizontalIn => "horizontal-in",
            Self::HorizontalOut => "horizontal-out",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(SplitDirection, Reserved);

/// Split Transition Effect property (`splt`) — ISO/IEC 23008-12:2025 6.5.33.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SplitTransitionEffectProperty {
    direction: SplitDirection,
}

impl SplitTransitionEffectProperty {
    /// A split transition in `direction`.
    #[must_use]
    pub const fn new(direction: SplitDirection) -> Self {
        Self { direction }
    }

    /// `transition_direction`.
    #[must_use]
    pub const fn direction(&self) -> SplitDirection {
        self.direction
    }
}

impl<'a> Parse<'a> for SplitTransitionEffectProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &SPLT, FULLBOX_EXTRA_SIZE + U8_LEN, "splt")?;
        Ok(Self {
            direction: SplitDirection::from_value(body[FULLBOX_EXTRA_SIZE]),
        })
    }
}

impl Serialize for SplitTransitionEffectProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &SPLT, 0, 0, U8_LEN)?;
        buf[cursor] = self.direction.value();
        cursor += U8_LEN;
        Ok(cursor)
    }
}

/// Suggested Transition Period property (`stpe`) — ISO/IEC 23008-12:2025
/// 6.5.34.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SuggestedTransitionPeriodProperty {
    transition_period: u8,
}

impl SuggestedTransitionPeriodProperty {
    /// A suggested period of `transition_period` 1/16 seconds.
    #[must_use]
    pub const fn new(transition_period: u8) -> Self {
        Self { transition_period }
    }

    /// `transition_period`.
    #[must_use]
    pub const fn transition_period(&self) -> u8 {
        self.transition_period
    }
}

impl<'a> Parse<'a> for SuggestedTransitionPeriodProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &STPE, FULLBOX_EXTRA_SIZE + U8_LEN, "stpe")?;
        Ok(Self {
            transition_period: body[FULLBOX_EXTRA_SIZE],
        })
    }
}

impl Serialize for SuggestedTransitionPeriodProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &STPE, 0, 0, U8_LEN)?;
        buf[cursor] = self.transition_period;
        cursor += U8_LEN;
        Ok(cursor)
    }
}

/// Suggested Time Display Duration property (`ssld`) — ISO/IEC 23008-12:2025
/// 6.5.35.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SuggestedTimeDisplayDurationProperty {
    duration: u16,
}

impl SuggestedTimeDisplayDurationProperty {
    /// A suggested display duration of `duration` 1/16 seconds.
    #[must_use]
    pub const fn new(duration: u16) -> Self {
        Self { duration }
    }

    /// `duration`.
    #[must_use]
    pub const fn duration(&self) -> u16 {
        self.duration
    }
}

impl<'a> Parse<'a> for SuggestedTimeDisplayDurationProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &SSLD, FULLBOX_EXTRA_SIZE + U16_LEN, "ssld")?;
        Ok(Self {
            duration: Reader::at(body, FULLBOX_EXTRA_SIZE).u16("ssld duration")?,
        })
    }
}

impl Serialize for SuggestedTimeDisplayDurationProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U16_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &SSLD, 0, 0, U16_LEN)?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.duration.to_be_bytes());
        cursor += U16_LEN;
        Ok(cursor)
    }
}

/// Four-CC of the Progressive Derived Image Item Information property
/// (6.5.37).
pub const PRDI: [u8; BOX_TYPE_SIZE] = *b"prdi";
/// Four-CC of the Single Stream property (6.5.38).
pub const SSTR: [u8; BOX_TYPE_SIZE] = *b"sstr";
/// Four-CC of the Camera Extrinsic Matrix property (6.5.39).
pub const CMEX: [u8; BOX_TYPE_SIZE] = *b"cmex";
/// Four-CC of the Camera Intrinsic Matrix property (6.5.40).
pub const CMIN: [u8; BOX_TYPE_SIZE] = *b"cmin";

/// Progressive Derived Image Item Information property (`prdi`) —
/// ISO/IEC 23008-12:2025 6.5.37.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ProgressiveDerivedImageItemInformationProperty {
    flags: u32,
    step_count: Option<u16>,
    item_counts: Vec<u16>,
}

impl ProgressiveDerivedImageItemInformationProperty {
    /// A property with `step_count` (inferred from `item_counts` when `None`)
    /// and one item count per step.
    #[must_use]
    pub fn new(step_count: Option<u16>, item_counts: Vec<u16>) -> Self {
        Self {
            flags: 0,
            step_count,
            item_counts,
        }
    }

    /// Set the `flags` word (6.5.37.1).
    #[must_use]
    pub const fn with_flags(mut self, flags: u32) -> Self {
        self.flags = flags;
        self
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `step_count`, when signalled.
    #[must_use]
    pub const fn step_count(&self) -> Option<u16> {
        self.step_count
    }

    /// `item_count[i]`.
    #[must_use]
    pub fn item_counts(&self) -> &[u16] {
        &self.item_counts
    }

    /// Whether candidates follow the `dimg` declaration order.
    #[must_use]
    pub const fn item_reference_order(&self) -> bool {
        self.flags & PRDI_ITEM_REFERENCE_ORDER != 0
    }

    /// Whether each step consumes exactly one candidate.
    #[must_use]
    pub const fn one_item_per_step(&self) -> bool {
        self.flags & PRDI_SINGLE_CANDIDATE_PER_STEP != 0
    }

    /// Whether an alternative to an input is a candidate.
    #[must_use]
    pub const fn alternative_is_candidate(&self) -> bool {
        self.flags & PRDI_ALTERNATIVE_IS_CANDIDATE != 0
    }
}

impl<'a> Parse<'a> for ProgressiveDerivedImageItemInformationProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = full_body(bytes, &PRDI, FULLBOX_EXTRA_SIZE, "prdi")?;
        expect_version_zero(body, "prdi version")?;
        let flags = full_flags(body)?;
        let one_item = flags & PRDI_SINGLE_CANDIDATE_PER_STEP != 0;
        let alternatives = flags & PRDI_ALTERNATIVE_IS_CANDIDATE != 0;
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let step_count = if !one_item || alternatives {
            let value = Reader::at(body, cursor).u16("prdi step_count")?;
            cursor += U16_LEN;
            Some(value)
        } else {
            None
        };
        let mut item_counts = Vec::new();
        if !one_item {
            let count = usize::from(step_count.unwrap_or(0));
            crate::box_support::check_entry_count(body.len() - cursor, U16_LEN, count, "prdi")?;
            item_counts.reserve(count);
            for _ in 0..count {
                item_counts.push(Reader::at(body, cursor).u16("prdi item_count")?);
                cursor += U16_LEN;
            }
        }
        if cursor != body.len() {
            return Err(Error::InvalidInput("prdi trailing bytes"));
        }
        Ok(Self {
            flags,
            step_count,
            item_counts,
        })
    }
}

impl Serialize for ProgressiveDerivedImageItemInformationProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut body = 0usize;
        if self.step_count.is_some() {
            body += U16_LEN;
        }
        body += self.item_counts.len() * U16_LEN;
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + body)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut body = 0usize;
        if self.step_count.is_some() {
            body += U16_LEN;
        }
        body += self.item_counts.len() * U16_LEN;
        let mut cursor = begin_fullbox(buf, &PRDI, 0, self.flags, body)?;
        if let Some(step_count) = self.step_count {
            buf[cursor..cursor + U16_LEN].copy_from_slice(&step_count.to_be_bytes());
            cursor += U16_LEN;
        }
        for item_count in &self.item_counts {
            buf[cursor..cursor + U16_LEN].copy_from_slice(&item_count.to_be_bytes());
            cursor += U16_LEN;
        }
        Ok(cursor)
    }
}
