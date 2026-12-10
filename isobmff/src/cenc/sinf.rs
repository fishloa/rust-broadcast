use super::*;

// frma — Original Format Box (ISO/IEC 14496-12:2026 §13.4.3)
// ---------------------------------------------------------------------------

pub(super) const FRMA: [u8; crate::box_types::BOX_TYPE_SIZE] = *b"frma";

/// Original Format Box (`frma`) — §13.4.3.
///
/// Identifies the original (unprotected) codec Four-CC that the protection scheme
/// encrypts (e.g. `avc1`, `mp4a`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct OriginalFormatBox {
    /// The original sample entry four-character code before protection (ISO/IEC 14496-12:2026 §13.4.3). (ISO/IEC 14496-12:2026 §13.4.3.)
    pub data_format: [u8; crate::box_types::BOX_TYPE_SIZE],
}

impl<'a> Parse<'a> for OriginalFormatBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + crate::box_types::BOX_TYPE_SIZE,
            "frma",
        )?;
        if bytes[crate::box_types::BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != FRMA {
            return Err(Error::InvalidInput("expected frma"));
        }
        let mut df = [0u8; crate::box_types::BOX_TYPE_SIZE];
        df.copy_from_slice(
            &bytes[BOX_HEADER_MIN_SIZE..BOX_HEADER_MIN_SIZE + crate::box_types::BOX_TYPE_SIZE],
        );
        Ok(Self { data_format: df })
    }
}

impl Serialize for OriginalFormatBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + crate::box_types::BOX_TYPE_SIZE
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "OriginalFormatBox")?;
        buf[..core::mem::size_of::<u32>()].copy_from_slice(&(need as u32).to_be_bytes());
        buf[core::mem::size_of::<u32>()..BOX_HEADER_MIN_SIZE].copy_from_slice(&FRMA);
        buf[BOX_HEADER_MIN_SIZE..BOX_HEADER_MIN_SIZE + crate::box_types::BOX_TYPE_SIZE]
            .copy_from_slice(&self.data_format);
        Ok(need)
    }
}

// ---------------------------------------------------------------------------
// schm — Scheme Type Box (ISO/IEC 14496-12:2026 §13.4.6)
// ---------------------------------------------------------------------------

/// Scheme Type Box (`schm`) — §13.4.6.
///
/// Identifies the protection scheme (e.g. `cenc`), version, and URI.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SchemeTypeBox {
    /// The FullBox version byte carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §13.4.6.)
    pub version: u8,
    /// The FullBox flags carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §13.4.6.)
    pub flags: u32,
    /// The four-character protection scheme identifier, such as `cenc`. (ISO/IEC 14496-12:2026 §13.4.6.)
    pub scheme_type: [u8; crate::box_types::BOX_TYPE_SIZE],
    /// The protection scheme version, split into 16-bit major and minor numbers. (ISO/IEC 14496-12:2026 §13.4.6.)
    pub scheme_version: u32,
    /// The scheme URI carried as a null-terminated string. (ISO/IEC 14496-12:2026 §13.4.6.)
    pub scheme_uri: Option<Vec<u8>>,
    /// Bytes after `scheme_version` when the `scheme_uri` flag is clear, as
    /// read, so the box writes back to its own bytes.
    pub trailing: Vec<u8>,
}

impl SchemeTypeBox {
    /// The registered restricted scheme type, or `Other` for a protection
    /// scheme ([`broadcast_core::cenc::CencScheme`]) or a scheme from a document this crate does not
    /// hold.
    #[must_use]
    pub fn restricted_scheme(&self) -> crate::registered::RestrictedSchemeType {
        crate::registered::RestrictedSchemeType::from_fourcc(self.scheme_type)
    }

    /// Parse a `schm` box from FullBox body bytes.
    pub fn parse_body(bytes: &[u8], _version: u8, flags: u32) -> Result<Self> {
        need_in(bytes, AUX_INFO_LEN, "schm body")?;
        let mut scheme_type = [0u8; crate::box_types::BOX_TYPE_SIZE];
        scheme_type.copy_from_slice(&bytes[0..crate::box_types::BOX_TYPE_SIZE]);
        let scheme_version =
            Reader::at(bytes, crate::box_types::BOX_TYPE_SIZE).u32("scheme_version")?;
        let rest = bytes[AUX_INFO_LEN..].to_vec();
        let (scheme_uri, trailing) = if (flags & SCHM_FLAG_HAS_SCHEME_URI) != 0 {
            (Some(rest), Vec::new())
        } else {
            (None, rest)
        };
        Ok(Self {
            version: _version,
            flags,
            scheme_type,
            scheme_version,
            scheme_uri,
            trailing,
        })
    }
}

