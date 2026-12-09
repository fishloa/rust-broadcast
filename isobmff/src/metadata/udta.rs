//! The user data box (`udta`).
//!
//! ISO/IEC 14496-12:2026 §8.10.1 defines `udta` as a plain container; its
//! children are QuickTime user-data atoms, 3GPP boxes (`loci`, TS 26.244
//! Table 8.10) and, in iTunes files, a `meta` with an `ilst`.
//!
//! A QuickTime international-text atom (`©nam`, `©xyz`, …) is a sequence of
//! small atoms: a 16-bit text length, a 16-bit language code and that many
//! text bytes. The length is the text length alone in the fixtures
//! (`private/fixtures/mp4/quicktime/lavf-aac-tmcd.mov`,
//! `private/fixtures/mp4/camera/gopro-max-heromode.mp4`), which is what this
//! parser uses. A plain user-data text atom (`titl`, `cprt`, …) is a
//! null-terminated string instead.
//!
//! GoPro's `GPMF` telemetry atom and its four settings atoms (`FIRM`, `LENS`,
//! `CAME`, `MUID`) are typed ([`crate::gpmf`], [`super::gopro`]). Unknown
//! children (the camera's `HMMT`, `SETT`, a `free`, …) are an [`OpaqueBox`] at
//! the position they occupied, so a camera file round-trips byte for byte.

use alloc::boxed::Box;
use alloc::vec::Vec;
use broadcast_core::wire::Reader;

use broadcast_core::Parse;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::{ParseWith, Serialize};

use crate::box_support::OpaqueBox;
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, BoxIter, box_len, write_box_header};
use crate::error::{Error, Result};
use crate::limits::Limits;

use super::U16_LEN;
use super::chapters::{CHPL, Chpl};
use super::location::{LOCI, Loci};
use super::meta::{META, Meta};

/// The `udta` box type.
pub const UDTA: [u8; 4] = *b"udta";

/// The length and language prefix of a QuickTime international-text atom.
const TRANSLATION_PREFIX_LEN: usize = U16_LEN + U16_LEN;

/// One language-tagged string of a QuickTime international-text atom.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UdtaTextTranslation {
    /// The 16-bit language code exactly as carried.
    pub language: u16,
    /// The untouched text bytes.
    pub value: Vec<u8>,
}

/// A QuickTime/3GPP user-data text atom.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UdtaText {
    /// The atom type (`©nam`, `©xyz`, `titl`, …).
    pub key: [u8; BOX_TYPE_SIZE],
    /// The language-tagged strings, in wire order.
    pub translations: Vec<UdtaTextTranslation>,
    /// The bytes after a plain (non-`©`) atom's text as read: the terminator
    /// and any padding after it, empty when the file omitted the terminator.
    ///
    /// The international form's translations each carry their own length, so
    /// this is unread there.
    pub plain_tail: Vec<u8>,
}

impl UdtaText {
    /// The first translation's text as UTF-8, when it is.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        core::str::from_utf8(&self.translations.first()?.value).ok()
    }

    fn body_len(&self) -> usize {
        if self.key[0] == super::COPYRIGHT_SIGN {
            self.translations
                .iter()
                .map(|translation| TRANSLATION_PREFIX_LEN + translation.value.len())
                .sum()
        } else {
            self.translations
                .first()
                .map_or(0, |translation| translation.value.len())
                + self.plain_tail.len()
        }
    }
}

impl Serialize for UdtaText {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "UdtaText")?;
        let mut cursor = write_box_header(buf, &self.key, need)?;
        if self.key[0] == super::COPYRIGHT_SIGN {
            for translation in &self.translations {
                let len =
                    broadcast_core::len::fit_u16(translation.value.len(), "udta text length")?;
                buf[cursor..cursor + U16_LEN].copy_from_slice(&len.to_be_bytes());
                cursor += U16_LEN;
                buf[cursor..cursor + U16_LEN].copy_from_slice(&translation.language.to_be_bytes());
                cursor += U16_LEN;
                buf[cursor..cursor + translation.value.len()].copy_from_slice(&translation.value);
                cursor += translation.value.len();
            }
        } else if let Some(translation) = self.translations.first() {
            buf[cursor..cursor + translation.value.len()].copy_from_slice(&translation.value);
            cursor += translation.value.len();
            buf[cursor..cursor + self.plain_tail.len()].copy_from_slice(&self.plain_tail);
            cursor += self.plain_tail.len();
        }
        Ok(cursor)
    }
}

