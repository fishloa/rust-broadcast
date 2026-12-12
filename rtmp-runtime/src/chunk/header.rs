use super::*;

/// Byte width of the Extended Timestamp field (§5.3.1.3).
pub(super) const EXTENDED_TIMESTAMP_LEN: usize = 4;

/// Byte width of a Type 0 message header (§5.3.1.2.1), excluding any
/// Extended Timestamp.
pub(super) const TYPE0_LEN: usize = 11;
/// Byte width of a Type 1 message header (§5.3.1.2.2), excluding any
/// Extended Timestamp.
pub(super) const TYPE1_LEN: usize = 7;
/// Byte width of a Type 2 message header (§5.3.1.2.3), excluding any
/// Extended Timestamp.
pub(super) const TYPE2_LEN: usize = 3;
/// Byte width of a Type 3 message header (§5.3.1.2.4): always empty.
pub(super) const TYPE3_LEN: usize = 0;

/// Chunk stream id (csid) offset added back on the 2-/3-byte basic header
/// forms (§5.3.1.1): both forms carry `csid - 64`.
pub(super) const BASIC_HEADER_CSID_OFFSET: u32 = 64;
/// The 2-byte basic header form's marker value in byte 0's low 6 bits.
pub(super) const BASIC_HEADER_2BYTE_MARKER: u8 = 0;
/// The 3-byte basic header form's marker value in byte 0's low 6 bits.
pub(super) const BASIC_HEADER_3BYTE_MARKER: u8 = 1;
/// Bit shift of the 2-bit `fmt` field within basic header byte 0.
const BASIC_HEADER_FMT_SHIFT: u8 = 6;

/// Mask of the 2-bit `fmt` field in the basic header's first byte (§5.3.1.1).
const BASIC_HEADER_FMT_MASK: u8 = 0x03;

/// Total lengths of the basic header's 2-byte and 3-byte forms.
const BASIC_HEADER_2BYTE_LEN: usize = 2;
const BASIC_HEADER_3BYTE_LEN: usize = 3;

/// Radix of the little-endian `csid - 64` high byte in the 3-byte form.
const CSID_HIGH_BYTE_RADIX: u32 = 256;
/// Mask for the low 6 bits of basic header byte 0 (the 1-byte csid, or the
/// 2-/3-byte form marker).
pub(super) const BASIC_HEADER_MARKER_MASK: u8 = 0x3F;

/// Smallest csid encodable in the basic header's 1-byte form (§5.3.1.1).
/// Csid values 0 and 1 are reserved as the 2-/3-byte form markers and so can
/// never appear as a literal 1-byte-form csid; csid 2 is additionally
/// reserved by the spec for low-level protocol control messages/commands but
/// remains structurally encodable.
pub(super) const BASIC_HEADER_1BYTE_MIN_CSID: u32 = 2;
/// Largest csid encodable in the basic header's 1-byte form.
pub(super) const BASIC_HEADER_1BYTE_MAX_CSID: u32 = 63;
/// Smallest csid encodable in the basic header's 2-byte form.
pub(super) const BASIC_HEADER_2BYTE_MIN_CSID: u32 = 64;
/// Largest csid encodable in the basic header's 2-byte form (csids 64-319
/// are also representable in the 3-byte form; 2-byte is the minimal one).
pub(super) const BASIC_HEADER_2BYTE_MAX_CSID: u32 = 319;
/// Smallest csid that requires the basic header's 3-byte form.
pub(super) const BASIC_HEADER_3BYTE_MIN_CSID: u32 = 320;
/// Largest csid the protocol supports at all (§5.3.1.1: "up to 65597 chunk
/// streams, IDs 3-65599" — the 3-byte form's 16-bit `csid - 64` field tops
/// out here).
pub(super) const BASIC_HEADER_3BYTE_MAX_CSID: u32 = 65599;

/// Byte shift of a multi-byte field's second byte.
const BYTE_SHIFT: u32 = 8;

// ── Basic Header (§5.3.1.1) ─────────────────────────────────────────────

/// One of the three basic header forms, chosen purely by csid range
/// (§5.3.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BasicHeaderForm {
    One,
    Two,
    Three,
}