impl Serialize for SchemeTypeBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + AUX_INFO_LEN;
        if let Some(ref uri) = self.scheme_uri {
            n += uri.len();
        }
        n += self.trailing.len();
        crate::box_types::box_len(n)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SchemeTypeBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"schm",
            need,
            self.version,
            self.flags,
            false,
        )?;
        buf[c..c + crate::box_types::BOX_TYPE_SIZE].copy_from_slice(&self.scheme_type);
        c += crate::box_types::BOX_TYPE_SIZE;
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&self.scheme_version.to_be_bytes());
        c += core::mem::size_of::<u32>();
        if let Some(ref uri) = self.scheme_uri {
            buf[c..c + uri.len()].copy_from_slice(uri);
            c += uri.len();
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        c += self.trailing.len();
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// schi — Scheme Information Box (ISO/IEC 14496-12:2026 §13.4.7)
// ---------------------------------------------------------------------------

/// Scheme Information Box (`schi`) — §13.4.7.
///
/// Container box for scheme-specific data (e.g. `tenc` inside `schi`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SchemeInformationBox {
    /// The Track Encryption Box when the scheme uses it, held as a typed value. (ISO/IEC 14496-12:2026 §13.4.7.)
    pub tenc: Option<TrackEncryptionBox>,
    /// The stereoscopic-video scheme box (§13.5.4.2), when `scheme_type` is
    /// `stvi`.
    pub stvi: Option<crate::track_desc::StereoVideoBox>,
    /// The sample-packing information box (§13.5.6.2), when `scheme_type` is
    /// `spkt`.
    pub spki: Option<crate::scheme::SamplePackingInformationBox>,
    /// Additional child boxes in wire order, preserved for a byte-exact rewrite. (ISO/IEC 14496-12:2026 §13.4.7.)
    pub extra_boxes: Vec<crate::box_support::OpaqueBox>,
}

impl SchemeInformationBox {
    /// The OMA DRM key management box (`odkm`, OMA-TS-DRM-DCF-V2_0_1 7.1.3)
    /// an OMA PDCF track's `schi` carries, read from the carried children.
    #[must_use]
    pub fn oma_kms(&self) -> Option<crate::oma_drm::KmsBox> {
        self.extra_boxes
            .iter()
            .find(|b| b.box_type == crate::oma_drm::ODKM)
            .and_then(|b| {
                let mut whole = alloc::vec![0u8; b.serialized_len()];
                b.serialize_into(&mut whole).ok()?;
                crate::oma_drm::KmsBox::parse(&whole).ok()
            })
    }
}

impl SchemeInformationBox {
    fn typed_extra<T>(&self, fourcc: [u8; crate::box_types::BOX_TYPE_SIZE]) -> Option<T>
    where
        T: for<'b> Parse<'b, Error = Error> + Serialize<Error = Error>,
    {
        self.extra_boxes
            .iter()
            .filter(|b| b.box_type == fourcc)
            .find_map(crate::box_support::typed_child)
    }

    /// The PIFF Track Encryption box (PIFF 1.1 5.3.3) a `piff`-scheme
    /// track's `schi` carries, read from the carried children.
    #[must_use]
    pub fn piff_track_encryption(&self) -> Option<crate::piff::PiffTrackEncryptionBox> {
        self.typed_extra(crate::box_types::UUID)
    }

    /// The Adobe DRM key management system box (`adkm`, F4V 10.1
    /// 2.8.8.8.1) an `adkm`-scheme track's `schi` carries.
    #[must_use]
    pub fn adobe_kms(&self) -> Option<crate::adobe::AdobeKmsBox> {
        self.typed_extra(crate::adobe::ADKM)
    }

