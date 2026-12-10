use super::*;

// Object-descriptor family — ISO/IEC 14496-1:2010 §7.2.6.2 to §7.2.6.4
// ---------------------------------------------------------------------------

/// The class tag of a descriptor — ISO/IEC 14496-1:2010 §7.2.2.2 Table 1.
///
/// The table registers every tag from `0x00` to `0xFF`; the variants this
/// crate names are the union of the tags an `esds` (`§7.2.6.5`), an `iods`
/// (`ISO/IEC 14496-14:2003 §5.1`) or an OD track (`§7.2.6.3`, `§7.2.6.4`)
/// can carry. Every other value is carried as [`DescriptorTag::Other`] so a
/// private or reserved tag round-trips unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum DescriptorTag {
    /// `0x01` `ObjectDescrTag`.
    ObjectDescriptor,
    /// `0x02` `InitialObjectDescrTag`.
    InitialObjectDescriptor,
    /// `0x03` `ES_DescrTag`.
    ESDescriptor,
    /// `0x04` `DecoderConfigDescrTag`.
    DecoderConfig,
    /// `0x05` `DecSpecificInfoTag`.
    DecoderSpecificInfo,
    /// `0x06` `SLConfigDescrTag`.
    SLConfig,
    /// `0x07` `ContentIdentDescrTag`.
    ContentIdentification,
    /// `0x08` `SupplContentIdentDescrTag`.
    SupplementaryContentIdentification,
    /// `0x09` `IPI_DescrPointerTag`.
    IpiPointer,
    /// `0x0A` `IPMP_DescrPointerTag`.
    IpmpPointer,
    /// `0x0B` `IPMP_DescrTag`.
    Ipmp,
    /// `0x0C` `QoS_DescrTag`.
    Qos,
    /// `0x0D` `RegistrationDescrTag`.
    Registration,
    /// `0x0E` `ES_ID_IncTag`.
    EsIdInc,
    /// `0x0F` `ES_ID_RefTag`.
    EsIdRef,
    /// `0x10` `MP4_IOD_Tag`.
    Mp4InitialObjectDescriptor,
    /// `0x11` `MP4_OD_Tag`.
    Mp4ObjectDescriptor,
    /// `0x12` `IPL_DescrPointerRefTag`.
    IplPointerRef,
    /// `0x13` `ExtensionProfileLevelDescrTag`.
    ExtensionProfileLevel,
    /// `0x14` `profileLevelIndicationIndexDescrTag`.
    ProfileLevelIndicationIndex,
    /// `0x40` `ContentClassificationDescrTag`.
    ContentClassification,
    /// `0x41` `KeyWordDescrTag`.
    Keyword,
    /// `0x42` `RatingDescrTag`.
    Rating,
    /// `0x43` `LanguageDescrTag`.
    Language,
    /// `0x44` `ShortTextualDescrTag`.
    ShortTextual,
    /// `0x45` `ExpandedTextualDescrTag`.
    ExpandedTextual,
    /// `0x46` `ContentCreatorNameDescrTag`.
    ContentCreatorName,
    /// `0x47` `ContentCreationDateDescrTag`.
    ContentCreationDate,
    /// `0x48` `OCICreatorNameDescrTag`.
    OciCreatorName,
    /// `0x49` `OCICreationDateDescrTag`.
    OciCreationDate,
    /// `0x4A` `SmpteCameraPositionDescrTag`.
    SmpteCameraPosition,
    /// `0x4B` `SegmentDescrTag`.
    Segment,
    /// `0x4C` `MediaTimeDescrTag`.
    MediaTime,
    /// `0x60` `IPMP_ToolsListDescrTag`.
    IpmpToolsList,
    /// `0x61` `IPMP_ToolTag`.
    IpmpTool,
    /// `0x62` `M4MuxTimingDescrTag`.
    M4MuxTiming,
    /// `0x63` `M4MuxCodeTableDescrTag`.
    M4MuxCodeTable,
    /// `0x64` `ExtSLConfigDescrTag`.
    ExtendedSlConfig,
    /// `0x65` `M4MuxBufferSizeDescrTag`.
    M4MuxBufferSize,
    /// `0x66` `M4MuxIdentDescrTag`.
    M4MuxIdentification,
    /// `0x67` `DependencyPointerTag`.
    DependencyPointer,
    /// `0x68` `DependencyMarkerTag`.
    DependencyMarker,
    /// `0x69` `M4MuxChannelDescrTag`.
    M4MuxChannel,
    /// A reserved, user-private or private tag, carried as the wire byte.
    Other(u8),
}