/// The minimal basic-header form that can encode `csid`.
fn basic_header_form(csid: u32) -> Result<BasicHeaderForm> {
    match csid {
        BASIC_HEADER_1BYTE_MIN_CSID..=BASIC_HEADER_1BYTE_MAX_CSID => Ok(BasicHeaderForm::One),
        BASIC_HEADER_2BYTE_MIN_CSID..=BASIC_HEADER_2BYTE_MAX_CSID => Ok(BasicHeaderForm::Two),
        BASIC_HEADER_3BYTE_MIN_CSID..=BASIC_HEADER_3BYTE_MAX_CSID => Ok(BasicHeaderForm::Three),
        _ => Err(RtmpError::Malformed {
            what: "chunk stream id (must be 2..=65599)",
        }),
    }
}

/// Chunk Basic Header (§5.3.1.1): 1 to 3 bytes encoding the 2-bit `fmt` and
/// the chunk stream id (csid). Length depends only on the csid value; the
/// implementation SHOULD (and this [`Serialize`] impl does) use the smallest
/// form that holds the id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BasicHeader {
    /// Selects which of the 4 Chunk Message Header formats follows.
    pub fmt: Fmt,
    /// Chunk stream id. Valid range 2..=65599 on the wire (0/1 are the
    /// 2-/3-byte form markers, not real ids; 2 is further reserved by the
    /// spec for low-level protocol control messages/commands but is still a
    /// structurally valid basic-header value).
    pub chunk_stream_id: ChunkStreamId,
}

impl BasicHeader {
    /// Parse a basic header, also returning the bytes its wire form took. The
    /// form is the one the marker bits name, which for a csid in the 64..=319
    /// overlap range may be longer than the minimal one.
    ///
    /// # Errors
    /// [`RtmpError::BufferTooShort`] when `bytes` ends inside the header.
    pub fn parse_with_len(bytes: &[u8]) -> Result<(Self, usize)> {
        need_in(bytes, 1, "chunk basic header")?;
        let byte0 = bytes[0];
        let fmt = Fmt::from_bits((byte0 >> BASIC_HEADER_FMT_SHIFT) & BASIC_HEADER_FMT_MASK)?;
        let marker = byte0 & BASIC_HEADER_MARKER_MASK;

        let (csid, len) = match marker {
            BASIC_HEADER_2BYTE_MARKER => {
                need_in(
                    bytes,
                    BASIC_HEADER_2BYTE_LEN,
                    "chunk basic header (2-byte form)",
                )?;
                (
                    u32::from(bytes[1]) + BASIC_HEADER_CSID_OFFSET,
                    BASIC_HEADER_2BYTE_LEN,
                )
            }
            BASIC_HEADER_3BYTE_MARKER => {
                need_in(
                    bytes,
                    BASIC_HEADER_3BYTE_LEN,
                    "chunk basic header (3-byte form)",
                )?;
                // §5.3.1.1: csid = (byte2 * 256) + byte1 + 64 — byte 1 is
                // the low byte, byte 2 the high byte (little-endian).
                (
                    u32::from(bytes[1])
                        + u32::from(bytes[BASIC_HEADER_2BYTE_LEN]) * CSID_HIGH_BYTE_RADIX
                        + BASIC_HEADER_CSID_OFFSET,
                    BASIC_HEADER_3BYTE_LEN,
                )
            }
            literal => (u32::from(literal), 1),
        };

        Ok((
            BasicHeader {
                fmt,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
            len,
        ))
    }
}

impl<'a> Parse<'a> for BasicHeader {
    type Error = RtmpError;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_with_len(bytes).map(|(header, _)| header)
    }
}

impl Serialize for BasicHeader {
    type Error = RtmpError;

