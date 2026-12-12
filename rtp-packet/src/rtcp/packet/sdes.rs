use super::*;

/// SDES item type (RFC 3550 §6.5). Byte-valued; type 0 is the item terminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SdesItemType {
    /// Canonical end-point identifier (CNAME = 1).
    CName,
    /// User name (NAME = 2).
    Name,
    /// Electronic mail address (EMAIL = 3).
    Email,
    /// Phone number (PHONE = 4).
    Phone,
    /// Geographic location (LOC = 5).
    Loc,
    /// Application / tool name+version (TOOL = 6).
    Tool,
    /// Notice / status (NOTE = 7).
    Note,
    /// Private extension (PRIV = 8).
    Priv,
    /// A type outside the RFC 3550 §6.5 set (never the 0 terminator).
    Unknown(u8),
}

/// SDES item type value: CNAME (RFC 3550 §6.5.1).
pub const SDES_CNAME: u8 = 1;
/// SDES item type value: NAME (RFC 3550 §6.5.2).
pub const SDES_NAME: u8 = 2;
/// SDES item type value: EMAIL (RFC 3550 §6.5.3).
pub const SDES_EMAIL: u8 = 3;
/// SDES item type value: PHONE (RFC 3550 §6.5.4).
pub const SDES_PHONE: u8 = 4;
/// SDES item type value: LOC (RFC 3550 §6.5.5).
pub const SDES_LOC: u8 = 5;
/// SDES item type value: TOOL (RFC 3550 §6.5.6).
pub const SDES_TOOL: u8 = 6;
/// SDES item type value: NOTE (RFC 3550 §6.5.7).
pub const SDES_NOTE: u8 = 7;
/// SDES item type value: PRIV (RFC 3550 §6.5.8).
pub const SDES_PRIV: u8 = 8;
/// SDES chunk item-list terminator (RFC 3550 §6.5).
const SDES_TERMINATOR: u8 = 0;

impl SdesItemType {
    /// Decode the wire item-type byte.
    pub fn from_type(t: u8) -> Self {
        match t {
            SDES_CNAME => SdesItemType::CName,
            SDES_NAME => SdesItemType::Name,
            SDES_EMAIL => SdesItemType::Email,
            SDES_PHONE => SdesItemType::Phone,
            SDES_LOC => SdesItemType::Loc,
            SDES_TOOL => SdesItemType::Tool,
            SDES_NOTE => SdesItemType::Note,
            SDES_PRIV => SdesItemType::Priv,
            other => SdesItemType::Unknown(other),
        }
    }

    /// The wire item-type byte.
    pub fn item_type(&self) -> u8 {
        match self {
            SdesItemType::CName => SDES_CNAME,
            SdesItemType::Name => SDES_NAME,
            SdesItemType::Email => SDES_EMAIL,
            SdesItemType::Phone => SDES_PHONE,
            SdesItemType::Loc => SDES_LOC,
            SdesItemType::Tool => SDES_TOOL,
            SdesItemType::Note => SDES_NOTE,
            SdesItemType::Priv => SDES_PRIV,
            SdesItemType::Unknown(t) => *t,
        }
    }

    /// The item-type byte to write, rejecting a non-canonical value: the type-0
    /// terminator, or an `Unknown` carrying a defined code (RFC 3550 §6.5).
    fn wire_type(&self) -> Result<u8> {
        match self {
            SdesItemType::Unknown(0) => Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "sdes_item_type",
                    0,
                    "item type 0 is the chunk terminator and cannot be carried as an item",
                ),
            )),
            _ if matches!(self, SdesItemType::Unknown(c) if *c != 0 && SdesItemType::from_type(*c) != *self) => {
                Err(Error::InvalidValue(
                    broadcast_core::error::InvalidValue::new(
                        "sdes_item_type",
                        self.item_type() as u64,
                        "Unknown must carry a code outside the defined RFC 3550 set, \
                             not a defined type",
                    ),
                ))
            }
            other => Ok(other.item_type()),
        }
    }

    /// Spec token for this item type.
    pub fn name(&self) -> &'static str {
        match self {
            SdesItemType::CName => "CNAME",
            SdesItemType::Name => "NAME",
            SdesItemType::Email => "EMAIL",
            SdesItemType::Phone => "PHONE",
            SdesItemType::Loc => "LOC",
            SdesItemType::Tool => "TOOL",
            SdesItemType::Note => "NOTE",
            SdesItemType::Priv => "PRIV",
            SdesItemType::Unknown(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(SdesItemType, Unknown);

/// A single SDES item: a typed, length-prefixed text field (RFC 3550 §6.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SdesItem {
    /// The item type.
    pub item_type: SdesItemType,
    /// The item text (up to 255 bytes; UTF-8 per §6.5).
    pub text: String,
}

/// An SDES chunk: an SSRC/CSRC plus its list of items (RFC 3550 §6.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SdesChunk {
    /// The SSRC or CSRC this chunk describes.
    pub source: u32,
    /// The chunk's items (in wire order), before the type-0 terminator.
    pub items: Vec<SdesItem>,
}