impl DescriptorTag {
    /// The tag a wire byte names.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Self {
        match byte {
            TAG_OBJECT_DESCRIPTOR => Self::ObjectDescriptor,
            TAG_INITIAL_OBJECT_DESCRIPTOR => Self::InitialObjectDescriptor,
            TAG_ES_DESCRIPTOR => Self::ESDescriptor,
            TAG_DECODER_CONFIG => Self::DecoderConfig,
            TAG_DECODER_SPECIFIC_INFO => Self::DecoderSpecificInfo,
            TAG_SL_CONFIG => Self::SLConfig,
            TAG_CONTENT_IDENTIFICATION => Self::ContentIdentification,
            TAG_SUPPL_CONTENT_IDENTIFICATION => Self::SupplementaryContentIdentification,
            TAG_IPI_POINTER => Self::IpiPointer,
            TAG_IPMP_POINTER => Self::IpmpPointer,
            TAG_IPMP => Self::Ipmp,
            TAG_QOS => Self::Qos,
            TAG_REGISTRATION => Self::Registration,
            TAG_ES_ID_INC => Self::EsIdInc,
            TAG_ES_ID_REF => Self::EsIdRef,
            TAG_MP4_INITIAL_OBJECT_DESCRIPTOR => Self::Mp4InitialObjectDescriptor,
            TAG_MP4_OBJECT_DESCRIPTOR => Self::Mp4ObjectDescriptor,
            TAG_IPL_POINTER_REF => Self::IplPointerRef,
            TAG_EXTENSION_PROFILE_LEVEL => Self::ExtensionProfileLevel,
            TAG_PROFILE_LEVEL_INDICATION_INDEX => Self::ProfileLevelIndicationIndex,
            TAG_CONTENT_CLASSIFICATION => Self::ContentClassification,
            TAG_KEYWORD => Self::Keyword,
            TAG_RATING => Self::Rating,
            TAG_LANGUAGE => Self::Language,
            TAG_SHORT_TEXTUAL => Self::ShortTextual,
            TAG_EXPANDED_TEXTUAL => Self::ExpandedTextual,
            TAG_CONTENT_CREATOR_NAME => Self::ContentCreatorName,
            TAG_CONTENT_CREATION_DATE => Self::ContentCreationDate,
            TAG_OCI_CREATOR_NAME => Self::OciCreatorName,
            TAG_OCI_CREATION_DATE => Self::OciCreationDate,
            TAG_SMPTE_CAMERA_POSITION => Self::SmpteCameraPosition,
            TAG_SEGMENT => Self::Segment,
            TAG_MEDIA_TIME => Self::MediaTime,
            TAG_IPMP_TOOLS_LIST => Self::IpmpToolsList,
            TAG_IPMP_TOOL => Self::IpmpTool,
            TAG_M4MUX_TIMING => Self::M4MuxTiming,
            TAG_M4MUX_CODE_TABLE => Self::M4MuxCodeTable,
            TAG_EXTENDED_SL_CONFIG => Self::ExtendedSlConfig,
            TAG_M4MUX_BUFFER_SIZE => Self::M4MuxBufferSize,
            TAG_M4MUX_IDENTIFICATION => Self::M4MuxIdentification,
            TAG_DEPENDENCY_POINTER => Self::DependencyPointer,
            TAG_DEPENDENCY_MARKER => Self::DependencyMarker,
            TAG_M4MUX_CHANNEL => Self::M4MuxChannel,
            other => Self::Other(other),
        }
    }

    /// The wire byte this tag is carried as.
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::ObjectDescriptor => TAG_OBJECT_DESCRIPTOR,
            Self::InitialObjectDescriptor => TAG_INITIAL_OBJECT_DESCRIPTOR,
            Self::ESDescriptor => TAG_ES_DESCRIPTOR,
            Self::DecoderConfig => TAG_DECODER_CONFIG,
            Self::DecoderSpecificInfo => TAG_DECODER_SPECIFIC_INFO,
            Self::SLConfig => TAG_SL_CONFIG,
            Self::ContentIdentification => TAG_CONTENT_IDENTIFICATION,
            Self::SupplementaryContentIdentification => TAG_SUPPL_CONTENT_IDENTIFICATION,
            Self::IpiPointer => TAG_IPI_POINTER,
            Self::IpmpPointer => TAG_IPMP_POINTER,
            Self::Ipmp => TAG_IPMP,
            Self::Qos => TAG_QOS,
            Self::Registration => TAG_REGISTRATION,
            Self::EsIdInc => TAG_ES_ID_INC,
            Self::EsIdRef => TAG_ES_ID_REF,
            Self::Mp4InitialObjectDescriptor => TAG_MP4_INITIAL_OBJECT_DESCRIPTOR,
            Self::Mp4ObjectDescriptor => TAG_MP4_OBJECT_DESCRIPTOR,
            Self::IplPointerRef => TAG_IPL_POINTER_REF,
            Self::ExtensionProfileLevel => TAG_EXTENSION_PROFILE_LEVEL,
            Self::ProfileLevelIndicationIndex => TAG_PROFILE_LEVEL_INDICATION_INDEX,
            Self::ContentClassification => TAG_CONTENT_CLASSIFICATION,
            Self::Keyword => TAG_KEYWORD,
            Self::Rating => TAG_RATING,
            Self::Language => TAG_LANGUAGE,
            Self::ShortTextual => TAG_SHORT_TEXTUAL,
            Self::ExpandedTextual => TAG_EXPANDED_TEXTUAL,
            Self::ContentCreatorName => TAG_CONTENT_CREATOR_NAME,
            Self::ContentCreationDate => TAG_CONTENT_CREATION_DATE,
            Self::OciCreatorName => TAG_OCI_CREATOR_NAME,
            Self::OciCreationDate => TAG_OCI_CREATION_DATE,
            Self::SmpteCameraPosition => TAG_SMPTE_CAMERA_POSITION,
            Self::Segment => TAG_SEGMENT,
            Self::MediaTime => TAG_MEDIA_TIME,
            Self::IpmpToolsList => TAG_IPMP_TOOLS_LIST,
            Self::IpmpTool => TAG_IPMP_TOOL,
            Self::M4MuxTiming => TAG_M4MUX_TIMING,
            Self::M4MuxCodeTable => TAG_M4MUX_CODE_TABLE,
            Self::ExtendedSlConfig => TAG_EXTENDED_SL_CONFIG,
            Self::M4MuxBufferSize => TAG_M4MUX_BUFFER_SIZE,
            Self::M4MuxIdentification => TAG_M4MUX_IDENTIFICATION,
            Self::DependencyPointer => TAG_DEPENDENCY_POINTER,
            Self::DependencyMarker => TAG_DEPENDENCY_MARKER,
            Self::M4MuxChannel => TAG_M4MUX_CHANNEL,
            Self::Other(byte) => byte,
        }
    }

    /// The spec token, per the #204 label convention.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ObjectDescriptor => "ObjectDescrTag",
            Self::InitialObjectDescriptor => "InitialObjectDescrTag",
            Self::ESDescriptor => "ES_DescrTag",
            Self::DecoderConfig => "DecoderConfigDescrTag",
            Self::DecoderSpecificInfo => "DecSpecificInfoTag",
            Self::SLConfig => "SLConfigDescrTag",
            Self::ContentIdentification => "ContentIdentDescrTag",
            Self::SupplementaryContentIdentification => "SupplContentIdentDescrTag",
            Self::IpiPointer => "IPI_DescrPointerTag",
            Self::IpmpPointer => "IPMP_DescrPointerTag",
            Self::Ipmp => "IPMP_DescrTag",
            Self::Qos => "QoS_DescrTag",
            Self::Registration => "RegistrationDescrTag",
            Self::EsIdInc => "ES_ID_IncTag",
            Self::EsIdRef => "ES_ID_RefTag",
            Self::Mp4InitialObjectDescriptor => "MP4_IOD_Tag",
            Self::Mp4ObjectDescriptor => "MP4_OD_Tag",
            Self::IplPointerRef => "IPL_DescrPointerRefTag",
            Self::ExtensionProfileLevel => "ExtensionProfileLevelDescrTag",
            Self::ProfileLevelIndicationIndex => "profileLevelIndicationIndexDescrTag",
            Self::ContentClassification => "ContentClassificationDescrTag",
            Self::Keyword => "KeyWordDescrTag",
            Self::Rating => "RatingDescrTag",
            Self::Language => "LanguageDescrTag",
            Self::ShortTextual => "ShortTextualDescrTag",
            Self::ExpandedTextual => "ExpandedTextualDescrTag",
            Self::ContentCreatorName => "ContentCreatorNameDescrTag",
            Self::ContentCreationDate => "ContentCreationDateDescrTag",
            Self::OciCreatorName => "OCICreatorNameDescrTag",
            Self::OciCreationDate => "OCICreationDateDescrTag",
            Self::SmpteCameraPosition => "SmpteCameraPositionDescrTag",
            Self::Segment => "SegmentDescrTag",
            Self::MediaTime => "MediaTimeDescrTag",
            Self::IpmpToolsList => "IPMP_ToolsListDescrTag",
            Self::IpmpTool => "IPMP_ToolTag",
            Self::M4MuxTiming => "M4MuxTimingDescrTag",
            Self::M4MuxCodeTable => "M4MuxCodeTableDescrTag",
            Self::ExtendedSlConfig => "ExtSLConfigDescrTag",
            Self::M4MuxBufferSize => "M4MuxBufferSizeDescrTag",
            Self::M4MuxIdentification => "M4MuxIdentDescrTag",
            Self::DependencyPointer => "DependencyPointerTag",
            Self::DependencyMarker => "DependencyMarkerTag",
            Self::M4MuxChannel => "M4MuxChannelDescrTag",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(DescriptorTag, Other);