/// A child of a `udta` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UdtaChild {
    /// A text atom.
    Text(UdtaText),
    /// A Nero chapter list.
    Chapters(Chpl),
    /// A 3GPP location box.
    Location(Loci),
    /// An iTunes `meta` with an `ilst`.
    Meta(Meta),
    /// A track kind (§8.10.4).
    Kind(crate::track_desc::KindBox),
    /// A label (§8.10.5).
    Label(crate::audio_boxes::LabelBox),
    /// Audio stream loudness (§12.2.7).
    Loudness(crate::audio_boxes::LoudnessBox),
    /// A track selection (§8.10.3).
    TrackSelection(crate::track_desc::TrackSelectionBox),
    /// A copyright declaration (§8.10.2).
    Copyright(crate::meta_track::CopyrightBox),
    /// A sub-track's information and definition (§8.13.3).
    SubTrack(crate::track_desc::SubTrackBox),
    /// Hint information (`hnti`, §9.1.4).
    HintInformation(Box<crate::hint::HintInformationBox>),
    /// Hint statistics (`hinf`, §9.1.5).
    HintStatistics(Box<crate::hint::HintStatisticsBox>),
    /// A 3GPP media classification (`clsf`, TS 26.244 table 8.8).
    Classification(crate::threegpp::MediaClassificationBox),
    /// A 3GPP collection name (`coll`, TS 26.244 table 8.12a).
    Collection(crate::threegpp::CollectionNameBox),
    /// 3GPP media keywords (`kywd`, TS 26.244 table 8.9).
    Keywords(crate::threegpp::KeywordsBox),
    /// A 3GPP media rating (`rtng`, TS 26.244 table 8.7).
    Rating(crate::threegpp::MediaRatingBox),
    /// A 3GPP user rating (`urat`, TS 26.244 table 8.12b).
    UserRating(crate::threegpp::UserRatingBox),
    /// A 3GPP thumbnail (`thmb`, TS 26.244 table 8.12c).
    Thumbnail(crate::threegpp::ThumbnailBox),
    /// 3GPP orientation information (`orie`, TS 26.244 table 8.12d).
    Orientation(crate::threegpp::OrientationInformationBox),
    /// An OMA DRM icon URI or info URL (`icnu`/`infu`,
    /// OMA-TS-DRM-DCF-V2_0_1 6.3.2.3.5, 6.3.2.3.6).
    OmaUri(crate::oma_drm::UriUserDataBox),
    /// An OMA DRM ContentID (`ccid`, DCF V2.1 5.2.4.3.1).
    OmaContentId(crate::oma_drm::ContentIdBox),
    /// An OMA DRM CoverURI or LyricsURI (`cvru`/`lrcu`, DCF V2.1 6.3.2.3).
    OmaDrmUri(crate::oma_drm::OmaUriBox),
    /// A GoPro GPMF telemetry stream (the `GPMF` atom).
    Gpmf(crate::gpmf::Gpmf),
    /// A GoPro camera-settings atom (`FIRM`, `LENS`, `CAME`, `MUID`).
    GoPro(super::gopro::GoProAtom),
    /// Any other child, preserved verbatim.
    Opaque(OpaqueBox),
}