impl SdesChunk {
    /// On-the-wire byte length of this chunk **before** 32-bit padding:
    /// 4 (source) + Σ(2 + text.len()) + 1 (terminator).
    fn unpadded_len(&self) -> usize {
        WORD_LEN
            + self
                .items
                .iter()
                .map(|it| SDES_ITEM_HEADER_LEN + it.text.len())
                .sum::<usize>()
            + 1
    }

    /// Padded (32-bit-aligned) length of this chunk on the wire.
    fn padded_len(&self) -> usize {
        self.unpadded_len().div_ceil(WORD_LEN) * WORD_LEN
    }
}

/// RTCP Source Description (RFC 3550 §6.5, PT 202).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SourceDescription {
    /// The chunks (`SC` of them), one per described source.
    pub chunks: Vec<SdesChunk>,
    /// The trailing `P` (padding) octets, `None` when the packet carries none
    /// (RFC 3550 §6.5).
    pub padding: Option<RtcpPadding>,
}

impl<'a> Parse<'a> for SourceDescription {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (hdr, body, padding) = open_packet(
            bytes,
            PT_SOURCE_DESCRIPTION,
            "expected SDES (202)",
            "RTCP SDES",
            "RTCP SDES padding",
        )?;
        let mut chunks = Vec::with_capacity(hdr.count as usize);
        let mut off = 0;
        for _ in 0..hdr.count {
            let (chunk, consumed) = parse_sdes_chunk(&body[off..])?;
            chunks.push(chunk);
            off += consumed;
        }
        if off < body.len() {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "sdes_chunk_count",
                    hdr.count as u64,
                    "bytes remain after the declared chunk count",
                ),
            ));
        }
        Ok(SourceDescription { chunks, padding })
    }
}

/// Parse one SDES chunk starting at `bytes[0]`; return it and bytes consumed
/// (including the type-0 terminator and any 32-bit padding).
fn parse_sdes_chunk(bytes: &[u8]) -> Result<(SdesChunk, usize)> {
    let source = broadcast_core::wire::Reader::at(bytes, 0).u32("SDES chunk source")?;
    let mut off = WORD_LEN;
    let mut items = Vec::new();
    loop {
        let t = *bytes.get(off).ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(off + 1, bytes.len(), "SDES item type"),
        ))?;
        off += 1;
        if t == SDES_TERMINATOR {
            break;
        }
        let len = *bytes.get(off).ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(off + 1, bytes.len(), "SDES item length"),
        ))? as usize;
        off += 1;
        let end = off + len;
        let text_bytes = bytes.get(off..end).ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(end, bytes.len(), "SDES item text"),
        ))?;
        let text = core::str::from_utf8(text_bytes)
            .map(String::from)
            .map_err(|_| {
                Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                    "sdes_item_text",
                    0,
                    "not valid UTF-8",
                ))
            })?;
        items.push(SdesItem {
            item_type: SdesItemType::from_type(t),
            text,
        });
        off = end;
    }
    let padded = off.div_ceil(WORD_LEN) * WORD_LEN;
    need_in(bytes, padded, "SDES chunk padding")?;
    Ok((SdesChunk { source, items }, padded))
}

impl Serialize for SourceDescription {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        RTCP_HEADER_LEN
            + self.chunks.iter().map(SdesChunk::padded_len).sum::<usize>()
            + self.padding.as_ref().map_or(0, |p| p.octets().len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "SourceDescription")?;
        if self.chunks.len() > MAX_COUNT {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_source_count",
                    self.chunks.len() as u64,
                    "exceeds 5-bit SC field",
                ),
            ));
        }
        write_packet_header(
            &mut *buf,
            self.chunks.len() as u8,
            PT_SOURCE_DESCRIPTION,
            len,
            self.padding.is_some(),
        )?;
        let mut off = RTCP_HEADER_LEN;
        for chunk in &self.chunks {
            let padded = chunk.padded_len();
            // Zero the whole chunk region first so padding bytes are 0.
            for b in buf[off..off + padded].iter_mut() {
                *b = 0;
            }
            buf[off + SDES_CHUNK_SOURCE_OFFSET..off + WORD_LEN]
                .copy_from_slice(&chunk.source.to_be_bytes());
            let mut io = off + WORD_LEN;
            for item in &chunk.items {
                if item.text.len() > u8::MAX as usize {
                    return Err(Error::InvalidValue(
                        broadcast_core::error::InvalidValue::new(
                            "sdes_item_len",
                            item.text.len() as u64,
                            "exceeds 8-bit SDES item length",
                        ),
                    ));
                }
                buf[io + SDES_ITEM_TYPE_OFFSET] = item.item_type.wire_type()?;
                buf[io + SDES_ITEM_LENGTH_OFFSET] = item.text.len() as u8;
                buf[io + SDES_ITEM_TEXT_OFFSET..io + SDES_ITEM_TEXT_OFFSET + item.text.len()]
                    .copy_from_slice(item.text.as_bytes());
                io += SDES_ITEM_HEADER_LEN + item.text.len();
            }
            // buf[io] terminator (already zeroed); remaining padding zeroed.
            off += padded;
        }
        write_padding_tail(buf, off, &self.padding);
        Ok(len)
    }
}