/// One descriptor of the object-descriptor family, as its tag names it —
/// ISO/IEC 14496-1:2010 §7.2.6.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Descriptor {
    /// An `ObjectDescriptor` (`ObjectDescrTag`), §7.2.6.3.
    Object(ObjectDescriptor),
    /// An `InitialObjectDescriptor` (`InitialObjectDescrTag`), §7.2.6.4.
    InitialObject(InitialObjectDescriptor),
    /// An `ES_Descriptor`, §7.2.6.5.
    Es(ESDescriptor),
    /// A `DecoderConfigDescriptor`, §7.2.6.6.
    DecoderConfig(DecoderConfigDescriptor),
    /// A `DecSpecificInfoTag` body, §7.2.6.7.
    DecoderSpecificInfo(DecoderSpecificInfo),
    /// An `SLConfigDescrTag` body, §7.2.6.8.
    SlConfig(SLConfigDescriptor),
    /// A tag this crate carries without interpreting the body.
    Opaque(UnknownDescriptor),
}

impl Descriptor {
    /// The descriptor's class tag.
    #[must_use]
    pub const fn tag(&self) -> DescriptorTag {
        match self {
            Self::Object(object) => object.tag,
            Self::InitialObject(object) => object.tag,
            Self::Es(_) => DescriptorTag::ESDescriptor,
            Self::DecoderConfig(_) => DescriptorTag::DecoderConfig,
            Self::DecoderSpecificInfo(_) => DescriptorTag::DecoderSpecificInfo,
            Self::SlConfig(_) => DescriptorTag::SLConfig,
            Self::Opaque(unknown) => DescriptorTag::from_byte(unknown.tag),
        }
    }
}