impl Serialize for UdtaChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Text(text) => text.serialized_len(),
            Self::Chapters(chpl) => chpl.serialized_len(),
            Self::Location(loci) => loci.serialized_len(),
            Self::Meta(meta) => meta.serialized_len(),
            Self::Kind(kind) => kind.serialized_len(),
            Self::Label(label) => label.serialized_len(),
            Self::Loudness(loudness) => loudness.serialized_len(),
            Self::TrackSelection(selection) => selection.serialized_len(),
            Self::Copyright(copyright) => copyright.serialized_len(),
            Self::SubTrack(subtrack) => subtrack.serialized_len(),
            Self::HintInformation(hint) => hint.serialized_len(),
            Self::HintStatistics(statistics) => statistics.serialized_len(),
            Self::Classification(classification) => classification.serialized_len(),
            Self::Collection(collection) => collection.serialized_len(),
            Self::Keywords(keywords) => keywords.serialized_len(),
            Self::Rating(rating) => rating.serialized_len(),
            Self::UserRating(rating) => rating.serialized_len(),
            Self::Thumbnail(thumbnail) => thumbnail.serialized_len(),
            Self::Orientation(orientation) => orientation.serialized_len(),
            Self::OmaUri(uri) => uri.serialized_len(),
            Self::OmaContentId(id) => id.serialized_len(),
            Self::OmaDrmUri(uri) => uri.serialized_len(),
            Self::Gpmf(gpmf) => box_len(BOX_HEADER_MIN_SIZE + gpmf.serialized_len()),
            Self::GoPro(atom) => atom.serialized_len(),
            Self::Opaque(opaque) => opaque.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Text(text) => text.serialize_into(buf),
            Self::Chapters(chpl) => chpl.serialize_into(buf),
            Self::Location(loci) => loci.serialize_into(buf),
            Self::Meta(meta) => meta.serialize_into(buf),
            Self::Kind(kind) => kind.serialize_into(buf),
            Self::Label(label) => label.serialize_into(buf),
            Self::Loudness(loudness) => loudness.serialize_into(buf),
            Self::TrackSelection(selection) => selection.serialize_into(buf),
            Self::Copyright(copyright) => copyright.serialize_into(buf),
            Self::SubTrack(subtrack) => subtrack.serialize_into(buf),
            Self::HintInformation(hint) => hint.serialize_into(buf),
            Self::HintStatistics(statistics) => statistics.serialize_into(buf),
            Self::Classification(classification) => classification.serialize_into(buf),
            Self::Collection(collection) => collection.serialize_into(buf),
            Self::Keywords(keywords) => keywords.serialize_into(buf),
            Self::Rating(rating) => rating.serialize_into(buf),
            Self::UserRating(rating) => rating.serialize_into(buf),
            Self::Thumbnail(thumbnail) => thumbnail.serialize_into(buf),
            Self::Orientation(orientation) => orientation.serialize_into(buf),
            Self::OmaUri(uri) => uri.serialize_into(buf),
            Self::OmaContentId(id) => id.serialize_into(buf),
            Self::OmaDrmUri(uri) => uri.serialize_into(buf),
            Self::Gpmf(gpmf) => {
                let need = self.serialized_len();
                need_out(buf, need, "GPMF atom")?;
                let cursor = write_box_header(buf, &super::gopro::GPMF, need)?;
                Ok(cursor + gpmf.serialize_into(&mut buf[cursor..])?)
            }
            Self::GoPro(atom) => atom.serialize_into(buf),
            Self::Opaque(opaque) => opaque.serialize_into(buf),
        }
    }
}

/// The user data box (`udta`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Udta {
    /// The children, in wire order.
    pub children: Vec<UdtaChild>,
}

impl Udta {
    /// An empty `udta`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a text atom.
    pub fn push_text(&mut self, text: UdtaText) {
        self.children.push(UdtaChild::Text(text));
    }

    fn body_len(&self) -> usize {
        self.children.iter().map(Serialize::serialized_len).sum()
    }
}

impl<'a> ParseWith<'a> for Udta {
    type Limits = Limits;
    type Error = Error;

    fn parse_with(bytes: &'a [u8], limits: &Limits) -> Result<Self> {
        let item = crate::box_types::parse_box(bytes)?.0;
        if !item.header.box_type.is(&UDTA) {
            return Err(Error::UnexpectedBox { expected: "udta" });
        }
        Self::parse_body(item.body, limits)
    }
}

impl Udta {
    /// Parse a `udta` from its body.
    pub fn parse_body(body: &[u8], limits: &Limits) -> Result<Self> {
        Self::parse_body_notes(body, limits, None)
    }

