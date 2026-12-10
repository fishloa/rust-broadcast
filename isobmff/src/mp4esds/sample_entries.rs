use super::*;

// ---------------------------------------------------------------------------
// ``mp4v``/``mp4a``/``mp4s``/``m4ae`` — ISO/IEC 14496-14 §5.6 (2003) / §6.7 (2020)
// ---------------------------------------------------------------------------

/// Parse an `esds` child box, writing its header back around its payload.
pub(super) fn esds_from_child(child: &crate::box_support::OpaqueBox) -> Option<EsdsBox> {
    let len = BOX_HEADER_MIN_SIZE + child.data.len();
    let mut bytes = alloc::vec![0u8; len];
    write_box_header(&mut bytes, &child.box_type, len).ok()?;
    bytes[BOX_HEADER_MIN_SIZE..].copy_from_slice(&child.data);
    EsdsBox::parse_box(&bytes).ok()
}

/// An MPEG-4 audio sample entry: the enhancement-layer entry `m4ae`
/// (ISO/IEC 14496-14:2020 §6.7, read from the published edition,
/// `private/specs-verified/mpeg/mp4/iso-iec-14496-14-2020-m4ae.md`) or the plain `mp4a` the crate already types
/// as [`crate::init_segment::Mp4aSampleEntry`].
///
/// Both are an `AudioSampleEntry` whose children start with the `esds` box;
/// `m4ae` marks a track that cannot be decoded without the audio track its
/// `dpnd` track reference names. The entry's fields and children are carried
/// verbatim, so a real file round-trips.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Mp4AudioEnhancementSampleEntry {
    entry: crate::init_segment::ParsedAudioSampleEntry,
}

impl Mp4AudioEnhancementSampleEntry {
    /// Bytes of the fixed part before the children, QuickTime extension
    /// included.
    pub(crate) fn fixed_len(&self) -> usize {
        self.entry.fixed_len()
    }

    /// The box type.
    pub const FOURCC: [u8; BOX_TYPE_SIZE] = *b"m4ae";
    /// The `esds` box type.
    const ESDS: [u8; BOX_TYPE_SIZE] = *b"esds";

    /// Build a mono entry at `sample_rate_hz` with no children.
    #[must_use]
    pub fn new(sample_rate_hz: u16) -> Self {
        Self {
            entry: crate::init_segment::ParsedAudioSampleEntry {
                reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
                entry_version: 0,
                reserved_1: [0; crate::init_segment::AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
                data_reference_index: DATA_REFERENCE_INDEX_SELF,
                channelcount: 1,
                samplesize: SAMPLE_SIZE_16,
                compression_id_and_packet_size: [0; core::mem::size_of::<u32>()],
                samplerate: u32::from(sample_rate_hz) << SAMPLERATE_INTEGER_SHIFT,
                quicktime: None,
                config_boxes: Vec::new(),
                trailing: Vec::new(),
            },
        }
    }

    /// `channelcount`.
    #[must_use]
    pub const fn channelcount(&self) -> u16 {
        self.entry.channelcount
    }

    /// The 16.16 `samplerate` field as written.
    #[must_use]
    pub const fn samplerate(&self) -> u32 {
        self.entry.samplerate
    }

    /// Every child box after the fixed part, verbatim.
    #[must_use]
    pub fn config_boxes(&self) -> &[crate::box_support::OpaqueBox] {
        &self.entry.config_boxes
    }

    /// The `esds` box this entry carries, parsed (§5.6.1: it is mandatory).
    #[must_use]
    pub fn esds(&self) -> Option<EsdsBox> {
        self.entry
            .config_boxes
            .iter()
            .find(|b| b.box_type == Self::ESDS)
            .and_then(esds_from_child)
    }

    /// Parse an `m4ae` entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let compact = compact_form(bytes)?;
        let item = parse_box(&compact)?.0;
        if !item.four_cc().eq(&Self::FOURCC) {
            return Err(Error::UnexpectedBox { expected: "m4ae" });
        }
        Ok(Self {
            entry: crate::init_segment::parse_audio_sample_entry(
                &compact,
                "MPEG-4 audio enhancement sample entry",
            )?,
        })
    }
}