impl Serialize for Descriptor {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Object(o) => o.serialized_len(),
            Self::InitialObject(o) => o.serialized_len(),
            Self::Es(es) => es.serialized_len(),
            Self::DecoderConfig(dc) => dc.serialized_len(),
            Self::DecoderSpecificInfo(dsi) => dsi.serialized_len(),
            Self::SlConfig(sl) => sl.serialized_len(),
            Self::Opaque(unknown) => unknown.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Object(o) => o.serialize_into(buf),
            Self::InitialObject(o) => o.serialize_into(buf),
            Self::Es(es) => es.serialize_into(buf),
            Self::DecoderConfig(dc) => dc.serialize_into(buf),
            Self::DecoderSpecificInfo(dsi) => dsi.serialize_into(buf),
            Self::SlConfig(sl) => sl.serialize_into(buf),
            Self::Opaque(unknown) => unknown.serialize_into(buf),
        }
    }
}

/// Parse one descriptor (its tag, expandable size and body) through the type
/// its tag names, keeping any tag this crate does not model verbatim.
pub(super) fn parse_descriptor(bytes: &[u8]) -> Result<Descriptor> {
    let (&tag, _) = bytes
        .split_first()
        .ok_or(Error::BufferTooShort(BufferTooShort::new(
            1,
            0,
            "descriptor tag",
        )))?;
    Ok(match tag {
        TAG_OBJECT_DESCRIPTOR | TAG_MP4_OBJECT_DESCRIPTOR => {
            Descriptor::Object(ObjectDescriptor::parse(bytes)?)
        }
        TAG_INITIAL_OBJECT_DESCRIPTOR | TAG_MP4_INITIAL_OBJECT_DESCRIPTOR => {
            Descriptor::InitialObject(InitialObjectDescriptor::parse(bytes)?)
        }
        TAG_ES_DESCRIPTOR => Descriptor::Es(ESDescriptor::parse(bytes)?),
        TAG_DECODER_CONFIG => Descriptor::DecoderConfig(decode_config(bytes)?),
        TAG_DECODER_SPECIFIC_INFO => Descriptor::DecoderSpecificInfo(decode_specific(bytes)?),
        TAG_SL_CONFIG => Descriptor::SlConfig(decode_sl_config(bytes)?),
        other => Descriptor::Opaque(carry_unknown(bytes, other)?),
    })
}

/// Frame a `tag(8)` / size varint / body triple and read the body as a value.
pub(super) fn decode_config(bytes: &[u8]) -> Result<DecoderConfigDescriptor> {
    let (body, size_width) = descriptor_body_and_width(bytes, TAG_DECODER_CONFIG)?;
    let mut dc = DecoderConfigDescriptor::parse(body)?;
    dc.size_width = size_width;
    Ok(dc)
}

pub(super) fn decode_specific(bytes: &[u8]) -> Result<DecoderSpecificInfo> {
    let (body, size_width) = descriptor_body_and_width(bytes, TAG_DECODER_SPECIFIC_INFO)?;
    let mut dsi = DecoderSpecificInfo::parse(body)?;
    dsi.size_width = size_width;
    Ok(dsi)
}

pub(super) fn decode_sl_config(bytes: &[u8]) -> Result<SLConfigDescriptor> {
    let (body, size_width) = descriptor_body_and_width(bytes, TAG_SL_CONFIG)?;
    let mut sl = SLConfigDescriptor::parse(body)?;
    sl.size_width = size_width;
    Ok(sl)
}

/// Read the tag byte and its size varint, answering the varint width and the
/// offset of the body.
pub(super) fn descriptor_header(bytes: &[u8]) -> Result<(usize, usize)> {
    let mut cursor = Reader::at(bytes, 1usize);
    let (_size, width) = parse_varint(&mut cursor)?;
    Ok((width, cursor.position()))
}

/// The body of the descriptor at the front of `bytes`.
pub(super) fn descriptor_body(bytes: &[u8], expected: u8) -> Result<&[u8]> {
    let (&tag, _) = bytes
        .split_first()
        .ok_or(Error::BufferTooShort(BufferTooShort::new(
            1,
            0,
            "descriptor tag",
        )))?;
    if tag != expected {
        return Err(Error::InvalidValue(InvalidValue::new(
            "descriptor_tag",
            u64::from(tag),
            "unexpected descriptor tag",
        )));
    }
    let mut cursor = Reader::at(bytes, 1usize);
    let (size, _) = parse_varint(&mut cursor)?;
    Ok(cursor.bytes(size, "descriptor body")?)
}

/// The body and recorded size-varint width of an expected descriptor.
pub(super) fn descriptor_body_and_width(bytes: &[u8], expected: u8) -> Result<(&[u8], usize)> {
    let body = descriptor_body(bytes, expected)?;
    let (size_width, _) = descriptor_header(bytes)?;
    Ok((body, size_width))
}


/// Carry a descriptor this crate does not model verbatim.
pub(super) fn carry_unknown(bytes: &[u8], tag: u8) -> Result<UnknownDescriptor> {
    let mut cursor = Reader::at(bytes, 1usize);
    let (size, width) = parse_varint(&mut cursor)?;
    Ok(UnknownDescriptor {
        tag,
        size_width: width,
        data: cursor.bytes(size, "unmodelled descriptor body")?.to_vec(),
        position: 0,
    })
}