    fn serialized_len(&self) -> usize {
        match basic_header_form(self.chunk_stream_id.get()) {
            Ok(BasicHeaderForm::One) => 1,
            Ok(BasicHeaderForm::Two) => BASIC_HEADER_2BYTE_LEN,
            Ok(BasicHeaderForm::Three) => BASIC_HEADER_3BYTE_LEN,
            // Out-of-range csid: nominal upper bound. `serialize_into`
            // performs the real validation and returns the error.
            Err(_) => BASIC_HEADER_3BYTE_LEN,
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let form = basic_header_form(self.chunk_stream_id.get())?;
        let fmt_bits = self.fmt.to_bits() << BASIC_HEADER_FMT_SHIFT;

        match form {
            BasicHeaderForm::One => {
                need_out(buf, 1, "BasicHeader")?;
                buf[0] = fmt_bits | (self.chunk_stream_id.get() as u8);
                Ok(1)
            }
            BasicHeaderForm::Two => {
                need_out(buf, BASIC_HEADER_2BYTE_LEN, "BasicHeader")?;
                buf[0] = fmt_bits | BASIC_HEADER_2BYTE_MARKER;
                buf[1] = (self.chunk_stream_id.get() - BASIC_HEADER_CSID_OFFSET) as u8;
                Ok(BASIC_HEADER_2BYTE_LEN)
            }
            BasicHeaderForm::Three => {
                need_out(buf, BASIC_HEADER_3BYTE_LEN, "BasicHeader")?;
                buf[0] = fmt_bits | BASIC_HEADER_3BYTE_MARKER;
                let rel = self.chunk_stream_id.get() - BASIC_HEADER_CSID_OFFSET;
                buf[1] = rel as u8;
                buf[BASIC_HEADER_2BYTE_LEN] = (rel >> BYTE_SHIFT) as u8;
                Ok(BASIC_HEADER_3BYTE_LEN)
            }
        }
    }
}

// ── Message Header (§5.3.1.2) ───────────────────────────────────────────

/// Whether `field` (a 24-bit `timestamp`/`timestamp delta`) needs the 4-byte
/// Extended Timestamp (§5.3.1.3): any value `>= EXTENDED_TIMESTAMP_MARKER`.
pub(super) fn needs_extended_timestamp(field: u32) -> bool {
    field >= EXTENDED_TIMESTAMP_MARKER
}

/// Chunk Message Header: one of 4 formats selected by [`Fmt`] (§5.3.1.2),
/// carrying decreasing field sets — each format after Type 0 inherits the
/// fields it omits from the preceding chunk on the same chunk stream.
///
/// Reassembling that "preceding chunk" state (so Type 1/2/3 headers can be
/// resolved to absolute values) is a stateful job for the chunk-stream
/// reassembler (#738 Task 4), not this header type. In particular, a Type 3
/// header carrying zero bytes here does *not* by itself tell you whether an
/// Extended Timestamp follows it on the wire: per §5.3.1.3, a Type 3 chunk
/// carries the 4-byte Extended Timestamp when — and only when — the most
/// recent Type 0/1/2 chunk on the same csid itself used one. Deciding that
/// requires exactly that per-csid state, so [`MessageHeader::parse`] never
/// consumes an Extended Timestamp for `Fmt::Type3`; the reassembler must
/// apply this rule itself once it is tracking that state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MessageHeader {
    /// Type 0 (§5.3.1.2.1, 11 bytes on the wire before any Extended
    /// Timestamp). MUST be used at the start of a chunk stream and whenever
    /// the stream timestamp goes backward.
    Type0 {
        /// Absolute timestamp of the message (already resolved from any
        /// Extended Timestamp).
        timestamp: Timestamp,
        /// Length in bytes of the whole message (not the chunk payload).
        message_length: u32,
        /// Message type id (§6/§7.1).
        message_type_id: MessageTypeId,
        /// Message stream id. The wire encoding of this field alone is
        /// little-endian (§5.3.1.2.1).
        message_stream_id: MessageStreamId,
    },
    /// Type 1 (§5.3.1.2.2, 7 bytes before any Extended Timestamp). No
    /// message stream id — inherits the preceding chunk's.
    Type1 {
        /// Delta from the previous chunk's timestamp on this csid (already
        /// resolved from any Extended Timestamp).
        timestamp_delta: Duration,
        /// Length in bytes of the whole message.
        message_length: u32,
        /// Message type id (§6/§7.1).
        message_type_id: MessageTypeId,
    },
    /// Type 2 (§5.3.1.2.3, 3 bytes before any Extended Timestamp). Neither
    /// stream id nor message length included — both inherited.
    Type2 {
        /// Delta from the previous chunk's timestamp on this csid (already
        /// resolved from any Extended Timestamp).
        timestamp_delta: Duration,
    },
    /// Type 3 (§5.3.1.2.4, 0 bytes). Stream id, message length, message type
    /// id, and timestamp delta are all inherited from the preceding chunk on
    /// the same csid.
    Type3,
}

