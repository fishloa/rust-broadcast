use super::*;

// EsdsBox — FullBox('esds', 0, 0) — ISO/IEC 14496-14 §5.6 (L452)
// ---------------------------------------------------------------------------

/// `ESDBox` — the `esds` FullBox wrapping an `ES_Descriptor`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct EsdsBox {
    /// The contained `ES_Descriptor`.
    pub es_descriptor: ESDescriptor,
}

/// The `ES_ID` the workspace's demuxers give the single audio elementary
/// stream of an `esds` they build.
pub const AUDIO_ES_ID: u16 = 1;

impl EsdsBox {
    /// The `esds` of one elementary stream: its `ES_ID`, the
    /// `objectTypeIndication`/`streamType` of its decoder configuration, the
    /// declared peak and average bit rates (`0` when unknown) and the
    /// `DecoderSpecificInfo` bytes when the stream has them, with the MP4
    /// storage `SLConfigDescriptor` (ISO/IEC 14496-14 §3.1.2).
    #[must_use]
    pub fn for_stream(
        es_id: u16,
        object_type_indication: u8,
        stream_type: u8,
        max_bitrate: u32,
        avg_bitrate: u32,
        decoder_specific_info: Option<Vec<u8>>,
    ) -> Self {
        Self::new(ESDescriptor::new(
            es_id,
            0,
            Some(DecoderConfigDescriptor::new(
                object_type_indication,
                stream_type,
                false,
                0,
                max_bitrate,
                avg_bitrate,
                decoder_specific_info.map(DecoderSpecificInfo::new),
            )),
            Some(SLConfigDescriptor::predefined_two()),
        ))
    }

    /// The `DecoderSpecificInfo` payload (for AAC, the `AudioSpecificConfig`
    /// bytes), if the `DecoderConfigDescriptor` carries one.
    pub fn decoder_specific_info_data(&self) -> Option<&[u8]> {
        self.es_descriptor
            .decoder_config
            .as_ref()
            .and_then(|dc| dc.decoder_specific_info.as_ref())
            .map(|dsi| dsi.data.as_slice())
    }

    /// The `DecoderSpecificInfo` payload, or the one "no DSI in `esds`" error
    /// every consumer reports (audit r05-O6 / #1141: `dash`, `ts_mux` and
    /// `smooth` each carried their own lookup + message).
    pub fn require_decoder_specific_info(&self) -> Result<&[u8]> {
        self.decoder_specific_info_data()
            .ok_or(Error::UnexpectedBox {
                expected: "DecoderSpecificInfo (AudioSpecificConfig) in esds",
            })
    }

    /// Parse from the full box bytes (header + body).
    pub fn parse_box(data: &[u8]) -> Result<Self> {
        let header = BoxHeader::parse(data)?;
        if !header.box_type.is(b"esds") {
            return Err(Error::InvalidValue(InvalidValue::new(
                "box_type",
                header.box_type.to_u32() as u64,
                "expected 'esds'",
            )));
        }
        // ISO/IEC 14496-12:2026 §4.2: size == 0 means the box extends to the end of
        // the enclosing data; a declared size past `data` is rejected (r04-C4).
        let end = match header.size {
            0 => data.len(),
            size => usize::try_from(size).unwrap_or(usize::MAX),
        };
        // A caller may hand in a buffer longer than the box; the body ends
        // where the box does, never at the enclosing container's end.
        let body =
            data.get(header.header_size()..end.min(data.len()))
                .ok_or(Error::BufferTooShort(BufferTooShort::new(
                    end,
                    data.len(),
                    "esds box body",
                )))?;
        Self::parse_body(body)
    }

    /// Parse from the box body bytes (after the BoxHeader).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        // FullBox header: version(1) + flags(3)
        need_in(body, FULLBOX_EXTRA_SIZE, "esds FullBox header")?;
        let payload = &body[FULLBOX_EXTRA_SIZE..];

        // The payload is a single ES_Descriptor: tag + expandable size + body.
        // `ESDescriptor::parse` now reads that framing itself (the same bytes
        // `Serialize` writes — #1148), and records the size-varint width it
        // was authored with for re-serialization (r04-W24).
        let es_descriptor = ESDescriptor::parse(payload)?;

        Ok(Self { es_descriptor })
    }

    /// Create a new `EsdsBox` from an `ES_Descriptor`.
    pub fn new(es_descriptor: ESDescriptor) -> Self {
        Self { es_descriptor }
    }
}

impl Serialize for EsdsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + self.es_descriptor.serialized_len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "EsdsBox")?;
        let mut cursor = 0usize;
        // Box header
        cursor += crate::box_types::write_box_header(buf, b"esds", need)?;
        // FullBox: version=0, flags=0
        buf[cursor..cursor + core::mem::size_of::<u32>()]
            .copy_from_slice(&[0u8; core::mem::size_of::<u32>()]);
        cursor += core::mem::size_of::<u32>();
        // ES_Descriptor
        cursor += self.es_descriptor.serialize_into(&mut buf[cursor..])?;
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// MPEG4ExtensionDescriptorsBox — Box('m4ds') — ISO/IEC 14496-15:2017 §5.4.2.1
// ---------------------------------------------------------------------------