    /// [`Udta::parse_body`], keeping a child whose typed parse fails as an
    /// opaque child of its own kind and reporting it through `notes`, so one
    /// unrepresentable atom costs that atom rather than the whole metadata
    /// tree. With no sink the parse is the strict one.
    pub(crate) fn parse_body_notes(
        body: &[u8],
        limits: &Limits,
        mut notes: Option<&mut crate::box_support::Notes<'_>>,
    ) -> Result<Self> {
        let mut children = Vec::new();
        for child in BoxIter::new(body) {
            let child = child?;
            let fourcc = child.four_cc();
            if child.to_end() || child.has_largesize() {
                let mut opaque = OpaqueBox::new(fourcc, child.payload().to_vec());
                opaque.to_end = child.to_end();
                opaque.largesize = child.has_largesize();
                children.push(UdtaChild::Opaque(opaque));
                continue;
            }
            let typed = match fourcc {
                CHPL => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        Chpl::parse_body(child.body).map(UdtaChild::Chapters)
                    })?
                }
                LOCI => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        Loci::parse_body(child.body).map(UdtaChild::Location)
                    })?
                }
                META => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        Meta::parse_body(child.body, limits).map(UdtaChild::Meta)
                    })?
                }
                crate::track_desc::KIND => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::track_desc::KindBox::parse_body(child.body).map(UdtaChild::Kind)
                    })?
                }
                crate::audio_boxes::LABL => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::audio_boxes::LabelBox::parse_body(child.body).map(UdtaChild::Label)
                    })?
                }
                crate::audio_boxes::LUDT => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::audio_boxes::LoudnessBox::parse_body(child.body)
                            .map(UdtaChild::Loudness)
                    })?
                }
                crate::track_desc::STRK => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::track_desc::SubTrackBox::parse_body(child.body)
                            .map(UdtaChild::SubTrack)
                    })?
                }
                crate::meta_track::CPRT => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::meta_track::CopyrightBox::parse_body(child.body)
                            .map(UdtaChild::Copyright)
                    })?
                }
                crate::track_desc::TSEL => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::track_desc::TrackSelectionBox::parse_body(child.body)
                            .map(UdtaChild::TrackSelection)
                    })?
                }
                crate::hint::HNTI => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::hint::HintInformationBox::parse_body(child.body)
                            .map(|boxed| UdtaChild::HintInformation(Box::new(boxed)))
                    })?
                }
                crate::hint::HINF => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::hint::HintStatisticsBox::parse_body(child.body)
                            .map(|boxed| UdtaChild::HintStatistics(Box::new(boxed)))
                    })?
                }
                crate::threegpp::CLSF => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::threegpp::MediaClassificationBox::parse_body(child.body)
                            .map(UdtaChild::Classification)
                    })?
                }
                crate::threegpp::COLL => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::threegpp::CollectionNameBox::parse_body(child.body)
                            .map(UdtaChild::Collection)
                    })?
                }
                crate::threegpp::KYWD => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::threegpp::KeywordsBox::parse_body(child.body)
                            .map(UdtaChild::Keywords)
                    })?
                }
                crate::threegpp::RTNG => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::threegpp::MediaRatingBox::parse_body(child.body)
                            .map(UdtaChild::Rating)
                    })?
                }
                crate::threegpp::URAT => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::threegpp::UserRatingBox::parse_body(child.body)
                            .map(UdtaChild::UserRating)
                    })?
                }
                crate::threegpp::THMB => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::threegpp::ThumbnailBox::parse_body(child.body)
                            .map(UdtaChild::Thumbnail)
                    })?
                }
                crate::threegpp::ORIE => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::threegpp::OrientationInformationBox::parse_body(child.body)
                            .map(UdtaChild::Orientation)
                    })?
                }
                crate::oma_drm::CCID => match crate::oma_drm::ContentIdBox::parse(child.bytes) {
                    Ok(typed) => Some(UdtaChild::OmaContentId(typed)),
                    Err(err) => {
                        note_opaque(child.bytes, notes.as_deref_mut(), err);
                        None
                    }
                },
                crate::oma_drm::CVRU | crate::oma_drm::LRCU => {
                    let kind = if fourcc == crate::oma_drm::CVRU {
                        crate::oma_drm::UriBoxKind::Cover
                    } else {
                        crate::oma_drm::UriBoxKind::Lyrics
                    };
                    match crate::oma_drm::OmaUriBox::parse_body(kind, child.body) {
                        Ok(typed) => Some(UdtaChild::OmaDrmUri(typed)),
                        Err(err) => {
                            note_opaque(child.bytes, notes.as_deref_mut(), err);
                            None
                        }
                    }
                }
                crate::oma_drm::ICNU | crate::oma_drm::INFU => {
                    let kind = if fourcc == crate::oma_drm::ICNU {
                        crate::oma_drm::UriUserDataKind::IconUri
                    } else {
                        crate::oma_drm::UriUserDataKind::InfoUrl
                    };
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        crate::oma_drm::UriUserDataBox::parse_body(kind, child.body)
                            .map(UdtaChild::OmaUri)
                    })?
                }
                super::gopro::GPMF => Some(UdtaChild::Gpmf(crate::gpmf::Gpmf::parse_body_limited(
                    child.body,
                    &crate::gpmf::GpmfLimits::from_limits(limits, child.body.len()),
                ))),
                super::gopro::FIRM
                | super::gopro::LENS
                | super::gopro::CAME
                | super::gopro::MUID => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        super::gopro::GoProAtom::parse_body(fourcc, child.body)
                            .map(UdtaChild::GoPro)
                    })?
                }
                _ if super::is_text_key(&fourcc) => {
                    crate::box_support::keep_or_note(child.bytes, notes.as_deref_mut(), |_| {
                        parse_text(fourcc, child.body).map(UdtaChild::Text)
                    })?
                }
                _ => None,
            };
            // A typed child that would not write its own bytes back — a
            // dropped tail, a re-derived count — is kept opaque instead, so a
            // rewrite stays exact.
            let typed = match typed {
                Some(value) if reproduces(&value, &child) => Some(value),
                Some(_) => {
                    if let Some(notes) = notes.as_deref_mut() {
                        notes.not_reproducible(child.bytes);
                    }
                    None
                }
                None => None,
            };
            let parsed = typed.unwrap_or_else(|| {
                let mut opaque = OpaqueBox::new(fourcc, child.payload().to_vec());
                opaque.to_end = child.to_end();
                opaque.largesize = child.has_largesize();
                UdtaChild::Opaque(opaque)
            });
            children.push(parsed);
        }
        Ok(Self { children })
    }
}