/// One descriptor of an `ObjectDescriptor` or `InitialObjectDescriptor`, as
/// read from the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ObjectDescriptorMember {
    /// An `ES_Descriptor`, §7.2.6.5.
    Es(ESDescriptor),
    /// An `ES_ID_Inc` descriptor, which names an elementary stream by track id.
    EsIdInc(EsIdInc),
    /// A descriptor of any other tag, carried verbatim.
    Other(UnknownDescriptor),
}

impl ObjectDescriptorMember {
    /// The member's class tag.
    #[must_use]
    pub const fn tag(&self) -> DescriptorTag {
        match self {
            Self::Es(_) => DescriptorTag::ESDescriptor,
            Self::EsIdInc(_) => DescriptorTag::EsIdInc,
            Self::Other(unknown) => DescriptorTag::from_byte(unknown.tag),
        }
    }

    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        let (&tag, _) = bytes
            .split_first()
            .ok_or(Error::BufferTooShort(BufferTooShort::new(
                1,
                0,
                "object-descriptor member tag",
            )))?;
        let mut cursor = Reader::at(bytes, 1usize);
        let (size, width) = parse_varint(&mut cursor)?;
        let body = cursor.bytes(size, "object-descriptor member body")?;
        Ok(match tag {
            TAG_ES_DESCRIPTOR => Self::Es(ESDescriptor::parse(bytes)?),
            TAG_ES_ID_INC => Self::EsIdInc(EsIdInc::parse_body(body, width)?),
            other => Self::Other(UnknownDescriptor {
                tag: other,
                size_width: width,
                data: body.to_vec(),
                position: 0,
            }),
        })
    }
}

impl Serialize for ObjectDescriptorMember {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Es(es) => es.serialized_len(),
            Self::EsIdInc(inc) => inc.serialized_len(),
            Self::Other(unknown) => unknown.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Es(es) => es.serialize_into(buf),
            Self::EsIdInc(inc) => inc.serialize_into(buf),
            Self::Other(unknown) => unknown.serialize_into(buf),
        }
    }
}

/// `ObjectDescriptor`/`InitialObjectDescriptor` field layout
/// (ISO/IEC 14496-1:2010 §7.2.6.3, §7.2.6.4): the fields that follow the size
/// varint a descriptor body carries.
pub(super) struct ObjectDescriptorHead<'a> {
    tag: DescriptorTag,
    size_width: usize,
    object_descriptor_id: u16,
    url_flag: bool,
    packed_reserved: u16,
    payload: &'a [u8],
}

impl<'a> ObjectDescriptorHead<'a> {
    /// Read the layout from the whole descriptor bytes (tag, size, body).
    fn parse(bytes: &'a [u8], iod: bool) -> Result<Self> {
        let (&tag_byte, _) =
            bytes
                .split_first()
                .ok_or(Error::BufferTooShort(BufferTooShort::new(
                    1,
                    0,
                    "object descriptor tag",
                )))?;
        let tag = DescriptorTag::from_byte(tag_byte);
        let wanted: &[DescriptorTag] = if iod {
            &[
                DescriptorTag::InitialObjectDescriptor,
                DescriptorTag::Mp4InitialObjectDescriptor,
            ]
        } else {
            &[
                DescriptorTag::ObjectDescriptor,
                DescriptorTag::Mp4ObjectDescriptor,
            ]
        };
        if !wanted.contains(&tag) {
            return Err(Error::InvalidValue(InvalidValue::new(
                "descriptor_tag",
                u64::from(tag_byte),
                "expected an object or initial object descriptor tag",
            )));
        }
        let mut cursor = Reader::at(bytes, 1usize);
        let (size, size_width) = parse_varint(&mut cursor)?;
        let body = cursor.bytes(size, "object descriptor body")?;
        need_in(body, OD_ID_LEN, "object descriptor header")?;
        let packed = u16::from_be_bytes([body[0], body[1]]);
        // `ObjectDescriptorID`(10) + URL_Flag(1) + [inline flag(1)] + reserved.
        Ok(Self {
            tag,
            size_width,
            object_descriptor_id: packed >> ID_HIGH_BITS,
            url_flag: packed & OD_URL_FLAG_BIT != 0,
            packed_reserved: packed & PACKED_RESERVED_MASK,
            payload: &body[OD_ID_LEN..],
        })
    }

    /// Whether the `InitialObjectDescriptor`'s `includeInlineProfileLevelFlag`
    /// is set (§7.2.6.4).
    fn inline_profile_level(&self) -> bool {
        self.packed_reserved & IOD_INLINE_PROFILE_LEVEL_BIT != 0
    }

    /// The bytes after the id/flags pair.
    fn members(&self) -> Result<Vec<ObjectDescriptorMember>> {
        walk_members(self.payload)
    }
}

/// The bits of the packed pair below the two flags: reserved in an object
/// descriptor, all but the inline flag in an initial object descriptor.
pub(super) const PACKED_RESERVED_MASK: u16 = (1 << OD_INLINE_PROFILE_LEVEL_SHIFT) - 1;