    /// The ISMACryp key management system box (`iKMS`, ISMA E&A 1.1 9.2.2).
    #[must_use]
    pub fn isma_kms(&self) -> Option<crate::isma::KmsBox> {
        self.typed_extra(crate::isma::IKMS)
    }

    /// The ISMACryp sample format box (`iSFM`, ISMA E&A 1.1 9.2.2).
    #[must_use]
    pub fn isma_sample_format(&self) -> Option<crate::isma::SampleFormatBox> {
        self.typed_extra(crate::isma::ISFM)
    }

    /// The ISMACryp salt box (`iSLT`, ISMA E&A 1.1 9.2.2).
    #[must_use]
    pub fn isma_salt(&self) -> Option<crate::isma::SaltBox> {
        self.typed_extra(crate::isma::ISLT)
    }
}

impl<'a> Parse<'a> for SchemeInformationBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE, "schi")?;
        let body = crate::box_types::parse_box(bytes)?.0.body;
        let mut tenc = None;
        let mut stvi = None;
        let mut spki = None;
        let mut extra_boxes = Vec::new();
        let mut off = 0usize;
        while off + crate::box_types::BOX_HEADER_MIN_SIZE <= body.len() {
            let sz = Reader::at(body, off).u32("sz")? as usize;
            if sz < crate::box_types::BOX_HEADER_MIN_SIZE {
                break;
            }
            let end = off.saturating_add(sz).min(body.len());
            let boxtype = Reader::at(body, off + crate::box_types::BOX_TYPE_SIZE)
                .u32("boxtype")?
                .to_be_bytes();
            if &boxtype == b"tenc" {
                tenc = Some(TrackEncryptionBox::parse_box(&body[off..end])?);
            } else if &boxtype == b"stvi" {
                stvi = Some(crate::track_desc::StereoVideoBox::parse(&body[off..end])?);
            } else if &boxtype == b"spki" {
                spki = Some(crate::scheme::SamplePackingInformationBox::parse(
                    &body[off..end],
                )?);
            } else {
                extra_boxes.push(crate::box_support::OpaqueBox {
                    box_type: boxtype,
                    data: body[off + crate::box_types::BOX_HEADER_MIN_SIZE..end].to_vec(),
                    to_end: false,
                    largesize: false,
                });
            }
            off = off.saturating_add(sz);
        }
        Ok(Self {
            tenc,
            stvi,
            spki,
            extra_boxes,
        })
    }
}

