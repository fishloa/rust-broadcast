use super::*;

/// Capacity slack over a Type 0 message's payload for its header and an
/// Extended Timestamp.
const TYPE0_CAPACITY_SLACK: usize = 16;

// ── ChunkWriter (outbound, §5.3) ─────────────────────────────────────────

/// Stateless-per-message outbound chunk writer (§5.3): serializes a
/// [`Message`] into chunk bytes at the current chunk size.
///
/// Simple, always-correct strategy: the first chunk is always Type 0 (full
/// absolute-timestamp header) and every continuation chunk is Type 3
/// (0-byte header, inheriting everything). This is spec-valid — Type 1/2's
/// more compact delta-based headers are a size optimisation this writer
/// does not perform.
#[derive(Debug, Clone)]
pub struct ChunkWriter {
    pub(super) chunk_size: ChunkSize,
}

impl Default for ChunkWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkWriter {
    /// New writer, chunk size at the §5.3 default (128 bytes).
    #[must_use]
    pub fn new() -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK_SIZE,
        }
    }

    /// Update the chunk size used for subsequent [`ChunkWriter::write`]
    /// calls (called on sending a Set Chunk Size protocol control message,
    /// §5.4.1). The value is adopted verbatim — a validated [`ChunkSize`]
    /// is never clamped — so the framing always matches the size the
    /// matching Set Chunk Size message announced.
    pub fn set_chunk_size(&mut self, chunk_size: ChunkSize) {
        self.chunk_size = chunk_size;
    }

    /// Serialize `msg` into chunk bytes at the current chunk size: a Type 0
    /// first chunk carrying up to `chunk_size` payload bytes, then Type 3
    /// continuation chunks for the remainder.
    ///
    /// # Errors
    /// Returns [`RtmpError::FieldOverflow`] if `msg.payload` is 16 MiB
    /// (2^24) or larger — `message_length` is a UI24 field (§5.3.1.2) and
    /// cannot represent it (#1129: unfixed, `payload.len() as u32` then the
    /// UI24 writer silently kept only the low 24 bits, misframing every
    /// later message on the chunk stream).
    ///
    /// Returns [`RtmpError::InvalidChunkStreamId`] if `msg.chunk_stream_id`
    /// is outside the basic header's encodable range (2..=65599). Every
    /// `chunk_stream_id` produced by [`ChunkAssembler::push`] satisfies this
    /// (`BasicHeader::parse` never yields one outside the range); callers
    /// building a `Message` from scratch must respect it.
    pub fn write(&mut self, msg: &Message) -> Result<Vec<u8>> {
        if !msg.chunk_stream_id.basic_header_encodable() {
            return Err(RtmpError::InvalidChunkStreamId {
                chunk_stream_id: msg.chunk_stream_id.get(),
            });
        }
        let chunk_size = usize::try_from(self.chunk_size.value()).unwrap_or(usize::MAX);
        let message_length = broadcast_core::len::fit_u24(msg.payload.len(), "message_length")?;
        let extended = needs_extended_timestamp(msg.timestamp.millis());

        let mut out = Vec::with_capacity(TYPE0_LEN + msg.payload.len() + TYPE0_CAPACITY_SLACK);

        let bh0 = BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: msg.chunk_stream_id,
        };
        let mh0 = MessageHeader::Type0 {
            timestamp: msg.timestamp,
            message_length,
            message_type_id: msg.message_type_id,
            message_stream_id: msg.message_stream_id,
        };
        write_serialized(&mut out, &bh0)?;
        write_serialized(&mut out, &mh0)?;

        let mut offset = 0usize;
        let take0 = chunk_size.min(msg.payload.len());
        out.extend_from_slice(&msg.payload[offset..offset + take0]);
        offset += take0;

        while offset < msg.payload.len() {
            let bh = BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: msg.chunk_stream_id,
            };
            write_serialized(&mut out, &bh)?;
            if extended {
                out.extend_from_slice(&msg.timestamp.millis().to_be_bytes());
            }
            let take = chunk_size.min(msg.payload.len() - offset);
            out.extend_from_slice(&msg.payload[offset..offset + take]);
            offset += take;
        }

        Ok(out)
    }
}

/// Serialize `item` and append the bytes to `out`.
///
/// # Errors
/// Propagates `item.serialize_into`'s error (for the [`BasicHeader`]s this is
/// used with, a `chunk_stream_id` outside the encodable range).
fn write_serialized<T: Serialize<Error = RtmpError>>(out: &mut Vec<u8>, item: &T) -> Result<()> {
    let len = item.serialized_len();
    let start = out.len();
    out.resize(start + len, 0);
    match item.serialize_into(&mut out[start..]) {
        Ok(n) => {
            out.truncate(start + n);
            Ok(())
        }
        Err(e) => {
            out.truncate(start);
            Err(e)
        }
    }
}

/// Test-only infallible wrapper over [`write_serialized`].
#[cfg(test)]
pub(super) fn write_serialized_ok<T: Serialize<Error = RtmpError>>(out: &mut Vec<u8>, item: &T) {
    write_serialized(out, item).expect("valid chunk_stream_id in test fixture");
}
