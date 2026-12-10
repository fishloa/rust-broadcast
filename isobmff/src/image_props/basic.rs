use super::*;


/// Image Scaling property (`iscl`) — ISO/IEC 23008-12:2025 6.5.13.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ImageScaling {
    target_width_numerator: u16,
    target_width_denominator: u16,
    target_height_numerator: u16,
    target_height_denominator: u16,
}

impl ImageScaling {
    /// A scaling to the ratio `numerator`/`denominator` (6.5.13.3).
    #[must_use]
    pub const fn new(
        target_width_numerator: u16,
        target_width_denominator: u16,
        target_height_numerator: u16,
        target_height_denominator: u16,
    ) -> Self {
        Self {
            target_width_numerator,
            target_width_denominator,
            target_height_numerator,
            target_height_denominator,
        }
    }

    /// `target_width_numerator`.
    #[must_use]
    pub const fn target_width_numerator(&self) -> u16 {
        self.target_width_numerator
    }

    /// `target_width_denominator`.
    #[must_use]
    pub const fn target_width_denominator(&self) -> u16 {
        self.target_width_denominator
    }

    /// `target_height_numerator`.
    #[must_use]
    pub const fn target_height_numerator(&self) -> u16 {
        self.target_height_numerator
    }

    /// `target_height_denominator`.
    #[must_use]
    pub const fn target_height_denominator(&self) -> u16 {
        self.target_height_denominator
    }
}

impl<'a> Parse<'a> for ImageScaling {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &ISCL, FULLBOX_EXTRA_SIZE + ISCL_LEN, "iscl")?;
        let at = FULLBOX_EXTRA_SIZE;
        Ok(Self {
            target_width_numerator: Reader::at(body, at).u16("iscl width numerator")?,
            target_width_denominator: Reader::at(body, at + U16_LEN)
                .u16("iscl width denominator")?,
            target_height_numerator: Reader::at(body, at + ISCL_HEIGHT_OFFSET)
                .u16("iscl height numerator")?,
            target_height_denominator: Reader::at(body, at + ISCL_HEIGHT_DENOMINATOR_OFFSET)
                .u16("iscl height denominator")?,
        })
    }
}

impl Serialize for ImageScaling {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + ISCL_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &ISCL, 0, 0, ISCL_LEN)?;
        for value in [
            self.target_width_numerator,
            self.target_width_denominator,
            self.target_height_numerator,
            self.target_height_denominator,
        ] {
            buf[cursor..cursor + U16_LEN].copy_from_slice(&value.to_be_bytes());
            cursor += U16_LEN;
        }
        Ok(cursor)
    }
}

/// Required Reference Types property (`rref`) — ISO/IEC 23008-12:2025 6.5.17.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RequiredReferenceTypesProperty {
    reference_types: Vec<[u8; BOX_TYPE_SIZE]>,
}

impl RequiredReferenceTypesProperty {
    /// A property listing the required reference types.
    #[must_use]
    pub fn new(reference_types: Vec<[u8; BOX_TYPE_SIZE]>) -> Self {
        Self { reference_types }
    }

    /// The required reference types, in order.
    #[must_use]
    pub fn reference_types(&self) -> &[[u8; BOX_TYPE_SIZE]] {
        &self.reference_types
    }
}

impl<'a> Parse<'a> for RequiredReferenceTypesProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = zero_full_body(bytes, &RREF, FULLBOX_EXTRA_SIZE + U8_LEN, "rref")?;
        let count = usize::from(body[FULLBOX_EXTRA_SIZE]);
        let start = FULLBOX_EXTRA_SIZE + U8_LEN;
        crate::box_support::check_entry_count(body.len() - start, RREF_TYPE_LEN, count, "rref")?;
        let mut reference_types = Vec::with_capacity(count);
        for index in 0..count {
            let at = start + index * RREF_TYPE_LEN;
            let fourcc = Reader::at(body, at).fourcc("four-character code")?;
            reference_types.push(fourcc);
        }
        if start + count * RREF_TYPE_LEN != body.len() {
            return Err(Error::InvalidInput("rref trailing bytes"));
        }
        Ok(Self { reference_types })
    }
}

impl Serialize for RequiredReferenceTypesProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + U8_LEN
                + self.reference_types.len() * RREF_TYPE_LEN,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body_len = U8_LEN + self.reference_types.len() * RREF_TYPE_LEN;
        let mut cursor = begin_fullbox(buf, &RREF, 0, 0, body_len)?;
        buf[cursor] = fit_u8(self.reference_types.len(), "rref count")?;
        cursor += U8_LEN;
        for fourcc in &self.reference_types {
            buf[cursor..cursor + RREF_TYPE_LEN].copy_from_slice(fourcc);
            cursor += RREF_TYPE_LEN;
        }
        Ok(cursor)
    }
}