impl MessageHeader {
    /// Parse the message header that follows a [`BasicHeader`] carrying
    /// `fmt`. Returns the parsed variant and the number of bytes consumed
    /// from `bytes` — the fixed per-`fmt` header length, plus 4 more if a
    /// Type 0/1/2 field's 24-bit value read exactly [`EXTENDED_TIMESTAMP_MARKER`]
    /// (in which case the real, unresolved value is read from the following
    /// 4-byte big-endian Extended Timestamp — see §5.3.1.3).
    ///
    /// # Errors
    /// [`RtmpError::BufferTooShort`] if `bytes` does not hold the full fixed
    /// header (and, when signalled, the Extended Timestamp).
    pub fn parse(fmt: Fmt, bytes: &[u8]) -> Result<(Self, usize)> {
        match fmt {
            Fmt::Type0 => {
                need_in(bytes, TYPE0_LEN, "type 0 message header")?;
                let mut r = Reader::new(bytes);
                let raw_timestamp = r.u24("type 0 message header")?;
                let message_length = r.u24("type 0 message header")?;
                let message_type_id = MessageTypeId::from_u8(r.u8("type 0 message header")?);
                let message_stream_id = MessageStreamId::new(r.u32_le("type 0 message header")?);

                let (timestamp, consumed) = resolve_extended(raw_timestamp, bytes, TYPE0_LEN)?;

                Ok((
                    MessageHeader::Type0 {
                        timestamp,
                        message_length,
                        message_type_id,
                        message_stream_id,
                    },
                    consumed,
                ))
            }
            Fmt::Type1 => {
                need_in(bytes, TYPE1_LEN, "type 1 message header")?;
                let mut r = Reader::new(bytes);
                let raw_delta = r.u24("type 1 message header")?;
                let message_length = r.u24("type 1 message header")?;
                let message_type_id = MessageTypeId::from_u8(r.u8("type 1 message header")?);

                let (timestamp_delta, consumed) = resolve_delta(raw_delta, bytes, TYPE1_LEN)?;

                Ok((
                    MessageHeader::Type1 {
                        timestamp_delta,
                        message_length,
                        message_type_id,
                    },
                    consumed,
                ))
            }
            Fmt::Type2 => {
                need_in(bytes, TYPE2_LEN, "type 2 message header")?;
                let raw_delta = Reader::new(bytes).u24("type 2 message header")?;
                let (timestamp_delta, consumed) = resolve_delta(raw_delta, bytes, TYPE2_LEN)?;

                Ok((MessageHeader::Type2 { timestamp_delta }, consumed))
            }
            Fmt::Type3 => Ok((MessageHeader::Type3, TYPE3_LEN)),
        }
    }
}

/// Shared tail of Type 0/1/2 parsing: given the 24-bit field already read at
/// `bytes[..3]`, resolve it to its real value (reading the trailing 4-byte
/// Extended Timestamp if the field read the sentinel), and return
/// `(value, total_consumed)` where `total_consumed = fixed_len (+4)`.
fn resolve_extended(raw: u32, bytes: &[u8], fixed_len: usize) -> Result<(Timestamp, usize)> {
    if raw == EXTENDED_TIMESTAMP_MARKER {
        let need = fixed_len + EXTENDED_TIMESTAMP_LEN;
        need_in(bytes, need, "extended timestamp")?;
        let ext = Reader::at(bytes, fixed_len).u32("extended timestamp")?;
        Ok((Timestamp::from_millis(ext), need))
    } else {
        Ok((Timestamp::from_millis(raw), fixed_len))
    }
}