fn note_opaque(bytes: &[u8], notes: Option<&mut crate::box_support::Notes<'_>>, err: Error) {
    if let Some(notes) = notes {
        notes.unrepresentable(bytes, &err);
    }
}

/// Whether a typed `udta` child writes back the type and body it parsed. The
/// header form (`size == 0`, `size == 1` + `largesize`) is carried by the
/// opaque child instead, so only the four-CC and the bytes after the header
/// are compared.
fn reproduces(parsed: &UdtaChild, child: &crate::box_types::BoxItem<'_>) -> bool {
    if matches!(parsed, UdtaChild::Opaque(_)) {
        return true;
    }
    let Ok(bytes) = parsed.try_to_bytes() else {
        return false;
    };
    let Some(body) = bytes.get(BOX_HEADER_MIN_SIZE..) else {
        return false;
    };
    if bytes.get(crate::box_types::BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE)
        != child
            .bytes
            .get(crate::box_types::BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE)
    {
        return false;
    }
    child.bytes.get(child.header.header_size()..) == Some(body)
}

/// Parse a text atom body: QuickTime international text for a `©`-prefixed
/// type, a null-terminated string for a plain one.
fn parse_text(key: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<UdtaText> {
    if key[0] == super::COPYRIGHT_SIGN {
        parse_international_text(key, body)
    } else {
        let (text, tail) = body.split_at(crate::threegpp::text_len(body));
        // Only zero padding after the terminator is carried; any other
        // trailing byte means this is not a plain text atom (a language-tagged
        // 3GPP form, say), so the tail is cut to the terminator and the atom
        // stays opaque because it does not reproduce.
        let tail = if tail.iter().all(|byte| *byte == 0) {
            tail
        } else {
            &tail[..tail.len().min(1)]
        };
        Ok(UdtaText {
            key,
            translations: alloc::vec![UdtaTextTranslation {
                language: 0,
                value: text.to_vec(),
            }],
            plain_tail: tail.to_vec(),
        })
    }
}

fn parse_international_text(key: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<UdtaText> {
    let mut translations = Vec::new();
    let mut cursor = 0usize;
    while cursor < body.len() {
        need_in(body, cursor + TRANSLATION_PREFIX_LEN, "udta text prefix")?;
        let len = usize::from(Reader::at(body, cursor).u16("u16 field")?);
        let language = Reader::at(body, cursor + U16_LEN).u16("u16 field")?;
        let start = cursor + TRANSLATION_PREFIX_LEN;
        let end = start
            .checked_add(len)
            .ok_or(Error::InvalidInput("udta text length overflows"))?;
        need_in(body, end, "udta text")?;
        translations.push(UdtaTextTranslation {
            language,
            value: body[start..end].to_vec(),
        });
        cursor = end;
    }
    if translations.is_empty() {
        return Err(Error::InvalidInput("udta text atom carries no string"));
    }
    Ok(UdtaText {
        key,
        translations,
        plain_tail: Vec::new(),
    })
}

impl Serialize for Udta {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Udta")?;
        let mut cursor = write_box_header(buf, &UDTA, need)?;
        for child in &self.children {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

impl UdtaTextTranslation {
    /// A string of the 16-bit `language` code.
    #[must_use]
    pub fn new(language: u16, value: Vec<u8>) -> Self {
        Self { language, value }
    }
}

impl UdtaText {
    /// An atom `key` (`©nam`, `titl`, …) holding `translations`; a plain atom keeps the first
    /// translation's bytes followed by `plain_tail` (its terminator and padding).
    #[must_use]
    pub fn new(
        key: [u8; BOX_TYPE_SIZE],
        translations: Vec<UdtaTextTranslation>,
        plain_tail: Vec<u8>,
    ) -> Self {
        Self {
            key,
            translations,
            plain_tail,
        }
    }
}