/// Creation Time property (`crtt`) — ISO/IEC 23008-12:2025 6.5.18.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CreationTimeProperty {
    creation_time: u64,
}

impl CreationTimeProperty {
    /// A property documenting `creation_time` in microseconds since 1904-01-01.
    #[must_use]
    pub const fn new(creation_time: u64) -> Self {
        Self { creation_time }
    }

    /// `creation_time`.
    #[must_use]
    pub const fn creation_time(&self) -> u64 {
        self.creation_time
    }
}

impl<'a> Parse<'a> for CreationTimeProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &CRTT, FULLBOX_EXTRA_SIZE + U64_LEN, "crtt")?;
        Ok(Self {
            creation_time: Reader::at(body, FULLBOX_EXTRA_SIZE).u64("crtt creation_time")?,
        })
    }
}

impl Serialize for CreationTimeProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U64_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &CRTT, 0, 0, U64_LEN)?;
        buf[cursor..cursor + U64_LEN].copy_from_slice(&self.creation_time.to_be_bytes());
        cursor += U64_LEN;
        Ok(cursor)
    }
}

/// Modification Time property (`mdft`) — ISO/IEC 23008-12:2025 6.5.19.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ModificationTimeProperty {
    modification_time: u64,
}

impl ModificationTimeProperty {
    /// A property documenting `modification_time` in microseconds since
    /// 1904-01-01.
    #[must_use]
    pub const fn new(modification_time: u64) -> Self {
        Self { modification_time }
    }

    /// `modification_time`.
    #[must_use]
    pub const fn modification_time(&self) -> u64 {
        self.modification_time
    }
}

impl<'a> Parse<'a> for ModificationTimeProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &MDFT, FULLBOX_EXTRA_SIZE + U64_LEN, "mdft")?;
        Ok(Self {
            modification_time: Reader::at(body, FULLBOX_EXTRA_SIZE)
                .u64("mdft modification_time")?,
        })
    }
}

impl Serialize for ModificationTimeProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U64_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &MDFT, 0, 0, U64_LEN)?;
        buf[cursor..cursor + U64_LEN].copy_from_slice(&self.modification_time.to_be_bytes());
        cursor += U64_LEN;
        Ok(cursor)
    }
}

/// User Description property (`udes`) — ISO/IEC 23008-12:2025 6.5.20.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UserDescriptionProperty {
    lang: Vec<u8>,
    name: Vec<u8>,
    description: Vec<u8>,
    tags: Vec<u8>,
}

impl UserDescriptionProperty {
    /// A description in `lang` with `name`, `description` and `tags` (each may
    /// be empty, as §6.5.20.3 defines).
    #[must_use]
    pub fn new(lang: &[u8], name: &[u8], description: &[u8], tags: &[u8]) -> Self {
        Self {
            lang: lang.to_vec(),
            name: name.to_vec(),
            description: description.to_vec(),
            tags: tags.to_vec(),
        }
    }

    /// `lang`, an RFC 5646 language tag (empty when unknown).
    #[must_use]
    pub fn lang(&self) -> &[u8] {
        &self.lang
    }

    /// `name`.
    #[must_use]
    pub fn name_bytes(&self) -> &[u8] {
        &self.name
    }

    /// `description`.
    #[must_use]
    pub fn description(&self) -> &[u8] {
        &self.description
    }

    /// `tags`, comma separated.
    #[must_use]
    pub fn tags(&self) -> &[u8] {
        &self.tags
    }

    fn strings(&self) -> [&Vec<u8>; UDES_STRING_COUNT] {
        [&self.lang, &self.name, &self.description, &self.tags]
    }
}

impl<'a> Parse<'a> for UserDescriptionProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = zero_full_body(bytes, &UDES, FULLBOX_EXTRA_SIZE, "udes")?;
        let mut strings = split_cstrings(
            &body[FULLBOX_EXTRA_SIZE..],
            UDES_STRING_COUNT,
            "udes strings",
        )?
        .into_iter();
        let lang = strings.next().unwrap_or_default();
        let name = strings.next().unwrap_or_default();
        let description = strings.next().unwrap_or_default();
        let tags = strings.next().unwrap_or_default();
        Ok(Self {
            lang,
            name,
            description,
            tags,
        })
    }
}

impl Serialize for UserDescriptionProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + cstrings_len(&self.as_vecs()))
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let strings = self.as_vecs();
        let body_len = cstrings_len(&strings);
        let mut cursor = begin_fullbox(buf, &UDES, 0, 0, body_len)?;
        cursor += write_cstrings(&mut buf[cursor..], &strings)?;
        Ok(cursor)
    }
}