impl Serialize for SchemeInformationBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE;
        if let Some(ref t) = self.tenc {
            n += t.serialized_len();
        }
        if let Some(ref t) = self.stvi {
            n += t.serialized_len();
        }
        if let Some(ref t) = self.spki {
            n += t.serialized_len();
        }
        for b in &self.extra_boxes {
            n += b.serialized_len();
        }
        crate::box_types::box_len(n)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SchemeInformationBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_box_header(buf, b"schi", need)?;
        if let Some(ref t) = self.tenc {
            c += t.serialize_into(&mut buf[c..])?;
        }
        if let Some(ref t) = self.stvi {
            c += t.serialize_into(&mut buf[c..])?;
        }
        if let Some(ref t) = self.spki {
            c += t.serialize_into(&mut buf[c..])?;
        }
        for b in &self.extra_boxes {
            c += b.serialize_into(&mut buf[c..])?;
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// sinf — Protection Scheme Information Box (ISO/IEC 14496-12:2026 §13.4.2)
// ---------------------------------------------------------------------------

/// Four-CC of the Protection Scheme Information Box (`sinf`, ISO/IEC 14496-12:2026 §13.4.2).
pub const SINF: [u8; 4] = *b"sinf";

/// Bytes of a box's 32-bit `size` field (ISO/IEC 14496-12:2026 §4.2).
pub(super) const BOX_SIZE_FIELD_LEN: usize = 4;

/// A protected `encv` entry's child boxes start after the `VisualSampleEntry`
/// fixed part: 8 bytes of box header plus the 78 bytes §12.1.3 defines.
pub(super) const ENCV_CHILD_OFFSET: usize = crate::box_types::BOX_HEADER_MIN_SIZE
    + crate::sample_entries::VisualSampleEntryFields::serialized_len();

/// A protected `enca` entry's child boxes start after the `AudioSampleEntry`
/// fixed part: 8 bytes of box header plus the 28 bytes §12.2.3 defines.
pub(super) const ENCA_CHILD_OFFSET: usize =
    crate::box_types::BOX_HEADER_MIN_SIZE + crate::quicktime::sound::V0_FIXED_LEN;

/// A protected sample entry's `sinf` child, from the entry's own box bytes.
///
/// A CENC-protected track renames its sample entry's four-CC to `encv`
/// (visual) or `enca` (audio) and keeps the codec's configuration as children
/// followed by `sinf` (§13.4.1). The fixed part's length is therefore still the
/// wrapped entry's, and this is the one place that knows where its children
/// start.
#[must_use]
pub fn sinf_of_sample_entry(entry: &[u8]) -> Option<&[u8]> {
    let start =
        match entry.get(crate::box_types::BOX_TYPE_SIZE..2 * crate::box_types::BOX_TYPE_SIZE)? {
            b"encv" => ENCV_CHILD_OFFSET,
            b"enca" => ENCA_CHILD_OFFSET,
            _ => return None,
        };
    let region = entry.get(start..)?;
    crate::box_types::BoxIter::new(region)
        .filter_map(|item| item.ok())
        .find(|item| item.header.box_type.is(&SINF))
        .map(|item| item.bytes)
}

/// Reconstruct the cleartext sample entry a protected `encv`/`enca` entry
/// wraps (ISO/IEC 14496-12:2026 §13.4.1): rename the four-CC back to the
/// `frma` original format and drop the `sinf` child.
///
/// Returns `None` for an entry that is not `encv`/`enca`, carries no `sinf`,
/// or whose `sinf` has no valid `frma`/box layout.
#[must_use]
pub fn clear_sample_entry(entry: &[u8]) -> Option<Vec<u8>> {
    let child_start =
        match entry.get(crate::box_types::BOX_TYPE_SIZE..2 * crate::box_types::BOX_TYPE_SIZE)? {
            b"encv" => ENCV_CHILD_OFFSET,
            b"enca" => ENCA_CHILD_OFFSET,
            _ => return None,
        };
    let sinf = sinf_of_sample_entry(entry)?;
    let parsed = ProtectionSchemeInfoBox::parse(sinf).ok()?;
    let original = parsed.original_format?.data_format;
    let region = entry.get(child_start..)?;
    let item = crate::box_types::BoxIter::new(region)
        .filter_map(|item| item.ok())
        .find(|item| item.four_cc() == SINF)?;
    let start = child_start.checked_add(item.start)?;
    let end = child_start.checked_add(item.end)?;
    if start < crate::box_types::BOX_HEADER_MIN_SIZE || end > entry.len() || end < start {
        return None;
    }
    let mut out = Vec::with_capacity(entry.len().saturating_sub(end - start));
    out.extend_from_slice(&entry[..start]);
    out.extend_from_slice(&entry[end..]);
    out.get_mut(crate::box_types::BOX_TYPE_OFFSET..2 * crate::box_types::BOX_TYPE_SIZE)?
        .copy_from_slice(&original);
    let size = u32::try_from(out.len()).ok()?;
    out.get_mut(..BOX_SIZE_FIELD_LEN)?
        .copy_from_slice(&size.to_be_bytes());
    Some(out)
}

/// Where one `sinf` child sat on the wire, so a rewrite keeps the order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SinfChild {
    /// The typed `frma`, written from [`ProtectionSchemeInfoBox::original_format`].
    OriginalFormat,
    /// The typed `schm`, written from [`ProtectionSchemeInfoBox::scheme_type`].
    SchemeType,
    /// The typed `schi`, written from [`ProtectionSchemeInfoBox::scheme_info`].
    SchemeInfo,
    /// One entry of [`ProtectionSchemeInfoBox::extra_boxes`].
    Extra(usize),
    /// A second `frma`, `schm` or `schi`, kept as read.
    Repeat(Vec<u8>),
    /// The typed ONVIF `cstb` child.
    CorrectStart,
}

