use super::*;

/// Drop the consumed prefix once it is more than this fraction of `pending`.
const COMPACT_PREFIX_DIVISOR: usize = 2;

/// Factor giving the not-yet-parsed `pending` budget its backstop.
const PENDING_BUDGET_FACTOR: usize = 2;

// ── ChunkAssembler (stateful inbound reassembly, §5.3) ──────────────────

/// Per-csid reassembly state: the most recently resolved header fields (used
/// by `fmt` 1/2/3 to inherit the fields they omit) plus the payload
/// accumulated so far for the message currently in progress on this csid.
#[derive(Debug, Clone, Default)]
pub(super) struct CsidState {
    /// Absolute timestamp of the current/most recent message on this csid.
    pub(super) timestamp: Timestamp,
    /// Delta most recently applied to reach `timestamp` — re-applied
    /// unchanged when a Type 3 chunk begins a new message (inherits the
    /// prior delta). Per §3.1.2 Type 3: when a Type 3 chunk immediately
    /// follows a Type 0 chunk with no intervening Type 1/2, its implied
    /// delta equals the Type 0 chunk's own absolute timestamp — so a Type 0
    /// chunk seeds this field with its `timestamp`, not `0`.
    pub(super) timestamp_delta: Duration,
    /// Total length in bytes of the current/most recent message.
    pub(super) message_length: u32,
    /// Message type id of the current/most recent message. `None` until the
    /// first Type 0/1 header on this csid, since a Type 3 chunk inherits it.
    pub(super) message_type_id: Option<MessageTypeId>,
    /// Message stream id of the current/most recent message.
    pub(super) message_stream_id: MessageStreamId,
    /// Whether the most recent Type 0/1/2 header on this csid used the
    /// Extended Timestamp (§5.3.1.3) — a Type 3 chunk then also carries (and
    /// must consume) that 4-byte field, per csid, until the next Type 0/1/2
    /// changes the flag.
    pub(super) extended: bool,
    /// Whether a Type 0/1/2 header has ever been seen on this csid (Type
    /// 1/2/3 headers inherit from it; nothing to inherit before the first
    /// Type 0).
    pub(super) initialized: bool,
    /// Whether a message is currently mid-accumulation on this csid (a
    /// prior chunk started it but its `message_length` bytes are not all
    /// in yet). Distinguishes, for a Type 3 chunk, a **continuation** of
    /// that in-progress message (`true`) from the **start of a new**
    /// message reusing the prior header (`false`, at a message boundary) —
    /// `payload.len()` alone can't tell them apart once a message has
    /// completed and `payload` was reset to empty for the next one.
    pub(super) in_progress: bool,
    /// Payload bytes accumulated so far for the message in progress
    /// (`message_length` total once complete). Reset to empty once a
    /// message completes.
    pub(super) payload: Vec<u8>,
    /// The #1108/RTMP-W1 aggregate-budget reservation currently held by
    /// this csid's in-progress message (its full declared
    /// `message_length`, charged when the message opened — see
    /// [`ChunkAssembler::in_progress_bytes`]). `None` when no message is
    /// in progress on this csid (the reservation was released when the
    /// message completed, or there never was one). The authoritative copy
    /// of the amount to credit back on completion, overwrite, or abort.
    pub(super) reserved: Option<u32>,
    /// Bytes still to consume of an over-limit message being discarded
    /// rather than buffered (see [`ChunkAssembler::take_damage`]). Non-zero
    /// only while such a message is in flight; its payload bytes are never
    /// accumulated, so a peer cannot hold this session's buffer open with a
    /// header it will not fill.
    pub(super) discarding: u32,
}

/// Stateful inbound chunk reassembler (§5.3): feed inbound bytes, get back
/// each complete [`Message`] as soon as its last chunk arrives.
///
/// Maintains per-`chunk_stream_id` state, so multiple chunk streams may be
/// interleaved on the same connection (as the wire format requires) and are
/// each reassembled independently.
#[derive(Debug)]
pub struct ChunkAssembler {
    pub(super) chunk_size: ChunkSize,
    pub(super) csids: BTreeMap<ChunkStreamId, CsidState>,
    /// Bytes carried over from input that did not yet form a complete
    /// chunk (partial basic header, message header, extended timestamp, or
    /// payload slice). The consumed prefix stays in place until
    /// [`Self::compact`] drops it.
    pub(super) pending: Vec<u8>,
    /// How many bytes at the front of `pending` have already been consumed
    /// by chunks parsed by earlier [`Self::next_message`] calls but not yet
    /// physically dropped. Dropping the prefix is deferred until it is at
    /// least half of `pending` or input is fed again, so a burst of small
    /// messages costs one memmove instead of one per message (see
    /// [`Self::compact`]).
    pub(super) cursor: usize,
    /// Total payload bytes currently reserved across all in-progress
    /// (incomplete) messages — #1108/RTMP-W1. A new message reserves its
    /// full declared `message_length` the moment its header validates, so
    /// the ceiling bounds what a peer can *hold open*, not just what it
    /// has paid for in bytes sent (a header alone can declare 8 MiB).
    /// Maintained incrementally (updated in [`Self::try_parse_one`]
    /// wherever a message opens, completes, or aborts) rather than
    /// recomputed per chunk, and checked against `max_in_progress_bytes`
    /// before any reservation is made.
    pub(super) in_progress_bytes: usize,
    /// Payload bytes of a discarded chunk that have not arrived yet: the chunk was framed (its
    /// header consumed) but its payload is dropped as it comes, never buffered.
    pub(super) skip: usize,
    /// The caller's bounds, `max_in_progress_bytes` being the ceiling for `in_progress_bytes`.
    pub(super) limits: ChunkLimits,
    /// Reports for content this assembler skipped, in the order the skips
    /// happened. The caller drains them with [`Self::take_damage`] after
    /// each parse and hands each to its own policy: reassembly itself never
    /// decides what a skip means.
    pub(super) damage: Vec<broadcast_core::damage::Damage>,
}