/// Shared tail of Type 1/2 parsing: resolve the 24-bit `timestamp delta`
/// field (plus its Extended Timestamp when the field read the sentinel) into
/// the span it stands for.
fn resolve_delta(raw: u32, bytes: &[u8], fixed_len: usize) -> Result<(Duration, usize)> {
    resolve_extended(raw, bytes, fixed_len).map(|(ts, n)| (ts.span(), n))
}

impl Serialize for MessageHeader {
    type Error = RtmpError;

    fn serialized_len(&self) -> usize {
        match self {
            MessageHeader::Type0 { timestamp, .. } => TYPE0_LEN + extended_len(timestamp.millis()),
            MessageHeader::Type1 {
                timestamp_delta, ..
            } => TYPE1_LEN + extended_len(delta_millis(*timestamp_delta)),
            MessageHeader::Type2 { timestamp_delta } => {
                TYPE2_LEN + extended_len(delta_millis(*timestamp_delta))
            }
            MessageHeader::Type3 => TYPE3_LEN,
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match *self {
            MessageHeader::Type0 {
                timestamp,
                message_length,
                message_type_id,
                message_stream_id,
            } => {
                let millis = timestamp.millis();
                let extended = needs_extended_timestamp(millis);
                let written = TYPE0_LEN + if extended { EXTENDED_TIMESTAMP_LEN } else { 0 };
                need_out(buf, written, "MessageHeader")?;
                let field = if extended {
                    EXTENDED_TIMESTAMP_MARKER
                } else {
                    millis
                };
                let mut w = Writer::new(buf);
                w.u24::<RtmpError>(field, "timestamp")?;
                w.u24::<RtmpError>(message_length, "message length")?;
                w.u8(message_type_id.to_u8(), "RTMP chunk header message type id")?;
                w.u32_le(
                    message_stream_id.get(),
                    "RTMP chunk header message stream id",
                )?;
                if extended {
                    w.u32(millis, "RTMP chunk header extended timestamp")?;
                }
                Ok(written)
            }
            MessageHeader::Type1 {
                timestamp_delta,
                message_length,
                message_type_id,
            } => {
                let millis = delta_millis(timestamp_delta);
                let extended = needs_extended_timestamp(millis);
                let written = TYPE1_LEN + if extended { EXTENDED_TIMESTAMP_LEN } else { 0 };
                need_out(buf, written, "MessageHeader")?;
                let field = if extended {
                    EXTENDED_TIMESTAMP_MARKER
                } else {
                    millis
                };
                let mut w = Writer::new(buf);
                w.u24::<RtmpError>(field, "timestamp")?;
                w.u24::<RtmpError>(message_length, "message length")?;
                w.u8(message_type_id.to_u8(), "RTMP chunk header message type id")?;
                if extended {
                    w.u32(millis, "RTMP chunk header extended timestamp")?;
                }
                Ok(written)
            }
            MessageHeader::Type2 { timestamp_delta } => {
                let millis = delta_millis(timestamp_delta);
                let extended = needs_extended_timestamp(millis);
                let written = TYPE2_LEN + if extended { EXTENDED_TIMESTAMP_LEN } else { 0 };
                need_out(buf, written, "MessageHeader")?;
                let field = if extended {
                    EXTENDED_TIMESTAMP_MARKER
                } else {
                    millis
                };
                let mut w = Writer::new(buf);
                w.u24::<RtmpError>(field, "timestamp")?;
                if extended {
                    w.u32(millis, "RTMP chunk header extended timestamp")?;
                }
                Ok(written)
            }
            MessageHeader::Type3 => Ok(0),
        }
    }
}

/// The 32-bit wire value a timestamp delta stands for (a span is rounded down
/// to the whole millisecond the field carries, §5.3.1.2).
fn delta_millis(delta: Duration) -> u32 {
    u32::try_from(delta.as_millis()).unwrap_or(u32::MAX)
}

/// Extra bytes (0 or 4) [`Serialize`] will write for a 24-bit
/// `timestamp`/`timestamp delta` value.
fn extended_len(field: u32) -> usize {
    if needs_extended_timestamp(field) {
        EXTENDED_TIMESTAMP_LEN
    } else {
        0
    }
}