/// The MPEG-4 extension descriptors box — ISO/IEC 14496-15:2017 §5.4.2.1.2.
///
/// An `avc1`/`avc3` (or `avc2`/`avc4`) sample entry may carry an `m4ds` box
/// holding up to 255 descriptors that belong in the `ElementaryStreamDescriptor`
/// when the stream is used in an MPEG-4 systems context. They are not
/// `SLConfigDescriptor` or `DecoderConfigDescriptor` (§5.4.2.1.3), so each is
/// carried through the `esds` descriptor vocabulary ([`Descriptor`]) exactly as
/// its tag names it, and a tag this crate does not model stays verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Mpeg4ExtensionDescriptorsBox {
    descriptors: Vec<Descriptor>,
}

impl Mpeg4ExtensionDescriptorsBox {
    /// The box type.
    pub const FOURCC: [u8; BOX_TYPE_SIZE] = *b"m4ds";

    /// Build a box carrying `descriptors`.
    #[must_use]
    pub fn new(descriptors: Vec<Descriptor>) -> Self {
        Self { descriptors }
    }

    /// The descriptors, in wire order.
    #[must_use]
    pub fn descriptors(&self) -> &[Descriptor] {
        &self.descriptors
    }

    /// Parse the box body (after the 8-byte box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let mut cursor = 0usize;
        let mut descriptors = Vec::new();
        while cursor < body.len() {
            let descriptor = parse_descriptor(&body[cursor..])?;
            cursor += descriptor.serialized_len();
            descriptors.push(descriptor);
        }
        Ok(Self { descriptors })
    }

    /// Parse a whole box, header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if !item.four_cc().eq(&Self::FOURCC) {
            return Err(Error::UnexpectedBox { expected: "m4ds" });
        }
        Self::parse_body(item.payload())
    }
}

impl<'a> Parse<'a> for Mpeg4ExtensionDescriptorsBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for Mpeg4ExtensionDescriptorsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let body: usize = self
            .descriptors
            .iter()
            .map(Descriptor::serialized_len)
            .sum();
        box_len(BOX_HEADER_MIN_SIZE + body)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Mpeg4ExtensionDescriptorsBox")?;
        let mut cursor = write_box_header(buf, &Self::FOURCC, need)?;
        for descriptor in &self.descriptors {
            cursor += descriptor.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// ObjectDescriptorBox — FullBox('iods', 0, 0) — ISO/IEC 14496-14:2003 §5.1
// ---------------------------------------------------------------------------

/// The object descriptor box — ISO/IEC 14496-14:2003 §5.1.
///
/// The body is one `ObjectDescriptor` or `InitialObjectDescriptor`
/// (ISO/IEC 14496-1:2010 §7.2.6.3, §7.2.6.4) whose tag is written as
/// `MP4_OD_Tag` or `MP4_IOD_Tag` (§5.1.2), and whose `ES_Descriptor`s are
/// usually replaced by `ES_ID_Inc` descriptors naming a track. Both tags are
/// accepted, so an OD track's descriptor that this crate does not model is
/// still carried through [`Descriptor::Opaque`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ObjectDescriptorBox {
    version: u8,
    flags: u32,
    descriptor: Descriptor,
    size_width: usize,
}

impl ObjectDescriptorBox {
    /// The box type.
    pub const FOURCC: [u8; BOX_TYPE_SIZE] = *b"iods";

    /// Build one from an object or initial object descriptor.
    #[must_use]
    pub const fn new(descriptor: Descriptor) -> Self {
        Self {
            version: 0,
            flags: 0,
            descriptor,
            size_width: 1,
        }
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The object descriptor the box carries.
    #[must_use]
    pub const fn descriptor(&self) -> &Descriptor {
        &self.descriptor
    }

    /// Parse from the box body (after the 8-byte box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE, "iods FullBox header")?;
        let version = body[0];
        let flags = Reader::at(body, 1).u24("u24 field")?;
        let payload = &body[FULLBOX_EXTRA_SIZE..];
        need_in(payload, 1, "iods descriptor tag")?;
        let (size_width, _) = descriptor_header(payload)?;
        let descriptor = parse_descriptor(payload)?;

        Ok(Self {
            version,
            flags,
            descriptor,
            size_width,
        })
    }

    fn body_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + self.descriptor.serialized_len()
    }

    /// The descriptor bytes with the size varint its author wrote, so a size
    /// width GPAC's one-byte form or ffmpeg's four-byte form used is written
    /// back unchanged.
    fn descriptor_region(&self) -> Result<Vec<u8>> {
        let mut out = alloc::vec![0u8; self.descriptor.serialized_len()];
        let written = self.descriptor.serialize_into(&mut out)?;
        out.truncate(written);
        Ok(out)
    }
}

impl<'a> Parse<'a> for ObjectDescriptorBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if !item.four_cc().eq(&Self::FOURCC) {
            return Err(Error::UnexpectedBox { expected: "iods" });
        }
        Self::parse_body(item.payload())
    }
}

impl Serialize for ObjectDescriptorBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let descriptor = self.descriptor_region()?;
        let body = FULLBOX_EXTRA_SIZE + descriptor.len();
        need_out(
            buf,
            box_len(BOX_HEADER_MIN_SIZE + body),
            "ObjectDescriptorBox",
        )?;
        let mut cursor = write_full_box_header(
            buf,
            &Self::FOURCC,
            BOX_HEADER_MIN_SIZE + body,
            self.version,
            self.flags,
            false,
        )?;
        buf[cursor..cursor + descriptor.len()].copy_from_slice(&descriptor);
        cursor += descriptor.len();
        Ok(cursor)
    }
}