/// Walk the consecutive descriptors that fill `region`, in wire order.
pub(super) fn walk_members(region: &[u8]) -> Result<Vec<ObjectDescriptorMember>> {
    let mut members = Vec::new();
    let mut rest = region;
    while !rest.is_empty() {
        let member = ObjectDescriptorMember::parse(rest)?;
        let consumed = member.serialized_len();
        members.push(member);
        rest = rest.get(consumed..).unwrap_or_default();
    }
    Ok(members)
}

/// `ES_ID_Inc` — the descriptor an MP4 `iods` uses in place of an
/// `ES_Descriptor` to reference the track that carries the elementary stream
/// — ISO/IEC 14496-1:2010 §7.2.6.9, ISO/IEC 14496-14:2003 §5.1.2.
///
/// The size varint width is carried so the four-byte form an MP4 writer emits
/// re-serializes at the same width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct EsIdInc {
    track_id: u32,
    size_width: usize,
}

impl EsIdInc {
    /// Width of the `Track_ID` field (§7.2.6.9).
    const BODY_LEN: usize = core::mem::size_of::<u32>();

    /// Build one for `track_id`, using the four-byte varint width an MP4
    /// writer emits.
    #[must_use]
    pub const fn new(track_id: u32) -> Self {
        Self {
            track_id,
            size_width: VARINT_WIDTH_FIXED,
        }
    }

    /// The `Track_ID` the descriptor names.
    #[must_use]
    pub const fn track_id(&self) -> u32 {
        self.track_id
    }

    fn parse_body(body: &[u8], size_width: usize) -> Result<Self> {
        need_in(body, Self::BODY_LEN, "ES_ID_Inc Track_ID")?;
        Ok(Self {
            track_id: u32::from_be_bytes([body[0], body[1], body[2], body[3]]),
            size_width,
        })
    }
}

impl Serialize for EsIdInc {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        1 + self.size_width + Self::BODY_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "EsIdInc")?;
        let mut cursor = 0usize;
        buf[cursor] = TAG_ES_ID_INC;
        cursor += 1;
        write_varint_width(buf, &mut cursor, Self::BODY_LEN, self.size_width)?;
        buf[cursor..cursor + Self::BODY_LEN].copy_from_slice(&self.track_id.to_be_bytes());
        Ok(cursor + Self::BODY_LEN)
    }
}

/// `ObjectDescriptor` — ISO/IEC 14496-1:2010 §7.2.6.3.
///
/// In an MP4 file the `ObjectDescrTag` is written as `MP4_OD_Tag` (§7.2.6.3
/// note, ISO/IEC 14496-14:2003 §5.1.2), which [`ObjectDescriptorBox`] writes
/// and which this type accepts on parse. Every member this crate does not
/// model is carried in `members` as an opaque descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ObjectDescriptor {
    tag: DescriptorTag,
    object_descriptor_id: u16,
    url: Option<Vec<u8>>,
    members: Vec<ObjectDescriptorMember>,
    size_width: usize,
    /// The reserved bits below `URL_Flag` in the packed pair, carried as read.
    packed_reserved: u16,
}

impl ObjectDescriptor {
    /// Build an MP4 object descriptor (`MP4_OD_Tag`) for `id` with no members.
    #[must_use]
    pub const fn new(object_descriptor_id: u16) -> Self {
        Self {
            tag: DescriptorTag::Mp4ObjectDescriptor,
            object_descriptor_id,
            url: None,
            members: Vec::new(),
            size_width: 1,
            packed_reserved: 0,
        }
    }

    /// The descriptor's class tag, as read (`ObjectDescrTag` or `MP4_OD_Tag`).
    #[must_use]
    pub const fn tag(&self) -> DescriptorTag {
        self.tag
    }

    /// `ObjectDescriptorID` (10 bits).
    #[must_use]
    pub const fn object_descriptor_id(&self) -> u16 {
        self.object_descriptor_id
    }

    /// `URLstring`, when `URL_Flag` was set.
    #[must_use]
    pub fn url(&self) -> Option<&[u8]> {
        self.url.as_deref()
    }

    /// The descriptors that follow the fixed part, in wire order.
    #[must_use]
    pub fn members(&self) -> &[ObjectDescriptorMember] {
        &self.members
    }

    /// Append one member.
    #[must_use]
    pub fn with_member(mut self, member: ObjectDescriptorMember) -> Self {
        self.members.push(member);
        self
    }

    /// Parse the whole descriptor (tag, size, body).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let head = ObjectDescriptorHead::parse(bytes, false)?;
        if head.url_flag {
            let (&url_len, tail) =
                head.payload
                    .split_first()
                    .ok_or(Error::BufferTooShort(BufferTooShort::new(
                        OD_ID_LEN + 1,
                        OD_ID_LEN,
                        "ObjectDescriptor URLlength",
                    )))?;
            let len = usize::from(url_len);
            need_in(tail, len, "ObjectDescriptor URLstring")?;
            return Ok(Self {
                tag: head.tag,
                object_descriptor_id: head.object_descriptor_id,
                url: Some(tail[..len].to_vec()),
                members: Vec::new(),
                size_width: head.size_width,
                packed_reserved: head.packed_reserved,
            });
        }
        Ok(Self {
            tag: head.tag,
            object_descriptor_id: head.object_descriptor_id,
            url: None,
            members: head.members()?,
            size_width: head.size_width,
            packed_reserved: head.packed_reserved,
        })
    }

    fn body_len(&self) -> Result<usize> {
        let members: usize = self.members.iter().map(Serialize::serialized_len).sum();
        match &self.url {
            Some(url) => {
                let len = broadcast_core::len::fit_u8(url.len(), "ObjectDescriptor URLstring")?;
                Ok(OBJECT_DESCRIPTOR_FIXED_LEN + 1 + usize::from(len))
            }
            None => Ok(OBJECT_DESCRIPTOR_FIXED_LEN + members),
        }
    }

    fn write_tail(&self, buf: &mut [u8], cursor: usize) -> Result<usize> {
        let mut cursor = cursor;
        match &self.url {
            Some(url) => {
                buf[cursor] = broadcast_core::len::fit_u8(url.len(), "ObjectDescriptor URLstring")?;
                cursor += 1;
                buf[cursor..cursor + url.len()].copy_from_slice(url);
                Ok(cursor + url.len())
            }
            None => {
                for member in &self.members {
                    cursor += member.serialize_into(&mut buf[cursor..])?;
                }
                Ok(cursor)
            }
        }
    }
}