impl<'a> Parse<'a> for Mp4AudioEnhancementSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for Mp4AudioEnhancementSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        crate::init_segment::audio_sample_entry_serialized_len(
            &self.entry.quicktime,
            &self.entry.config_boxes,
            &self.entry.trailing,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        crate::init_segment::serialize_audio_sample_entry(
            buf,
            crate::init_segment::AudioSampleEntryFields {
                fourcc: &Self::FOURCC,
                reserved: self.entry.reserved,
                entry_version: self.entry.entry_version,
                reserved_1: self.entry.reserved_1,
                data_reference_index: self.entry.data_reference_index,
                channelcount: self.entry.channelcount,
                samplesize: self.entry.samplesize,
                compression_id_and_packet_size: self.entry.compression_id_and_packet_size,
                samplerate: self.entry.samplerate,
                quicktime: &self.entry.quicktime,
                config_boxes: &self.entry.config_boxes,
                trailing: &self.entry.trailing,
            },
        )
    }
}

/// The MPEG-4 generic sample entry (`mp4s`) — ISO/IEC 14496-14:2003 §5.6.
///
/// `SampleEntry`'s six reserved bytes and `data_reference_index`, then the
/// `esds` box. It describes every MPEG-4 stream that is neither visual nor
/// audio.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Mp4sSampleEntry {
    data_reference_index: u16,
    children: Vec<crate::box_support::OpaqueBox>,
}

impl Mp4sSampleEntry {
    /// The box type.
    pub const FOURCC: [u8; BOX_TYPE_SIZE] = *b"mp4s";
    /// The `esds` box type.
    const ESDS: [u8; BOX_TYPE_SIZE] = *b"esds";

    /// Build an entry with no children and data reference 1.
    #[must_use]
    pub fn new() -> Self {
        Self {
            data_reference_index: DATA_REFERENCE_INDEX_SELF,
            children: Vec::new(),
        }
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// Every child box after the fixed part, verbatim.
    #[must_use]
    pub fn children(&self) -> &[crate::box_support::OpaqueBox] {
        &self.children
    }

    /// The `esds` box this entry carries, parsed (§5.6.1: it is mandatory).
    #[must_use]
    pub fn esds(&self) -> Option<EsdsBox> {
        self.children
            .iter()
            .find(|b| b.box_type == Self::ESDS)
            .and_then(esds_from_child)
    }

    /// Parse a whole entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let compact = compact_form(bytes)?;
        let item = parse_box(&compact)?.0;
        if !item.four_cc().eq(&Self::FOURCC) {
            return Err(Error::UnexpectedBox { expected: "mp4s" });
        }
        let body = item.payload();
        need_in(
            body,
            SAMPLE_ENTRY_RESERVED_LEN + core::mem::size_of::<u16>(),
            "mp4s",
        )?;
        let data_reference_index = Reader::at(body, SAMPLE_ENTRY_RESERVED_LEN).u16("u16 field")?;
        let (children, _) = crate::box_support::capture_children(
            &body[SAMPLE_ENTRY_RESERVED_LEN + core::mem::size_of::<u16>()..],
        )
        .into_parts();
        Ok(Self {
            data_reference_index,
            children,
        })
    }

    fn body_len(&self) -> usize {
        SAMPLE_ENTRY_RESERVED_LEN
            + core::mem::size_of::<u16>()
            + self
                .children
                .iter()
                .map(crate::box_support::OpaqueBox::serialized_len)
                .sum::<usize>()
    }
}

impl Default for Mp4sSampleEntry {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Parse<'a> for Mp4sSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for Mp4sSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "Mp4sSampleEntry")?;
        let mut cursor =
            write_box_header(buf, &Self::FOURCC, BOX_HEADER_MIN_SIZE + self.body_len())?;
        buf[cursor..cursor + SAMPLE_ENTRY_RESERVED_LEN].fill(0);
        cursor += SAMPLE_ENTRY_RESERVED_LEN;
        buf[cursor..cursor + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.data_reference_index.to_be_bytes());
        cursor += core::mem::size_of::<u16>();
        for (index, child) in self.children.iter().enumerate() {
            cursor +=
                child.serialize_child_into(&mut buf[cursor..], index + 1 == self.children.len())?;
        }
        Ok(cursor)
    }
}