/// Protection Scheme Information Box (`sinf`) — §13.4.2.
///
/// The first `frma`, `schm` and `schi` are typed; a parsed box writes its
/// children back in the order it read them, each typed one from its field, so
/// editing a field changes the output. A repeated `frma`/`schm`/`schi` is kept
/// as read, and bytes after the last child the walk can frame are kept as
/// [`trailing`](Self::trailing).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ProtectionSchemeInfoBox {
    /// The first `frma` child, when present.
    pub original_format: Option<OriginalFormatBox>,
    /// The first `schm` child, when present.
    pub scheme_type: Option<SchemeTypeBox>,
    /// The first `schi` child, when present.
    pub scheme_info: Option<SchemeInformationBox>,
    /// The ONVIF `cstb` child, when present.
    pub correct_start_time: Option<crate::onvif_export::CorrectStartTimeBox>,
    /// Unmodelled `sinf` children, kept for a byte-exact rewrite.
    pub extra_boxes: Vec<crate::box_support::OpaqueBox>,
    #[cfg_attr(feature = "serde", serde(skip))]
    order: Vec<SinfChild>,
    #[cfg_attr(feature = "serde", serde(skip))]
    trailing: Box<[u8]>,
}

impl ProtectionSchemeInfoBox {
    /// Build an `sinf` from its children, written as `frma`, `schm`, `schi`,
    /// then `extra_boxes`.
    #[must_use]
    pub fn new(
        original_format: Option<OriginalFormatBox>,
        scheme_type: Option<SchemeTypeBox>,
        scheme_info: Option<SchemeInformationBox>,
        extra_boxes: Vec<crate::box_support::OpaqueBox>,
    ) -> Self {
        Self {
            original_format,
            scheme_type,
            scheme_info,
            correct_start_time: None,
            extra_boxes,
            order: Vec::new(),
            trailing: Box::default(),
        }
    }

    /// The bytes after the last child the walk could frame.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The children to write, in order: those read, in wire order, then any
    /// field set or extra box added since.
    fn write_order(&self) -> Vec<&SinfChild> {
        const CANONICAL: [SinfChild; 4] = [
            SinfChild::OriginalFormat,
            SinfChild::SchemeType,
            SinfChild::SchemeInfo,
            SinfChild::CorrectStart,
        ];
        let mut out: Vec<&SinfChild> = self.order.iter().collect();
        for slot in &CANONICAL {
            if !self.order.contains(slot) {
                out.push(slot);
            }
        }
        out
    }

    fn extras_after_order(&self) -> &[crate::box_support::OpaqueBox] {
        let listed = self
            .order
            .iter()
            .filter(|slot| matches!(slot, SinfChild::Extra(_)))
            .count();
        self.extra_boxes.get(listed..).unwrap_or_default()
    }

    fn child_len(&self, slot: &SinfChild) -> usize {
        match slot {
            SinfChild::OriginalFormat => self
                .original_format
                .as_ref()
                .map_or(0, Serialize::serialized_len),
            SinfChild::SchemeType => self
                .scheme_type
                .as_ref()
                .map_or(0, Serialize::serialized_len),
            SinfChild::SchemeInfo => self
                .scheme_info
                .as_ref()
                .map_or(0, Serialize::serialized_len),
            SinfChild::CorrectStart => self
                .correct_start_time
                .as_ref()
                .map_or(0, Serialize::serialized_len),
            SinfChild::Extra(index) => self
                .extra_boxes
                .get(*index)
                .map_or(0, Serialize::serialized_len),
            SinfChild::Repeat(bytes) => bytes.len(),
        }
    }

    fn write_child(&self, slot: &SinfChild, buf: &mut [u8]) -> Result<usize> {
        match slot {
            SinfChild::OriginalFormat => self
                .original_format
                .as_ref()
                .map_or(Ok(0), |child| child.serialize_into(buf)),
            SinfChild::SchemeType => self
                .scheme_type
                .as_ref()
                .map_or(Ok(0), |child| child.serialize_into(buf)),
            SinfChild::SchemeInfo => self
                .scheme_info
                .as_ref()
                .map_or(Ok(0), |child| child.serialize_into(buf)),
            SinfChild::CorrectStart => self
                .correct_start_time
                .as_ref()
                .map_or(Ok(0), |child| child.serialize_into(buf)),
            SinfChild::Extra(index) => self
                .extra_boxes
                .get(*index)
                .map_or(Ok(0), |child| child.serialize_into(buf)),
            SinfChild::Repeat(bytes) => {
                buf[..bytes.len()].copy_from_slice(bytes);
                Ok(bytes.len())
            }
        }
    }
}