impl Serialize for ObjectDescriptor {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let body = self.body_len().unwrap_or(1);
        1 + self.size_width + body
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body = self.body_len()?;
        let need = 1 + self.size_width + body;
        need_out(buf, need, "ObjectDescriptor")?;
        let mut cursor = 0usize;
        buf[cursor] = self.tag.to_byte();
        cursor += 1;
        write_varint_width(buf, &mut cursor, body, self.size_width)?;
        // `ObjectDescriptorID`(10) + `URL_Flag`(1) + reserved(5).
        let packed = (fit_mask(self.object_descriptor_id, OD_ID_MASK, "ObjectDescriptorID")?
            << ID_HIGH_BITS)
            | if self.url.is_some() {
                OD_URL_FLAG_BIT
            } else {
                0
            }
            | fit_mask(self.packed_reserved, PACKED_RESERVED_MASK, "reserved")?;
        buf[cursor..cursor + OD_ID_LEN].copy_from_slice(&packed.to_be_bytes());
        cursor += OD_ID_LEN;
        self.write_tail(buf, cursor)
    }
}

/// `InitialObjectDescriptor` — ISO/IEC 14496-1:2010 §7.2.6.4.
///
/// The `iods` box carries this with its tag written as `MP4_IOD_Tag`
/// (ISO/IEC 14496-14:2003 §5.1.2). The profile/level indications are carried
/// as read, since their labels are audio/visual profiles defined elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct InitialObjectDescriptor {
    tag: DescriptorTag,
    object_descriptor_id: u16,
    url: Option<Vec<u8>>,
    inline_profile_level: bool,
    inline_profile_level_present: bool,
    profile_level: Option<ProfileLevelIndications>,
    members: Vec<ObjectDescriptorMember>,
    size_width: usize,
    /// The reserved bits below the two flags in the packed pair, carried as
    /// read.
    packed_reserved: u16,
}

/// The five profile/level indications an `InitialObjectDescriptor` carries
/// (§7.2.6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ProfileLevelIndications {
    od: u8,
    scene: u8,
    audio: u8,
    visual: u8,
    graphics: u8,
}

impl ProfileLevelIndications {
    /// Width of the five indications, in bytes.
    const LEN: usize = 5;

    /// Build one from the five fields, in §7.2.6.4 order.
    #[must_use]
    pub const fn new(od: u8, scene: u8, audio: u8, visual: u8, graphics: u8) -> Self {
        Self {
            od,
            scene,
            audio,
            visual,
            graphics,
        }
    }

    /// `ODProfileLevelIndication`.
    #[must_use]
    pub const fn od(&self) -> u8 {
        self.od
    }

    /// `sceneProfileLevelIndication`.
    #[must_use]
    pub const fn scene(&self) -> u8 {
        self.scene
    }

    /// `audioProfileLevelIndication`.
    #[must_use]
    pub const fn audio(&self) -> u8 {
        self.audio
    }

    /// `visualProfileLevelIndication`.
    #[must_use]
    pub const fn visual(&self) -> u8 {
        self.visual
    }

    /// `graphicsProfileLevelIndication`.
    #[must_use]
    pub const fn graphics(&self) -> u8 {
        self.graphics
    }

    fn parse(body: &[u8]) -> Result<Self> {
        need_in(
            body,
            Self::LEN,
            "InitialObjectDescriptor profile indications",
        )?;
        Ok(Self {
            od: body[0],
            scene: body[1],
            audio: body[2],
            visual: body[3],
            graphics: body[4],
        })
    }
}

impl InitialObjectDescriptor {
    /// Build an MP4 initial object descriptor (`MP4_IOD_Tag`) for `id` with the
    /// profile/level indications §7.2.6.4 requires when `URL_Flag` is clear.
    #[must_use]
    pub const fn new(
        object_descriptor_id: u16,
        inline_profile_level: bool,
        profile_level: ProfileLevelIndications,
    ) -> Self {
        Self {
            tag: DescriptorTag::Mp4InitialObjectDescriptor,
            object_descriptor_id,
            url: None,
            inline_profile_level,
            inline_profile_level_present: inline_profile_level,
            profile_level: Some(profile_level),
            members: Vec::new(),
            size_width: 1,
            packed_reserved: 0,
        }
    }

    /// The descriptor's class tag, as read.
    #[must_use]
    pub const fn tag(&self) -> DescriptorTag {
        self.tag
    }