impl UserDescriptionProperty {
    fn as_vecs(&self) -> Vec<Vec<u8>> {
        self.strings()
            .iter()
            .map(|value| (*value).clone())
            .collect()
    }
}

/// Accessibility Text property (`altt`) — ISO/IEC 23008-12:2025 6.5.21.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AccessibilityTextProperty {
    alt_text: Vec<u8>,
    alt_lang: Vec<u8>,
}

impl AccessibilityTextProperty {
    /// Alternate text `alt_text` in `alt_lang`.
    #[must_use]
    pub fn new(alt_text: &[u8], alt_lang: &[u8]) -> Self {
        Self {
            alt_text: alt_text.to_vec(),
            alt_lang: alt_lang.to_vec(),
        }
    }

    /// `alt_text`.
    #[must_use]
    pub fn alt_text(&self) -> &[u8] {
        &self.alt_text
    }

    /// `alt_lang`, an RFC 5646 language tag (empty when unknown).
    #[must_use]
    pub fn alt_lang(&self) -> &[u8] {
        &self.alt_lang
    }
}

impl<'a> Parse<'a> for AccessibilityTextProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = zero_full_body(bytes, &ALTT, FULLBOX_EXTRA_SIZE, "altt")?;
        let mut strings = split_cstrings(
            &body[FULLBOX_EXTRA_SIZE..],
            ALTT_STRING_COUNT,
            "altt strings",
        )?
        .into_iter();
        Ok(Self {
            alt_text: strings.next().unwrap_or_default(),
            alt_lang: strings.next().unwrap_or_default(),
        })
    }
}

impl Serialize for AccessibilityTextProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + self.alt_text.len()
                + 1
                + self.alt_lang.len()
                + 1,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let strings = alloc::vec![self.alt_text.clone(), self.alt_lang.clone()];
        let body_len = cstrings_len(&strings);
        let mut cursor = begin_fullbox(buf, &ALTT, 0, 0, body_len)?;
        cursor += write_cstrings(&mut buf[cursor..], &strings)?;
        Ok(cursor)
    }
}

/// Auto Exposure property (`aebr`) — ISO/IEC 23008-12:2025 6.5.22.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AutoExposureProperty {
    exposure_step: i8,
    exposure_numerator: i8,
}

impl AutoExposureProperty {
    /// An exposure variation of `exposure_numerator`/`exposure_step` stops.
    #[must_use]
    pub const fn new(exposure_step: i8, exposure_numerator: i8) -> Self {
        Self {
            exposure_step,
            exposure_numerator,
        }
    }

    /// `exposure_step`.
    #[must_use]
    pub const fn exposure_step(&self) -> i8 {
        self.exposure_step
    }

    /// `exposure_numerator`.
    #[must_use]
    pub const fn exposure_numerator(&self) -> i8 {
        self.exposure_numerator
    }
}

impl<'a> Parse<'a> for AutoExposureProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = exact_full_body(bytes, &AEBR, FULLBOX_EXTRA_SIZE + U8_PAIR_LEN, "aebr")?;
        Ok(Self {
            exposure_step: body[FULLBOX_EXTRA_SIZE] as i8,
            exposure_numerator: body[FULLBOX_EXTRA_SIZE + U8_LEN] as i8,
        })
    }
}

impl Serialize for AutoExposureProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_PAIR_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut cursor = begin_fullbox(buf, &AEBR, 0, 0, U8_PAIR_LEN)?;
        buf[cursor] = self.exposure_step as u8;
        buf[cursor + U8_LEN] = self.exposure_numerator as u8;
        cursor += U8_PAIR_LEN;
        Ok(cursor)
    }
}

/// Four-CC of the Auto Exposure property (6.5.22).
pub const AEBR: [u8; BOX_TYPE_SIZE] = *b"aebr";
/// Four-CC of the White Balance property (6.5.23).
pub const WBBR: [u8; BOX_TYPE_SIZE] = *b"wbbr";
/// Four-CC of the Focus property (6.5.24).
pub const FOBR: [u8; BOX_TYPE_SIZE] = *b"fobr";
/// Four-CC of the Flash Exposure property (6.5.25).
pub const AFBR: [u8; BOX_TYPE_SIZE] = *b"afbr";
/// Four-CC of the Depth of Field property (6.5.26).
pub const DOBR: [u8; BOX_TYPE_SIZE] = *b"dobr";
/// Four-CC of the Panorama property (6.5.27).
pub const PANO: [u8; BOX_TYPE_SIZE] = *b"pano";
/// Four-CC of the Target Output Layer Set property (6.5.29).
pub const TOLS: [u8; BOX_TYPE_SIZE] = *b"tols";