impl ChunkAssembler {
    /// New assembler, chunk size at the §5.3 default (128 bytes), held to the caller's `limits`.
    #[must_use]
    pub fn new(limits: ChunkLimits) -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK_SIZE,
            csids: BTreeMap::new(),
            pending: Vec::new(),
            cursor: 0,
            in_progress_bytes: 0,
            skip: 0,
            limits,
            damage: Vec::new(),
        }
    }

    /// Bytes held by the payload buffers of in-progress messages, counted by capacity. An
    /// aborted, interrupted or discarded message gives its allocation back, so this tracks what a
    /// peer can make the connection keep and stays within what [`ChunkLimits`] admits (the
    /// receive buffer has its own backstop in [`Self::next_message`]).
    #[must_use]
    pub fn retained_payload_bytes(&self) -> usize {
        self.csids
            .values()
            .map(|state| state.payload.capacity())
            .sum()
    }

    /// Reports for the content skipped since the last call: a message an
    /// interrupting header or an `Abort` discarded, a message above the
    /// length ceiling consumed without being buffered, and a message the
    /// caller's in-progress budget refused. Each is a
    /// [`broadcast_core::damage::Damage`] for the session to publish through
    /// its event channel.
    pub fn take_damage(&mut self) -> Vec<broadcast_core::damage::Damage> {
        core::mem::take(&mut self.damage)
    }

    /// The timestamp of the message in progress on `csid`, if any — the
    /// media time a report about that message names.
    fn in_progress_timestamp(&self, csid: ChunkStreamId) -> Option<u32> {
        self.csids
            .get(&csid)
            .filter(|state| state.in_progress)
            .map(|state| state.timestamp.millis())
    }

    /// Set the ceiling on total payload bytes buffered across all
    /// in-progress messages (#1108/RTMP-W1).
    #[must_use]
    pub fn with_max_in_progress_bytes(mut self, max_in_progress_bytes: usize) -> Self {
        self.limits.max_in_progress_bytes = max_in_progress_bytes;
        self
    }

    /// Builder form of [`Self::set_chunk_size`].
    #[must_use]
    pub fn with_chunk_size(mut self, chunk_size: ChunkSize) -> Self {
        self.set_chunk_size(chunk_size);
        self
    }

    /// Update the chunk size in effect for subsequent chunks (called on
    /// receipt of a Set Chunk Size protocol control message, §5.4.1). Per
    /// `private/specs-verified/rtmp/rtmp-runtime/rtmp.md` §3's transcription of §5.4.1 ("Default max chunk size
    /// is 128; SHOULD be ≥ 128, MUST be ≥ 1"), 128 is only a `SHOULD` for a
    /// *sender* choosing what to announce — a peer that announces (and
    /// then frames its own chunks at) a smaller value is still wire-legal,
    /// and this side must parse at whatever size the peer actually
    /// announced or every later chunk boundary is misparsed. So any
    /// validated [`ChunkSize`] is adopted verbatim; it is never clamped to
    /// a different size, since parsing at any size but the announced one
    /// mis-frames the stream silently.
    pub fn set_chunk_size(&mut self, chunk_size: ChunkSize) {
        self.chunk_size = chunk_size;
    }

    /// Adopt the chunk size the peer announced with Set Chunk Size (§5.4.1), unless it is above
    /// the caller's [`ChunkLimits::max_chunk_size`].
    ///
    /// # Errors
    /// [`RtmpError::ChunkSizeOutOfRange`] for an announcement above the ceiling; the size in
    /// effect is left unchanged.
    pub fn adopt_peer_chunk_size(&mut self, chunk_size: ChunkSize) -> Result<()> {
        if chunk_size.value() > self.limits.max_chunk_size {
            return Err(RtmpError::chunk_size_out_of_range(chunk_size.value()));
        }
        self.chunk_size = chunk_size;
        Ok(())
    }

    /// Discard any partially-received message on `csid` (§5.4.2 Abort
    /// Message). A no-op if `csid` has no in-progress message.
    ///
    /// #1108/RTMP-W2: without this, `Abort` was accepted and silently
    /// ignored, so `in_progress` stayed `true` and the next Type 3 chunk
    /// that actually starts a *new* message on that csid was instead
    /// appended to the aborted payload as a continuation — `message_length`
    /// bytes later, a corrupted merged message came out.
    ///
    /// The discarded message is reported through [`Self::take_damage`]: the
    /// sender told the session to drop it, so the report is informational,
    /// but a viewer never sees that content and a host that counts losses
    /// must be able to count this one.
    pub fn abort(&mut self, csid: ChunkStreamId) {
        let aborted = self.in_progress_timestamp(csid);
        if let Some(state) = self.csids.get_mut(&csid) {
            if state.in_progress {
                let released = state.reserved.take().unwrap_or(0) as usize;
                self.in_progress_bytes = self.in_progress_bytes.saturating_sub(released);
            }
            state.payload = Vec::new();
            state.in_progress = false;
            state.discarding = 0;
        }
        if let Some(timestamp) = aborted {
            self.damage.push(crate::damage::message_aborted(timestamp));
        }
    }

    /// Feed inbound bytes; returns each complete [`Message`] decoded from
    /// the buffer (in arrival order), leaving any trailing partial chunk or
    /// partial message buffered internally for the next call.
    ///
    /// Callers that need to react to a message's side effects (e.g. a Set
    /// Chunk Size protocol control message, §5.4.1) **before** parsing the
    /// bytes that follow it in the same input — because the sender may
    /// switch to the new chunk size for its very next chunk — should use the
    /// crate-internal incremental `feed`/`next_message` pair instead,
    /// dispatching each message immediately. `push` collects every message
    /// from `input` under a single, unchanging `chunk_size`, which
    /// misparses a buffer that itself contains a Set Chunk Size followed by
    /// chunks already framed at the new size (see
    /// [`ServerSession`](crate::server::ServerSession), which uses the
    /// incremental form for exactly this reason).
    ///
    /// # Errors
    /// [`RtmpError::Malformed`] on structurally invalid input (e.g. a Type
    /// 1/2/3 chunk on a csid that has never seen a Type 0). Never errors
    /// merely because the input ends mid-chunk — that is buffered, not an
    /// error.
    pub fn push(&mut self, input: &[u8]) -> Result<Vec<Message>> {
        self.feed(input);
        let mut out = Vec::new();
        while let Some(msg) = match self.next_message() {
            Ok(Some(msg)) => Some(msg),
            Ok(None) => return Ok(out),
            Err(e) => return Err(e),
        } {
            out.push(msg);
        }
        Ok(out)
    }

    /// Buffer inbound bytes without parsing them yet. Pair with repeated
    /// calls to [`next_message`](Self::next_message) to parse and dispatch
    /// one message at a time (see [`push`](Self::push)'s docs for why this
    /// matters for Set Chunk Size).
    ///
    /// Nothing is parsed here, so this never fails: an incomplete chunk or
    /// message stays buffered until more bytes arrive.
    pub fn feed(&mut self, input: &[u8]) {
        self.compact();
        self.pending.extend_from_slice(input);
    }

    /// Bytes [`feed`](Self::feed)ed that [`next_message`](Self::next_message)
    /// has not yet consumed. A caller that feeds one input slice at a time
    /// pairs this with [`swap_pending`](Self::swap_pending) to recover how
    /// much of that slice has been parsed.
    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.pending.len() - self.cursor
    }

    /// Replace the bytes [`feed`](Self::feed)ed so far with `now`, returning
    /// what was there: the bytes a caller fed that are still unparsed. A
    /// caller that has the original input still in hand (the common case:
    /// one `on_bytes` call) passes what remains after its own offset and
    /// gets back exactly the bytes it fed that never formed a chunk — no
    /// re-derivation from byte counts, and nothing parsed at a stale chunk
    /// size.
    pub fn swap_pending(&mut self, now: &[u8]) -> Vec<u8> {
        let consumed = self.cursor;
        let previous = core::mem::replace(&mut self.pending, Vec::from(now));
        self.cursor = 0;
        previous.get(consumed..).unwrap_or_default().to_vec()
    }

    fn complete_message(&mut self, parsed: &ParsedChunk) -> Result<Message> {
        let state = self
            .csids
            .get_mut(&parsed.csid)
            .ok_or(RtmpError::ChunkStreamState {
                chunk_stream_id: parsed.csid.get(),
                what: "chunk committed but its csid entry is missing",
            })?;
        state.in_progress = false;
        let released = state.reserved.take().unwrap_or(0) as usize;
        self.in_progress_bytes = self.in_progress_bytes.saturating_sub(released);
        Ok(Message {
            chunk_stream_id: parsed.csid,
            timestamp: state.timestamp,
            message_type_id: state.message_type_id.ok_or(RtmpError::ChunkStreamState {
                chunk_stream_id: parsed.csid.get(),
                what: "completed message has no message type id",
            })?,
            message_stream_id: state.message_stream_id,
            payload: core::mem::take(&mut state.payload),
        })
    }

    /// Parse and return the next complete [`Message`] out of the
    /// previously-[`feed`](Self::feed) bytes, or `Ok(None)` if what remains
    /// buffered isn't (yet) a complete message. Internally keeps parsing
    /// individual chunks — which may belong to other interleaved csids, or
    /// be a non-final chunk of the same in-progress message — until either a
    /// full message is assembled or the buffered bytes run out.
    ///
    /// Each chunk's payload bytes are appended in place to that csid's own
    /// persistent `CsidState::payload` buffer (never cloned), and the
    /// consumed prefix of `pending` is only physically dropped once it is
    /// more than half the buffer (or the next `feed` arrives), not once per
    /// message. A burst of small messages in one buffer therefore costs one
    /// memmove instead of one per message, while a message split across many
    /// small chunks (e.g. an 8 MiB message at a 1-byte chunk size) costs
    /// O(`message_length`) overall.
    ///
    /// Because each call stops at one message, the caller can apply that
    /// message's effect on the chunk stream (a Set Chunk Size, §5.4.1) with
    /// [`set_chunk_size`](Self::set_chunk_size) before the next call parses
    /// the bytes that follow it. When the buffered bytes and the caller's
    /// input overlap (one input buffer carries the control message and the
    /// chunks framed after it), [`swap_pending`](Self::swap_pending) hands
    /// back what was fed but never parsed, so the caller can re-feed exactly
    /// those bytes and nothing is parsed twice or at the old size:
    ///
    /// ```
    /// use rtmp_runtime::chunk::{ChunkAssembler, ChunkLimits, ChunkWriter, Message};
    /// use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
    /// use rtmp_runtime::message::{ChunkSize, MessageTypeId, ProtocolControl};
    ///
    /// let mut writer = ChunkWriter::new();
    /// let mut wire = Vec::new();
    /// let control = ProtocolControl::SetChunkSize(ChunkSize::new(4096).unwrap()).to_message();
    /// wire.extend_from_slice(&writer.write(&control)?);
    /// writer.set_chunk_size(ChunkSize::new(4096)?);
    /// let media = Message {
    ///     chunk_stream_id: ChunkStreamId::new(4),
    ///     timestamp: Timestamp::from_millis(0),
    ///     message_type_id: MessageTypeId::Audio,
    ///     message_stream_id: MessageStreamId::new(1),
    ///     payload: vec![0u8; 5000],
    /// };
    /// wire.extend_from_slice(&writer.write(&media)?);
    ///
    /// let mut assembler = ChunkAssembler::new(ChunkLimits::for_profile(broadcast_core::Profile::Server)
    ///     .with_max_chunk_size(1 << 20)
    ///     .with_max_message_len(1 << 20)
    ///     .with_max_csids(64)
    ///     .with_max_in_progress_bytes(1 << 22));
    /// let mut rest: &[u8] = &wire;
    /// let mut sizes = Vec::new();
    /// assembler.feed(&wire);
    /// loop {
    ///     let message = match assembler.next_message()? {
    ///         Some(message) => message,
    ///         None => break,
    ///     };
    ///     if message.message_type_id == MessageTypeId::SetChunkSize {
    ///         if let Some(ProtocolControl::SetChunkSize(size)) =
    ///             ProtocolControl::from_message(&message)?
    ///         {
    ///             let boundary = rest.len() - assembler.pending_len();
    ///             assembler.set_chunk_size(size);
    ///             rest = rest.get(boundary..).unwrap_or_default();
    ///             assembler.swap_pending(rest);
    ///         }
    ///         continue;
    ///     }
    ///     sizes.push(message.payload.len());
    /// }
    /// # assert_eq!(sizes, vec![5000]);
    /// # Ok::<(), rtmp_runtime::RtmpError>(())
    /// ```
    ///
    /// # Errors
    /// Same as [`push`](Self::push).
    pub fn next_message(&mut self) -> Result<Option<Message>> {
        let limits = self.limits;
        let max_in_progress_bytes = limits.max_in_progress_bytes;
        // #1108/RTMP-W1 defence-in-depth: cap the not-yet-parsed `pending`
        // receive buffer at twice the in-progress budget. The primary bound
        // is in `try_parse_one` below, which never buffers more than the
        // budget for a message and consumes an over-limit one without
        // holding it; this backstop covers the residual slack of bytes that
        // belong to no reserved message (a caller that keeps feeding
        // unparsed input despite errors) plus at most one unreserved
        // in-flight header's worth.
        let pending_ceiling = max_in_progress_bytes.saturating_mul(PENDING_BUDGET_FACTOR);
        if self.pending.len() - self.cursor > pending_ceiling {
            return Err(RtmpError::InputBudgetExceeded {
                max: pending_ceiling,
            });
        }
        {
            // Disjoint field borrows: the parse input is a slice of
            // `pending` while the commit target is `csids`, so `pending`
            // is briefly moved out to satisfy the borrow checker. Every
            // return path below restores it with the cursor still in
            // place; compaction is deferred until the caller has enough
            // unconsumed bytes to make the memmove worthwhile.
            let pending = core::mem::take(&mut self.pending);
            let mut cursor = self.cursor;
            let outcome =
                loop {
                    let dropped = self.skip.min(pending.len() - cursor);
                    cursor += dropped;
                    self.skip -= dropped;
                    if self.skip != 0 {
                        break Ok(None);
                    }
                    let rest = &pending[cursor..];
                    match Self::try_parse_one(
                        rest,
                        &mut self.csids,
                        self.chunk_size,
                        &mut self.in_progress_bytes,
                        &mut self.skip,
                        limits,
                        &mut self.damage,
                    ) {
                        Ok(Some(parsed)) => {
                            cursor += parsed.consumed;
                            if parsed.discarded {
                                // A chunk of a message consumed without being
                                // buffered: there is no message to hand back,
                                // so keep looking for one that can be.
                                continue;
                            }
                            if self.csids.get(&parsed.csid).is_none_or(|state| {
                                state.payload.len() as u32 != state.message_length
                            }) {
                                continue;
                            }
                            let msg = self.complete_message(&parsed)?;
                            break Ok(Some((msg, cursor)));
                        }
                        Ok(None) => break Ok(None),
                        Err(e) => break Err(e),
                    }
                };
            self.pending = pending;
            self.cursor = cursor;
            match outcome {
                Ok(Some((msg, cursor))) => {
                    self.cursor = cursor;
                    if self.cursor > self.pending.len() / COMPACT_PREFIX_DIVISOR {
                        self.compact();
                    }
                    Ok(Some(msg))
                }
                other => {
                    // A framing error leaves the parse cursor exactly where
                    // the failing chunk began: re-parsing the same bytes
                    // would fail identically, so never resume consuming
                    // after one — the caller must treat it as terminal (the
                    // chunk stream can no longer be framed, so no later
                    // message can be located).
                    self.compact();
                    other.map(|_| None)
                }
            }
        }
    }

    /// Physically drop the front `self.cursor` bytes of `pending` (the
    /// prefix already consumed by chunks parsed by earlier calls) and
    /// reset the cursor to 0. Once a message is returned, the caller may
    /// defer this until the prefix is more than half the buffer or until
    /// more input is fed, so a burst of small messages costs one memmove
    /// instead of one per message. `next_message` still calls this when it
    /// runs out of input or hits a framing error.
    ///
    /// A caller that switches chunk size between messages with
    /// [`set_chunk_size`](Self::set_chunk_size) calls this once first, so
    /// the bytes still buffered at the old size are re-fed and parsed at
    /// the new one.
    pub fn compact(&mut self) {
        if self.cursor > 0 {
            self.pending.drain(..self.cursor);
            self.cursor = 0;
        }
    }

    /// Attempt to parse exactly one chunk (basic header + message header +
    /// any extended timestamp + its payload slice) from the front of `buf`,
    /// committing its resolved header fields and payload bytes directly into
    /// the owning csid's entry in `states`. Returns:
    /// - `Ok(Some(_))` — a full chunk was parsed and committed; `consumed`
    ///   bytes should be dropped from the front of the caller's buffer
    ///   (batched — see [`Self::compact`] — not per chunk).
    /// - `Ok(None)` — not enough bytes yet for a full chunk (structurally
    ///   plausible so far); caller should wait for more input. `states` is
    ///   left untouched.
    /// - `Err(_)` — structurally invalid input. `states` is left untouched.
    fn try_parse_one(
        buf: &[u8],
        states: &mut BTreeMap<ChunkStreamId, CsidState>,
        chunk_size: ChunkSize,
        in_progress_bytes: &mut usize,
        skip: &mut usize,
        limits: ChunkLimits,
        damage: &mut Vec<broadcast_core::damage::Damage>,
    ) -> Result<Option<ParsedChunk>> {
        let max_in_progress_bytes = limits.max_in_progress_bytes;
        let bh = match BasicHeader::parse(buf) {
            Ok(bh) => bh,
            Err(RtmpError::BufferTooShort(..)) => return Ok(None),
            Err(e) => return Err(e),
        };
        // `BasicHeader::parse` having succeeded means `buf` holds at least
        // as many bytes as this form needs; re-derive that count from the
        // marker bits actually on the wire (not from `basic_header_form`,
        // which reflects the *minimal* form for the csid and may disagree
        // with a wire that legally used a longer form for a csid in the
        // 64..=319 overlap range).
        let marker = buf[0] & BASIC_HEADER_MARKER_MASK;
        let header_len = match marker {
            BASIC_HEADER_2BYTE_MARKER => 2,
            BASIC_HEADER_3BYTE_MARKER => 3,
            _ => 1,
        };

        // Extract just the small, `Copy` header-inheritance fields (never
        // the payload itself — that would clone the whole accumulated
        // buffer just to *read* it) so this immutable peek at `states` ends
        // before the mutable commit further down needs it.
        let existing = states.get(&bh.chunk_stream_id).map(|s| ExistingHeader {
            timestamp: s.timestamp,
            timestamp_delta: s.timestamp_delta,
            message_length: s.message_length,
            message_type_id: s.message_type_id,
            message_stream_id: s.message_stream_id,
            extended: s.extended,
            in_progress: s.in_progress,
            accumulated_len: s.payload.len(),
            discarding: s.discarding,
        });

        // Remote-DoS guard: a flood of chunks opening distinct, previously
        // unseen csids would otherwise grow `states` without bound (one
        // `CsidState`, each with its own payload buffer, per bogus csid).
        // Reject before the caller ever inserts a new entry for this csid.
        if existing.is_none() && states.len() >= limits.max_csids {
            return Err(RtmpError::TooManyChunkStreams {
                max: limits.max_csids,
            });
        }

        let rest = &buf[header_len..];
        let (mh, mh_consumed) = match MessageHeader::parse(bh.fmt, rest) {
            Ok(v) => v,
            Err(RtmpError::BufferTooShort(..)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut consumed = header_len + mh_consumed;

        // Resolve this chunk's header fields (timestamp/length/type/stream
        // id/extended-flag) and whether it begins a new message or
        // continues the one already in progress on this csid.
        let (resolved, starts_new) = match (bh.fmt, mh) {
            (
                Fmt::Type0,
                MessageHeader::Type0 {
                    timestamp,
                    message_length,
                    message_type_id,
                    message_stream_id,
                },
            ) => {
                let used_extended = mh_consumed > TYPE0_LEN;
                (
                    ResolvedHeader {
                        // §3.1.2: a Type 3 immediately following this Type 0
                        // (no intervening Type 1/2) implies a delta equal to
                        // this Type 0's own absolute timestamp.
                        timestamp_delta: timestamp.span(),
                        timestamp,
                        message_length,
                        message_type_id,
                        message_stream_id,
                        extended: used_extended,
                    },
                    true,
                )
            }
            // #1108/RTMP-W3 (was TODO #738 follow-up): a Type 1/2 header
            // arriving while a message is already `in_progress` on this
            // csid (a header interleaved mid-message, rather than at a
            // message boundary) used to go undetected here — it silently
            // reset `payload`/state and dropped the in-flight bytes rather
            // than erroring. Real streams shouldn't do this, but a
            // malformed/desynced one could, and (combined with RTMP-W2's
            // Abort bug) the two resync paths disagreed with each other.
            (
                Fmt::Type1,
                MessageHeader::Type1 {
                    timestamp_delta,
                    message_length,
                    message_type_id,
                },
            ) => {
                let existing = existing.ok_or(RtmpError::ChunkStreamState {
                    chunk_stream_id: bh.chunk_stream_id.get(),
                    what: "type 1 header with no prior chunk to inherit from",
                })?;
                let used_extended = mh_consumed > TYPE1_LEN;
                (
                    ResolvedHeader {
                        timestamp: existing.timestamp.wrapping_add(timestamp_delta),
                        timestamp_delta,
                        message_length,
                        message_type_id,
                        message_stream_id: existing.message_stream_id,
                        extended: used_extended,
                    },
                    true,
                )
            }
            (Fmt::Type2, MessageHeader::Type2 { timestamp_delta }) => {
                let existing = existing.ok_or(RtmpError::ChunkStreamState {
                    chunk_stream_id: bh.chunk_stream_id.get(),
                    what: "type 2 header with no prior chunk to inherit from",
                })?;
                let used_extended = mh_consumed > TYPE2_LEN;
                let message_type_id =
                    existing
                        .message_type_id
                        .ok_or(RtmpError::ChunkStreamState {
                            chunk_stream_id: bh.chunk_stream_id.get(),
                            what: "type 2 header with no message type id to inherit",
                        })?;
                (
                    ResolvedHeader {
                        timestamp: existing.timestamp.wrapping_add(timestamp_delta),
                        timestamp_delta,
                        message_length: existing.message_length,
                        message_type_id,
                        message_stream_id: existing.message_stream_id,
                        extended: used_extended,
                    },
                    true,
                )
            }
            (Fmt::Type3, MessageHeader::Type3) => {
                let existing = existing.ok_or(RtmpError::ChunkStreamState {
                    chunk_stream_id: bh.chunk_stream_id.get(),
                    what: "type 3 header with no prior chunk to inherit from",
                })?;
                let continuation = existing.in_progress;
                let message_type_id =
                    existing
                        .message_type_id
                        .ok_or(RtmpError::ChunkStreamState {
                            chunk_stream_id: bh.chunk_stream_id.get(),
                            what: "type 3 header with no message type id to inherit",
                        })?;
                if existing.extended {
                    if buf.len() < consumed + EXTENDED_TIMESTAMP_LEN {
                        return Ok(None);
                    }
                    // Present per §3.1.3 whenever the most recent Type 0/1/2
                    // on this csid used one. A continuation chunk's message
                    // timestamp is already fixed (ignore the value); a
                    // new-message Type 3 re-applies the inherited delta
                    // (also ignoring the value: Type 3 has nothing of its
                    // own to contribute, by definition it inherits).
                    consumed += EXTENDED_TIMESTAMP_LEN;
                }
                if continuation {
                    (
                        ResolvedHeader {
                            timestamp: existing.timestamp,
                            timestamp_delta: existing.timestamp_delta,
                            message_length: existing.message_length,
                            message_type_id,
                            message_stream_id: existing.message_stream_id,
                            extended: existing.extended,
                        },
                        false,
                    )
                } else {
                    (
                        ResolvedHeader {
                            timestamp: existing.timestamp.wrapping_add(existing.timestamp_delta),
                            timestamp_delta: existing.timestamp_delta,
                            message_length: existing.message_length,
                            message_type_id,
                            message_stream_id: existing.message_stream_id,
                            extended: existing.extended,
                        },
                        true,
                    )
                }
            }
            // `MessageHeader::parse` is called with `bh.fmt` above, so it
            // returns the variant that matches that `Fmt`; any other pairing
            // is a programming error, surfaced as a typed state error rather
            // than a panic.
            _ => {
                return Err(RtmpError::ChunkStreamState {
                    chunk_stream_id: bh.chunk_stream_id.get(),
                    what: "message header variant does not match its fmt",
                });
            }
        };

        // A header that starts a new message while one is still in progress
        // on this csid abandons the accumulated bytes: the interrupted
        // message can never complete, so it is dropped and reported. This is
        // never fatal — the new header frames every later chunk correctly,
        // so a single bad message costs only itself.
        if let Some(interrupted) = existing.filter(|s| starts_new && s.in_progress) {
            if let Some(state) = states.get_mut(&bh.chunk_stream_id) {
                let released = state.reserved.take().unwrap_or(0) as usize;
                *in_progress_bytes = in_progress_bytes.saturating_sub(released);
                state.payload = Vec::new();
                state.in_progress = false;
                state.discarding = 0;
            }
            damage.push(crate::damage::message_dropped(
                interrupted.timestamp.millis(),
            ));
        }

        // A message whose declared length this session will not buffer — the
        // per-message ceiling, or the caller's in-progress budget — is
        // consumed without ever being held: it is framed by the same
        // chunk-size rule as any other message, so the next message is still
        // located, and a peer cannot hold this session's buffer open with a
        // declaration it never fills. Reported once, when its header opens.
        let prior_reservation = states
            .get(&bh.chunk_stream_id)
            .and_then(|s| s.reserved)
            .unwrap_or(0) as usize;
        let over_budget = starts_new
            && in_progress_bytes
                .saturating_sub(prior_reservation)
                .saturating_add(resolved.message_length as usize)
                > max_in_progress_bytes;
        let opens_discard =
            starts_new && (resolved.message_length > limits.max_message_len || over_budget);
        let continuing_discard = !starts_new && existing.is_some_and(|s| s.discarding != 0);
        if opens_discard || continuing_discard {
            let remaining = if opens_discard {
                resolved.message_length
            } else {
                existing.map(|s| s.discarding).unwrap_or(0)
            };
            let take = usize::try_from(chunk_size.value())
                .unwrap_or(usize::MAX)
                .min(remaining as usize);
            let dropped = take.min(buf.len() - consumed);
            *skip = take - dropped;
            let state = states.entry(bh.chunk_stream_id).or_default();
            if let Some(released) = state.reserved.take() {
                *in_progress_bytes = in_progress_bytes.saturating_sub(released as usize);
            }
            state.timestamp = resolved.timestamp;
            state.timestamp_delta = resolved.timestamp_delta;
            state.message_length = resolved.message_length;
            state.message_type_id = Some(resolved.message_type_id);
            state.message_stream_id = resolved.message_stream_id;
            state.extended = resolved.extended;
            state.initialized = true;
            state.payload = Vec::new();
            state.discarding = remaining.saturating_sub(take as u32);
            state.in_progress = state.discarding != 0;
            if opens_discard {
                damage.push(crate::damage::message_over_limit(
                    resolved.timestamp.millis(),
                ));
            }
            return Ok(Some(ParsedChunk {
                csid: bh.chunk_stream_id,
                consumed: consumed.saturating_add(dropped),
                discarded: true,
            }));
        }

        let already_accumulated = if starts_new {
            0
        } else {
            existing.map(|s| s.accumulated_len).unwrap_or(0)
        };
        let remaining_needed =
            (resolved.message_length as usize).saturating_sub(already_accumulated);
        let take = usize::try_from(chunk_size.value())
            .unwrap_or(usize::MAX)
            .min(remaining_needed);

        // #1108/RTMP-W1 aggregate budget. A new message reserves its full
        // declared length when its header validates (before the payload
        // arrives: hoarding hides in bytes that never come); the
        // reservation is released on completion or abort. Continuation
        // chunks never re-reserve. Idempotent: a header re-parsed because
        // its payload was incomplete finds `reserved` equal to its own
        // declaration and nets zero.
        if starts_new {
            *in_progress_bytes = in_progress_bytes
                .saturating_sub(prior_reservation)
                .saturating_add(resolved.message_length as usize);
            states.entry(bh.chunk_stream_id).or_default().reserved = Some(resolved.message_length);
        }

        if buf.len() < consumed + take {
            return Ok(None);
        }

        // Commit: append this chunk's bytes directly into the owning
        // csid's own persistent payload buffer — no
        // `Vec::with_capacity(resolved.message_length)` (that would
        // pre-reserve up to the caller's `max_message_len` bytes off a single peer-
        // supplied header field before a single payload byte has actually
        // arrived) and, critically, no clone of the bytes already
        // accumulated (the previous version built a brand-new Vec by
        // cloning the whole in-progress payload on every continuation
        // chunk, which is what made reassembly O(`message_length`^2 /
        // `chunk_size`)).
        let state = states.entry(bh.chunk_stream_id).or_default();
        state.timestamp = resolved.timestamp;
        state.timestamp_delta = resolved.timestamp_delta;
        state.message_length = resolved.message_length;
        state.message_type_id = Some(resolved.message_type_id);
        state.message_stream_id = resolved.message_stream_id;
        state.extended = resolved.extended;
        state.initialized = true;
        if starts_new {
            state.payload.clear();
        }
        state
            .payload
            .extend_from_slice(&buf[consumed..consumed + take]);
        #[cfg(test)]
        record_payload_bytes_copied_for_test(take);
        state.in_progress = state.payload.len() as u32 != state.message_length;
        consumed += take;

        Ok(Some(ParsedChunk {
            csid: bh.chunk_stream_id,
            consumed,
            discarded: false,
        }))
    }
}

/// The small, `Copy` subset of [`CsidState`] a chunk's header-inheritance
/// resolution needs to read — deliberately excludes `payload` itself
/// (`accumulated_len` carries only its *length*) so reading it never clones
/// the accumulated buffer.
#[derive(Clone, Copy)]
struct ExistingHeader {
    timestamp: Timestamp,
    timestamp_delta: Duration,
    message_length: u32,
    message_type_id: Option<MessageTypeId>,
    message_stream_id: MessageStreamId,
    extended: bool,
    in_progress: bool,
    accumulated_len: usize,
    discarding: u32,
}

/// Header fields resolved for one chunk, after applying `fmt`-specific
/// inheritance from the csid's prior state.
struct ResolvedHeader {
    timestamp: Timestamp,
    timestamp_delta: Duration,
    message_length: u32,
    message_type_id: MessageTypeId,
    message_stream_id: MessageStreamId,
    extended: bool,
}

/// Outcome of one [`ChunkAssembler::try_parse_one`] call: its header fields
/// and payload bytes have already been committed to the owning csid's
/// [`CsidState`] by the time this is returned — the caller only needs
/// `consumed` (to advance its read cursor) and `csid` (to look the state
/// back up and check for message completion).
struct ParsedChunk {
    csid: ChunkStreamId,
    consumed: usize,
    /// This chunk belonged to a message consumed without being buffered, so
    /// there is no [`Message`] to hand back when it ends.
    discarded: bool,
}

#[cfg(test)]
thread_local! {
    /// Total payload bytes [`ChunkAssembler::try_parse_one`] has appended
    /// via `extend_from_slice` on this thread since the last reset — a
    /// test-only instrumentation hook so a regression test can assert
    /// reassembly does O(message length) work directly, rather than
    /// inferring it from wall-clock time (see
    /// `reassembling_an_8mib_message_at_the_floor_chunk_size_is_linear_not_quadratic`).
    static PAYLOAD_BYTES_COPIED_FOR_TEST: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

#[cfg(test)]
fn record_payload_bytes_copied_for_test(n: usize) {
    PAYLOAD_BYTES_COPIED_FOR_TEST.with(|c| c.set(c.get() + n));
}

#[cfg(test)]
pub(super) fn reset_payload_bytes_copied_for_test() {
    PAYLOAD_BYTES_COPIED_FOR_TEST.with(|c| c.set(0));
}

#[cfg(test)]
pub(super) fn payload_bytes_copied_for_test() -> usize {
    PAYLOAD_BYTES_COPIED_FOR_TEST.with(core::cell::Cell::get)
}