    /// `ObjectDescriptorID` (10 bits).
    #[must_use]
    pub const fn object_descriptor_id(&self) -> u16 {
        self.object_descriptor_id
    }

    /// `includeInlineProfileLevelFlag`, which only an initial object
    /// descriptor that carries the profile indications has.
    #[must_use]
    pub const fn inline_profile_level(&self) -> bool {
        self.inline_profile_level
    }

    /// The profile/level indications, when `URL_Flag` was clear.
    #[must_use]
    pub const fn profile_level(&self) -> Option<ProfileLevelIndications> {
        self.profile_level
    }

    /// `URLstring`, when `URL_Flag` was set.
    #[must_use]
    pub fn url(&self) -> Option<&[u8]> {
        self.url.as_deref()
    }

    /// The descriptors that follow the fixed part, in wire order.
    #[must_use]
    pub fn members(&self) -> &[ObjectDescriptorMember] {
        &self.members
    }

    /// Append one member.
    #[must_use]
    pub fn with_member(mut self, member: ObjectDescriptorMember) -> Self {
        self.members.push(member);
        self
    }

    /// Parse the whole descriptor (tag, size, body).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let head = ObjectDescriptorHead::parse(bytes, true)?;
        if head.url_flag {
            let (&url_len, tail) =
                head.payload
                    .split_first()
                    .ok_or(Error::BufferTooShort(BufferTooShort::new(
                        OD_ID_LEN + 1,
                        OD_ID_LEN,
                        "InitialObjectDescriptor URLlength",
                    )))?;
            let len = usize::from(url_len);
            need_in(tail, len, "InitialObjectDescriptor URLstring")?;
            return Ok(Self {
                tag: head.tag,
                object_descriptor_id: head.object_descriptor_id,
                url: Some(tail[..len].to_vec()),
                inline_profile_level: head.inline_profile_level(),
                inline_profile_level_present: false,
                profile_level: None,
                members: Vec::new(),
                size_width: head.size_width,
                packed_reserved: head.packed_reserved,
            });
        }
        let (profile_level, members) = if head.payload.len() >= ProfileLevelIndications::LEN {
            (
                Some(ProfileLevelIndications::parse(head.payload)?),
                walk_members(&head.payload[ProfileLevelIndications::LEN..])?,
            )
        } else {
            (None, walk_members(head.payload)?)
        };
        Ok(Self {
            tag: head.tag,
            object_descriptor_id: head.object_descriptor_id,
            url: None,
            inline_profile_level: head.inline_profile_level(),
            inline_profile_level_present: true,
            profile_level,
            members,
            size_width: head.size_width,
            packed_reserved: head.packed_reserved,
        })
    }

    fn body_len(&self) -> Result<usize> {
        match &self.url {
            Some(url) => {
                let len =
                    broadcast_core::len::fit_u8(url.len(), "InitialObjectDescriptor URLstring")?;
                Ok(OBJECT_DESCRIPTOR_FIXED_LEN + 1 + usize::from(len))
            }
            None => {
                let profile = if self.profile_level.is_some() {
                    ProfileLevelIndications::LEN
                } else {
                    0
                };
                let members: usize = self.members.iter().map(Serialize::serialized_len).sum();
                Ok(OBJECT_DESCRIPTOR_FIXED_LEN + profile + members)
            }
        }
    }
}

impl Serialize for InitialObjectDescriptor {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let body = self.body_len().unwrap_or(1);
        1 + self.size_width + body
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body = self.body_len()?;
        let need = 1 + self.size_width + body;
        need_out(buf, need, "InitialObjectDescriptor")?;
        let mut cursor = 0usize;
        buf[cursor] = self.tag.to_byte();
        cursor += 1;
        write_varint_width(buf, &mut cursor, body, self.size_width)?;
        // `ObjectDescriptorID`(10) + `URL_Flag`(1) +
        // `includeInlineProfileLevelFlag`(1) + reserved(4).
        let packed = (fit_mask(self.object_descriptor_id, OD_ID_MASK, "ObjectDescriptorID")?
            << ID_HIGH_BITS)
            | if self.url.is_some() {
                OD_URL_FLAG_BIT
            } else {
                0
            }
            | if self.inline_profile_level_present && self.inline_profile_level {
                IOD_INLINE_PROFILE_LEVEL_BIT
            } else {
                0
            }
            | fit_mask(self.packed_reserved, PACKED_RESERVED_MASK, "reserved")?;
        buf[cursor..cursor + OD_ID_LEN].copy_from_slice(&packed.to_be_bytes());
        cursor += OD_ID_LEN;
        match (&self.url, self.profile_level) {
            (Some(url), _) => {
                buf[cursor] =
                    broadcast_core::len::fit_u8(url.len(), "InitialObjectDescriptor URLstring")?;
                cursor += 1;
                buf[cursor..cursor + url.len()].copy_from_slice(url);
                cursor += url.len();
            }
            (None, profile) => {
                if let Some(profile) = profile {
                    buf[cursor..cursor + ProfileLevelIndications::LEN].copy_from_slice(&[
                        profile.od,
                        profile.scene,
                        profile.audio,
                        profile.visual,
                        profile.graphics,
                    ]);
                    cursor += ProfileLevelIndications::LEN;
                }
                for member in &self.members {
                    cursor += member.serialize_into(&mut buf[cursor..])?;
                }
            }
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