impl<'a> Parse<'a> for ProtectionSchemeInfoBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE, "sinf")?;
        let body = crate::box_types::parse_box(bytes)?.0.body;

        let mut off = 0usize;
        let mut original_format = None;
        let mut scheme_type = None;
        let mut scheme_info = None;
        let mut correct_start_time = None;
        let mut extra_boxes = Vec::new();
        let mut order = Vec::new();

        while off + crate::box_types::BOX_HEADER_MIN_SIZE <= body.len() {
            let sz = Reader::at(body, off).u32("sz")? as usize;
            if sz < crate::box_types::BOX_HEADER_MIN_SIZE {
                break;
            }
            // A declared size past the buffer ends parsing here rather than
            // wrapping on a narrow target (r05-C2).
            let Some(box_end) = off.checked_add(sz) else {
                break;
            };
            if box_end > body.len() {
                break;
            }
            let end = box_end;
            let child = &body[off..end];
            let boxtype = Reader::at(body, off + crate::box_types::BOX_TYPE_SIZE)
                .u32("boxtype")?
                .to_be_bytes();
            let slot = match &boxtype {
                b"frma" if original_format.is_none() => {
                    original_format = Some(OriginalFormatBox::parse(child)?);
                    SinfChild::OriginalFormat
                }
                b"schm" if scheme_type.is_none() => {
                    let full_end = off + BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;
                    if sz < BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE || end < full_end {
                        return Err(Error::BufferTooShort(BufferTooShort::new(
                            full_end,
                            body.len(),
                            "sinf (schm)",
                        )));
                    }
                    let full = &body[off + BOX_HEADER_MIN_SIZE..full_end];
                    scheme_type = Some(SchemeTypeBox::parse_body(
                        &body[full_end..end],
                        full[0],
                        fullbox_flags(full),
                    )?);
                    SinfChild::SchemeType
                }
                b"schi" if scheme_info.is_none() => {
                    scheme_info = Some(SchemeInformationBox::parse(child)?);
                    SinfChild::SchemeInfo
                }
                b"cstb" if correct_start_time.is_none() => {
                    if let Ok(typed) = crate::onvif_export::CorrectStartTimeBox::parse(child) {
                        correct_start_time = Some(typed);
                        SinfChild::CorrectStart
                    } else {
                        extra_boxes.push(crate::box_support::OpaqueBox {
                            box_type: boxtype,
                            data: body[off + BOX_HEADER_MIN_SIZE..end].to_vec(),
                            to_end: false,
                            largesize: false,
                        });
                        SinfChild::Extra(extra_boxes.len() - 1)
                    }
                }
                b"frma" | b"schm" | b"schi" | b"cstb" => SinfChild::Repeat(child.to_vec()),
                _ => {
                    extra_boxes.push(crate::box_support::OpaqueBox {
                        box_type: boxtype,
                        data: body[off + crate::box_types::BOX_HEADER_MIN_SIZE..end].to_vec(),
                        to_end: false,
                        largesize: false,
                    });
                    SinfChild::Extra(extra_boxes.len() - 1)
                }
            };
            order.push(slot);
            off = end;
        }
        Ok(Self {
            original_format,
            scheme_type,
            scheme_info,
            correct_start_time,
            extra_boxes,
            order,
            trailing: body[off..].into(),
        })
    }
}

impl Serialize for ProtectionSchemeInfoBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let children: usize = self
            .write_order()
            .into_iter()
            .map(|slot| self.child_len(slot))
            .sum();
        let extras: usize = self
            .extras_after_order()
            .iter()
            .map(Serialize::serialized_len)
            .sum();
        crate::box_types::box_len(BOX_HEADER_MIN_SIZE + children + extras + self.trailing.len())
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ProtectionSchemeInfoBox")?;
        let mut c = crate::box_types::write_box_header(buf, b"sinf", need)?;
        for slot in self.write_order() {
            c += self.write_child(slot, &mut buf[c..])?;
        }
        for extra in self.extras_after_order() {
            c += extra.serialize_into(&mut buf[c..])?;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        c += self.trailing.len();
        Ok(c)
    }
}

