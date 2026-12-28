//! RTMP ingest server session state machine — `connect` → `createStream` →
//! `publish` (Adobe RTMP 1.0 §7.2, `NetConnection`/`NetStream` commands).
//!
//! See `private/specs-verified/rtmp/rtmp-runtime/rtmp.md` §2 (Handshake), §4 (Protocol Control
//! Messages), §5.3 (User Control Messages), §7 (RTMP Message Types incl.
//! Command Message), and `private/specs-verified/mpeg/transmux/codec/flv.md`
//! (FLV header/tag layout, Adobe FLV v10.1 Annex E) for the wire layouts this
//! module ties together.
//!
//! [`ServerSession`] is the sans-IO **publish ingest** engine: feed it
//! inbound bytes via [`ServerSession::handle_data`], get back outbound bytes
//! to write plus a list of typed [`ServerEvent`]s. It drives, in order:
//!
//! 1. the [`crate::handshake::Handshake`] sub-FSM (C0/C1/C2 → S0/S1/S2),
//! 2. the [`crate::chunk::ChunkAssembler`]/[`crate::chunk::ChunkWriter`]
//!    chunk-stream (de)assembly,
//! 3. [`crate::message::ProtocolControl`]/[`crate::message::UserControl`]
//!    interpretation and replies,
//! 4. [`crate::amf0::Command`] routing for the `connect`/`createStream`/
//!    `publish` command sequence, and
//! 5. FLV tag emission for Audio(8)/Video(9)/Data-AMF0(18) messages received
//!    while publishing.
//!
//! # Session state
//!
//! Internally tracked as `Init → Connected(app) → Publishing(stream_key) →
//! Closed`. The handshake phase itself is not duplicated in this enum — it
//! is tracked by `self.handshake.is_done()` (querying
//! [`crate::handshake::Handshake`] directly), so there is exactly one source
//! of truth for "has the handshake finished".
//!
//! # Ack accounting
//!
//! §5.4.3's Acknowledgement sequence number is a plain **modular `u32`**
//! (truncating the running total byte count) — the spec is silent on
//! wraparound behaviour for this field, so this is a documented
//! implementation choice, not a spec requirement.
//!
//! Two further implementation choices, not spec requirements:
//!
//! - At most **one** Acknowledgement is emitted per
//!   [`handle_data`](ServerSession::handle_data) call, even if the input
//!   buffer crossed `window_ack_size` multiple times over (e.g. a single
//!   call carrying several times the window in bytes). The threshold check
//!   runs once, after all messages in that call have been dispatched, not
//!   once per `window_ack_size`-sized increment.
//! - Handshake bytes are excluded from the Ack byte count: the running
//!   total only accumulates post-handshake (chunk-stream) bytes — bytes
//!   consumed while still inside the C0/C1/C2 ↔ S0/S1/S2 handshake exchange
//!   never reach the counter.
//!
//! # Damage reports
//!
//! This session never skips content silently. It publishes a
//! `broadcast_core::damage::Damage` as [`ServerEvent::Damage`] for:
//!
//! - a message header that interrupts an in-progress message on the same
//!   chunk stream, and an `Abort` that discards one (`MediaUnitDropped`);
//! - a message whose declared length exceeds what this session will buffer,
//!   consumed without ever being held (`LimitReached`);
//! - media on a stream id `publish` was not accepted on, or before `publish`
//!   (`MediaUnitDropped`, informational);
//! - a message type, user control event or command name this engine does not
//!   decode, and an AMF0 ECMA-Array whose declared count disagrees with its
//!   contents (`MetadataUninterpreted`);
//! - an aggregate sub-message whose framing does not hold, after the good ones
//!   before it were delivered (`MediaUnitDropped`).
//!
//! What stays an error, and why: a chunk stream that cannot be framed at all
//! (there is no later message to find), a chunk size outside the protocol's
//! range, a handshake this engine does not speak, and the unparsed-input
//! backstop. The caller's `RtmpServerConfig::damage_policy` decides whether a
//! report also ends the session (`RtmpError::Damage`).
//!
//! # Reply csid convention
//!
//! Protocol control and User Control messages MUST/SHOULD use chunk stream
//! id 2 ([`crate::message::CONTROL_CHUNK_STREAM_ID`]) — enforced already by
//! [`crate::message::ProtocolControl::to_message`] and
//! [`crate::message::UserControl::to_message`]. This module's own outbound
//! AMF0 command replies (`_result`/`onStatus`) use `COMMAND_CHUNK_STREAM_ID`
//! (3) — a real-world convention (distinct from the reserved control csid),
//! not a spec-mandated value: §5.3 leaves csid choice to the sender for
//! anything other than protocol control/user control traffic.

use broadcast_core::Parse;
use broadcast_core::error::BufferTooShort;

use crate::RtmpError;
use crate::amf0::{Amf0Limits, Amf0Value, Command};
use crate::chunk::{ChunkAssembler, ChunkLimits, ChunkWriter, Message};
use crate::flv::{FlvTagWriter, unpack_aggregate};
use crate::handshake::Handshake;
use crate::ids::{ChunkStreamId, MessageStreamId, SequenceNumber, Timestamp};
use crate::message::{ChunkSize, LimitType, MessageTypeId, ProtocolControl, UserControl};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

type Result<T> = core::result::Result<T, RtmpError>;

// ── Named constants (no magic numbers) ──────────────────────────────────

/// The first message stream id [`ServerSession`] allocates on `createStream`
/// (§7.2.2). Message stream id 0 is reserved for the `NetConnection`
/// (control) channel, so allocation starts at 1.
const FIRST_STREAM_ID: u32 = 1;

/// The message stream id of the `NetConnection` (control) channel (§7.2.2),
/// which a `NetConnection` `onStatus` travels on.
const NET_CONNECTION_STREAM_ID: u32 = 0;

/// Chunk stream id this session uses for its own outbound AMF0 command
/// replies (`_result`/`onStatus`) — see the module doc's "Reply csid
/// convention" section.
const COMMAND_CHUNK_STREAM_ID: u32 = 3;

/// `fmsVer` value advertised in the `connect` `_result` Properties object
/// (§7.2.1). Not spec-mandated — a conventional placeholder value (the
/// pattern used by reference server implementations), since real clients
/// only branch on `NetConnection.Connect.Success`/`level`/`code`, not this
/// string.
const FMS_VERSION: &str = "FMS/3,0,1,123";
/// `capabilities` value advertised in the `connect` `_result` Properties
/// object (§7.2.1). Not spec-mandated (see [`FMS_VERSION`]).
const CAPABILITIES: f64 = 31.0;

/// The bounds a [`ServerSession`] holds its peer to. The crate supplies none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ServerLimits {
    /// The chunk reassembly bounds (message length, chunk streams, total in-progress bytes,
    /// announced chunk size; #1108/RTMP-W1).
    pub chunk: ChunkLimits,
    /// The AMF0 depth and value-count bounds command parsing is held to.
    pub amf0: Amf0Limits,
    /// Largest inbound Command Message body parsed. A command body is decoded into a full AMF0
    /// value tree before any state-machine check (including the `connect` stream-key gate), so
    /// without this bound one reassembled message of one-byte nulls or three-byte empty-key
    /// pairs expands into millions of allocations. A longer body is rejected with
    /// [`RtmpError::CommandTooLong`] before any AMF0 parsing.
    pub max_command_len: usize,
    /// Number of `publish` attempts with a mismatched stream key tolerated on one connection
    /// before the session is closed: `expected_stream_key` is the only secret in the ingest
    /// path, and one TCP connection can otherwise retry `publish` with a new guess indefinitely.
    pub max_failed_publish_attempts: u32,
}

/// Configuration for a [`ServerSession`].
///
/// `#[non_exhaustive]`: fields may grow (e.g. a future `app` gate alongside
/// `expected_stream_key`). Construct via [`RtmpServerConfig::for_profile`]
/// plus the `with_*` builder methods rather than a struct literal.
#[non_exhaustive]
#[derive(Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct RtmpServerConfig {
    /// Outbound chunk size advertised (and adopted) on `connect` (§5.4.1).
    pub chunk_size: u32,
    /// Window Acknowledgement Size advertised on `connect` (§5.4.4); also
    /// the initial threshold for this session's own inbound Ack accounting
    /// (§5.4.3), until a peer `WindowAckSize`/`SetPeerBandwidth` updates it.
    pub window_ack_size: u32,
    /// Set Peer Bandwidth value advertised on `connect` (§5.4.5).
    pub peer_bandwidth: u32,
    /// If set, `publish`'s stream key (publishing name) must match this
    /// value exactly or the publish is rejected: `onStatus`
    /// `NetStream.Publish.BadName`, and no `Publish`/`Media` events are
    /// emitted for that connection.
    ///
    /// **`None` (the default) admits any publisher.** A listener reachable
    /// from an untrusted network must set a key (or authenticate the
    /// publisher some other way before handing bytes to this session).
    pub expected_stream_key: Option<String>,
    /// The bounds this session holds its peer to.
    pub limits: ServerLimits,
    /// What each [`ServerEvent::Damage`] report means: `Report` (the default
    /// for everything) publishes it and keeps reading; `Fail` ends the
    /// session with [`RtmpError::Damage`] carrying the same report.
    pub damage_policy: broadcast_core::damage::DamagePolicy,
    /// The Enhanced RTMP capabilities this server states in its `connect`
    /// `_result` (E-RTMP v2 "Enhancing NetConnection connect Command"); none
    /// stated when `None`.
    pub enhanced: Option<crate::ertmp::EnhancedCaps>,
}

/// Manual `Debug`: the expected stream key is the ingest secret and never
/// renders (issue #1142).
impl core::fmt::Debug for RtmpServerConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RtmpServerConfig")
            .field("chunk_size", &self.chunk_size)
            .field("window_ack_size", &self.window_ack_size)
            .field("peer_bandwidth", &self.peer_bandwidth)
            .field(
                "expected_stream_key",
                &self.expected_stream_key.as_ref().map(|_| "<redacted>"),
            )
            .field("limits", &self.limits)
            .field("damage_policy", &self.damage_policy)
            .field("enhanced", &self.enhanced)
            .finish()
    }
}

impl RtmpServerConfig {
    /// A configuration advertising `chunk_size`, `window_ack_size` and `peer_bandwidth` on
    /// `connect`, admitting any publisher and holding its peer to `limits`.
    #[must_use]
    pub(crate) fn new(
        limits: ServerLimits,
        chunk_size: u32,
        window_ack_size: u32,
        peer_bandwidth: u32,
    ) -> Self {
        Self {
            chunk_size,
            window_ack_size,
            peer_bandwidth,
            expected_stream_key: None,
            limits,
            damage_policy: broadcast_core::damage::DamagePolicy::default(),
            enhanced: None,
        }
    }

    /// Set [`RtmpServerConfig::enhanced`].
    #[must_use]
    pub fn with_enhanced(mut self, enhanced: Option<crate::ertmp::EnhancedCaps>) -> Self {
        self.enhanced = enhanced;
        self
    }

    /// Set [`RtmpServerConfig::expected_stream_key`]. `#[non_exhaustive]` forbids
    /// struct-literal construction of this type from outside the crate, so
    /// this (plus the other `with_*` builders below) is how a caller
    /// customises a field starting from [`RtmpServerConfig::for_profile`].
    #[must_use]
    pub fn with_expected_stream_key(mut self, expected_stream_key: Option<String>) -> Self {
        self.expected_stream_key = expected_stream_key;
        self
    }

    /// Set [`RtmpServerConfig::chunk_size`].
    #[must_use]
    pub fn with_chunk_size(mut self, chunk_size: u32) -> Self {
        self.chunk_size = chunk_size;
        self
    }

    /// Set [`RtmpServerConfig::limits`].
    #[must_use]
    pub fn with_limits(mut self, limits: ServerLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Set [`RtmpServerConfig::damage_policy`].
    #[must_use]
    pub fn with_damage_policy(
        mut self,
        damage_policy: broadcast_core::damage::DamagePolicy,
    ) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    /// Replace [`Self::window_ack_size`].
    #[must_use]
    pub const fn with_window_ack_size(mut self, window_ack_size: u32) -> Self {
        self.window_ack_size = window_ack_size;
        self
    }

    /// Replace [`Self::peer_bandwidth`].
    #[must_use]
    pub const fn with_peer_bandwidth(mut self, peer_bandwidth: u32) -> Self {
        self.peer_bandwidth = peer_bandwidth;
        self
    }
}

/// Typed events [`ServerSession::handle_data`] surfaces to the caller.
///
/// Serde-serializable only: a [`ServerEvent::Damage`] carries a
/// [`broadcast_core::damage::Damage`], whose typed cause wraps the workspace's
/// shared error kinds and is therefore write-only, so the enum cannot be
/// reconstructed from JSON.
#[non_exhaustive]
#[derive(Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ServerEvent {
    /// `connect` completed: the publisher's requested `app` name (§7.2.1).
    Connected {
        /// The `app` property of the `connect` command object.
        app: String,
    },
    /// `publish` was accepted (stream key matched, or no key was
    /// configured): the session is now `Publishing`.
    Publish {
        /// The `app` name captured at `connect`.
        app: String,
        /// The publishing name (stream key) passed to `publish` (§7.2.2.6).
        stream_key: String,
        /// The message stream id `publish` was invoked on (allocated by the
        /// preceding `createStream`).
        stream_id: u32,
    },
    /// One FLV tag run is ready: the payload of a single Audio(8)/Video(9)/
    /// Data-AMF0(18) message, converted to an FLV tag (+ `PreviousTagSize`).
    /// The very first `Media` event of a session is prefixed with the FLV
    /// file header, so concatenating every `Media.flv` in arrival order
    /// yields a valid FLV byte stream feedable to `transmux::FlvDemux`.
    Media {
        /// FLV bytes for this tag (file header prefix on the first event
        /// only, tag header + payload + `PreviousTagSize` every time).
        flv: Vec<u8>,
    },
    /// The publisher ended the stream (`deleteStream`/`FCUnpublish`).
    Eof,
    /// A message type this engine doesn't decode was received and its
    /// payload was dropped (#1108/RTMP-W6) — Data-AMF3(15), Command-AMF3(17,
    /// now decoded as AMF0 after its format byte), or Shared Object(16/19).
    /// Pre-fix, these were silently ignored with no signal at all.
    /// Aggregate(22) no longer surfaces here: it is unpacked into its
    /// contained sub-messages (#1108 remainder), and a malformed aggregate
    /// is an error instead.
    Unsupported {
        /// The message type id that was dropped (§6/§7.1).
        message_type_id: MessageTypeId,
    },
    /// Content this session skipped or repaired — the one
    /// [`broadcast_core::damage::Damage`] report, in wire order with the
    /// events around it. [`ServerEvent::Unsupported`] names the message type
    /// of the same drop; this carries the severity and is what the caller's
    /// [`RtmpServerConfig::damage_policy`] decides on.
    ///
    /// Boxed because an unboxed report would enlarge every event and every
    /// `Result` in the crate.
    Damage(Box<broadcast_core::damage::Damage>),
}

/// Manual `Debug`: `Publish` carries the publisher's stream key (the ingest
/// secret) and `Media` carries whole FLV tag runs; neither renders verbatim
/// (issue #1142).
impl core::fmt::Debug for ServerEvent {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ServerEvent::Connected { app } => {
                f.debug_struct("Connected").field("app", app).finish()
            }
            ServerEvent::Publish { app, stream_id, .. } => f
                .debug_struct("Publish")
                .field("app", app)
                .field("stream_key", &"<redacted>")
                .field("stream_id", stream_id)
                .finish(),
            ServerEvent::Media { flv } => f
                .debug_struct("Media")
                .field("flv_len", &flv.len())
                .finish(),
            ServerEvent::Eof => f.write_str("Eof"),
            ServerEvent::Unsupported { message_type_id } => f
                .debug_struct("Unsupported")
                .field("message_type_id", message_type_id)
                .finish(),
            ServerEvent::Damage(damage) => f.debug_tuple("Damage").field(damage).finish(),
        }
    }
}

/// Session state (`connect`/`publish` progress only — the handshake phase
/// is tracked separately by `self.handshake.is_done()`, see the module doc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Handshake done (or not yet started); `connect` not yet received.
    Init,
    /// `connect` succeeded; `app` captured. `createStream`/`publish` may
    /// now proceed.
    Connected,
    /// `publish` succeeded; Audio/Video/Data-AMF0 messages now produce
    /// [`ServerEvent::Media`].
    Publishing,
    /// `deleteStream`/`FCUnpublish` was received; the session is done.
    Closed,
}

/// The sans-IO RTMP **publish ingest** server session (see the module doc).
///
/// No sockets or clocks live here: drive it entirely by feeding inbound
/// bytes to [`handle_data`](Self::handle_data).
#[derive(Debug)]
pub struct ServerSession {
    config: RtmpServerConfig,
    handshake: Handshake,
    /// Raw bytes accumulated across calls while the handshake is still in
    /// progress (the handshake sub-FSM does not buffer partial input
    /// itself — see [`crate::handshake::Handshake::read`]).
    handshake_buf: Vec<u8>,
    assembler: ChunkAssembler,
    writer: ChunkWriter,
    state: State,
    app: Option<String>,
    next_stream_id: u32,
    /// The message stream id allocated by the most recent successful
    /// `createStream` (§7.2.2), or `None` if none has succeeded yet.
    /// `publish` requires this to be `Some` (in addition to `state ==
    /// Connected`) — a stream must actually have been created first.
    created_stream_id: Option<u32>,
    /// Threshold (in bytes received) at which an Acknowledgement is due
    /// (§5.4.3/§5.4.4). Starts at `config.window_ack_size`; updated if the
    /// peer sends its own `WindowAckSize` (#1108/RTMP-W7: NOT
    /// `SetPeerBandwidth`, which limits the peer's own output bandwidth
    /// and has nothing to do with how often we acknowledge — see
    /// `peer_bandwidth`).
    ack_threshold: u32,
    /// The peer's declared limit on OUR outbound bandwidth (§5.4.5's
    /// `SetPeerBandwidth`), tracked separately from `ack_threshold`.
    /// Not otherwise enforced by this sans-IO engine.
    peer_bandwidth: Option<u32>,
    /// Total bytes received on the chunk stream (post-handshake) so far.
    bytes_received: u64,
    /// `bytes_received` value as of the last Acknowledgement sent.
    bytes_acked: u64,
    /// Whether the FLV file header has already been prefixed to a `Media`
    /// event (only the very first one gets it).
    flv: FlvTagWriter,
    /// Count of `publish` attempts so far on this connection whose stream
    /// key did not match `config.expected_stream_key`. Once this reaches
    /// `ServerLimits::max_failed_publish_attempts`, the session is closed.
    failed_publish_attempts: u32,
    /// The message stream id the accepted `publish` was invoked on. Media on
    /// any other stream id belongs to no published stream and is reported
    /// rather than delivered.
    publish_stream_id: Option<u32>,
    /// The Enhanced RTMP capabilities the client stated in `connect`.
    peer_caps: crate::ertmp::EnhancedCaps,
}

/// Constant-time byte-slice equality for the `publish` stream-key check.
/// `expected_stream_key` is the only secret in the ingest path; comparing it
/// with `==`/`!=` short-circuits at the first differing byte, which leaks the
/// length of the matching prefix through timing. Lengths themselves are not
/// secret (RTMP already reveals them on the wire), so only the fixed-width
/// fold needs to run in constant time.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    bool::from(subtle::ConstantTimeEq::ct_eq(a, b))
}

impl ServerSession {
    /// A new session with the given configuration.
    #[must_use]
    pub fn new(config: RtmpServerConfig) -> Self {
        let ack_threshold = config.window_ack_size;
        let chunk_limits = config.limits.chunk;
        Self {
            config,
            handshake: Handshake::new(),
            handshake_buf: Vec::new(),
            assembler: ChunkAssembler::new(chunk_limits),
            writer: ChunkWriter::new(),
            state: State::Init,
            app: None,
            next_stream_id: FIRST_STREAM_ID,
            created_stream_id: None,
            ack_threshold,
            peer_bandwidth: None,
            bytes_received: 0,
            bytes_acked: 0,
            flv: FlvTagWriter::default(),
            failed_publish_attempts: 0,
            publish_stream_id: None,
            peer_caps: crate::ertmp::EnhancedCaps::default(),
        }
    }

    /// The Enhanced RTMP capabilities the client stated in its `connect`
    /// command object (E-RTMP v2 "Enhancing NetConnection connect Command");
    /// none stated before `connect` or by a legacy client.
    #[must_use]
    pub fn peer_caps(&self) -> &crate::ertmp::EnhancedCaps {
        &self.peer_caps
    }

    /// The damage policy the session was built with.
    pub(crate) fn damage_policy(&self) -> &broadcast_core::damage::DamagePolicy {
        &self.config.damage_policy
    }

    /// The bytes of an `onStatus` `NetConnection.Connect.ReconnectRequest`
    /// (E-RTMP v2 "Reconnect Request"): transaction 0, a null command object
    /// and the request's info object, on the `NetConnection` (message stream
    /// 0). A client that stated [`crate::ertmp::CapsEx::RECONNECT`] in
    /// [`Self::peer_caps`] reconnects at its next media boundary; the session
    /// keeps processing what the client sends until it disconnects. A client
    /// that did not state it may ignore the request, so check
    /// `peer_caps().caps_ex` first when the move matters.
    ///
    /// # Errors
    /// [`RtmpError::UnexpectedState`] before `connect` or after the session
    /// closed, and the chunk writer's error.
    pub fn reconnect_request(
        &mut self,
        request: &crate::ertmp::ReconnectRequest,
    ) -> Result<Vec<u8>> {
        if matches!(self.state, State::Init | State::Closed) {
            return Err(RtmpError::UnexpectedState {
                what: "reconnect request outside a connected session",
            });
        }
        let status = Command {
            name: "onStatus".to_string(),
            transaction_id: 0.0,
            arguments: vec![Amf0Value::Null, request.info_object()],
        };
        let message = Message {
            chunk_stream_id: ChunkStreamId::new(COMMAND_CHUNK_STREAM_ID),
            timestamp: Timestamp::ZERO,
            message_type_id: MessageTypeId::CommandAmf0,
            message_stream_id: MessageStreamId::new(NET_CONNECTION_STREAM_ID),
            payload: status.to_body()?,
        };
        self.writer.write(&message)
    }

    /// Feed inbound bytes to the session. Returns `(bytes to write back,
    /// events produced)`.
    ///
    /// Buffers partial handshake input and partial chunks across calls —
    /// callers just need to forward whatever bytes arrive off the wire, in
    /// order, one call per read.
    ///
    /// # Errors
    /// [`RtmpError`] on malformed handshake/chunk/AMF0 input, or a command
    /// used out of order (e.g. `publish` before `connect`). Never panics on
    /// truncated or garbage input. On `Err` the session should be considered
    /// unrecoverable/torn down: internal state may have partially advanced
    /// past the offending input, so the caller must not keep driving it.
    pub fn handle_data(&mut self, input: &[u8]) -> Result<(Vec<u8>, Vec<ServerEvent>)> {
        let mut out = Vec::new();
        let mut events = Vec::new();

        let chunk_input = match self.drive_handshake(input, &mut out)? {
            Some(bytes) => bytes,
            None => return Ok((out, events)),
        };

        self.bytes_received = self.bytes_received.saturating_add(chunk_input.len() as u64);

        // Dispatch each message as soon as it is parsed (rather than
        // collecting a full batch from one `push` first): a Set Chunk Size
        // protocol control message (§5.4.1) must take effect for the very
        // next chunk that follows it, even when both arrive in the same
        // `handle_data` call — a real ffmpeg publisher does exactly this
        // (its own `connect`-time SetChunkSize is immediately followed, in
        // the same TCP segment, by chunks already framed at the new size).
        // Collecting the whole batch under one `ChunkAssembler::push` call
        // would parse those later chunks with the *old* chunk size and
        // misparse them.
        self.assembler.feed(&chunk_input);
        while let Some(msg) = self.assembler.next_message()? {
            self.publish_chunk_damage(&mut events)?;
            self.dispatch_message(&msg, &mut out, &mut events)?;
        }
        self.publish_chunk_damage(&mut events)?;

        self.maybe_ack(&mut out)?;

        Ok((out, events))
    }

    /// Payload bytes of audio, video, data and aggregate messages on the published stream the
    /// peer has sent so far, complete or still being reassembled; nothing before `publish` is
    /// accepted, and media this session would drop (Data AMF3, another message stream) does not
    /// count. Only grows, so a caller that compares it with its last value learns whether media
    /// bytes arrived, which a received byte count cannot tell it.
    #[must_use]
    pub fn media_bytes_received(&self) -> u64 {
        self.assembler.media_bytes_received()
    }

    /// Bytes buffered from the peer that have not yet formed a complete
    /// message — a non-zero value at end of input means the stream was cut
    /// mid-handshake or mid-message, which the session reports as
    /// `DamageKind::InputTruncated`.
    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.handshake_buf
            .len()
            .saturating_add(self.assembler.pending_len())
    }

    /// Drive the handshake sub-FSM with `input`, appending any handshake
    /// reply bytes to `out`. Returns `Some(leftover_bytes)` — the
    /// post-handshake bytes now ready for the chunk assembler — once the
    /// handshake has completed; `None` if it is still in progress (the
    /// caller should return early and wait for more input).
    fn drive_handshake<'a>(
        &mut self,
        input: &'a [u8],
        out: &mut Vec<u8>,
    ) -> Result<Option<alloc::borrow::Cow<'a, [u8]>>> {
        if self.handshake.is_done() {
            // Borrowed: the steady-state path used to copy every inbound
            // read into a fresh Vec before the assembler copied it again
            // (r08-RTMP-O1).
            return Ok(Some(alloc::borrow::Cow::Borrowed(input)));
        }

        self.handshake_buf.extend_from_slice(input);
        loop {
            match self.handshake.read(&self.handshake_buf) {
                Ok((reply, consumed, done)) => {
                    out.extend_from_slice(&reply);
                    self.handshake_buf.drain(..consumed);
                    if done {
                        break;
                    }
                }
                Err(RtmpError::BufferTooShort(..)) => break,
                Err(e) => return Err(e),
            }
        }

        if self.handshake.is_done() {
            Ok(Some(alloc::borrow::Cow::Owned(core::mem::take(
                &mut self.handshake_buf,
            ))))
        } else {
            Ok(None)
        }
    }

    /// Send an Acknowledgement (§5.4.3) if `bytes_received` has crossed
    /// `ack_threshold` since the last one. Sequence number is a plain
    /// modular `u32` truncation of the running total (see the module doc).
    fn maybe_ack(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let threshold = u64::from(self.ack_threshold.max(1));
        if self.bytes_received.saturating_sub(self.bytes_acked) >= threshold {
            self.bytes_acked = self.bytes_received;
            let seq = SequenceNumber::new(self.bytes_received as u32);
            let ack_msg = ProtocolControl::Acknowledgement(seq).to_message();
            out.extend_from_slice(&self.writer.write(&ack_msg)?);
        }
        Ok(())
    }

    /// Dispatch one reassembled [`Message`] by `message_type_id`.
    fn dispatch_message(
        &mut self,
        msg: &Message,
        out: &mut Vec<u8>,
        events: &mut Vec<ServerEvent>,
    ) -> Result<()> {
        if let Some(pc) = ProtocolControl::from_message(msg)? {
            self.handle_protocol_control(pc)?;
            return Ok(());
        }

        if matches!(
            msg.message_type_id,
            MessageTypeId::CommandAmf0 | MessageTypeId::CommandAmf3
        ) && msg.payload.len() > self.config.limits.max_command_len
        {
            return Err(RtmpError::CommandTooLong {
                len: msg.payload.len(),
                max: self.config.limits.max_command_len,
            });
        }

        match msg.message_type_id {
            MessageTypeId::UserControl => {
                // Publish-only ingest: no inbound user control event needs
                // a reply from us. An event type this engine does not
                // decode (including a newer one a player may send) is
                // tolerated rather than aborting the whole session over a
                // benign/unknown control event; it is reported so a host is
                // not left guessing, and a structurally malformed one still
                // fails.
                match UserControl::parse(&msg.payload) {
                    Ok(_) => Ok(()),
                    Err(RtmpError::UnsupportedUserControlEvent { .. }) => {
                        let damage = crate::damage::uninterpreted("RTMP user control event");
                        crate::damage::publish(
                            &self.config.damage_policy,
                            damage,
                            events,
                            ServerEvent::Damage,
                        )
                    }
                    Err(e) => Err(e),
                }
            }
            MessageTypeId::CommandAmf0 => {
                let (command, diagnostics) =
                    Command::parse_with_diagnostics(&msg.payload, &self.config.limits.amf0)?;
                self.publish_amf0_diagnostics(diagnostics, events)?;
                self.handle_command(&command, msg, out, events)
            }
            // #1108/RTMP-W6: an AMF3-encoded command (§7.1, message type
            // 17) is a single leading "AMF encoding" marker byte followed
            // by an otherwise-ordinary AMF0-encoded command — not a
            // different command grammar. Pre-fix, an encoder/CDN front-end
            // that opens with an AMF3 `connect` (rather than AMF0) got no
            // reply at all and hung until its own timeout.
            MessageTypeId::CommandAmf3 => {
                let body =
                    msg.payload
                        .get(1..)
                        .ok_or(RtmpError::BufferTooShort(BufferTooShort::new(
                            1,
                            msg.payload.len(),
                            "AMF3 command encoding marker byte",
                        )))?;
                let (command, diagnostics) =
                    Command::parse_with_diagnostics(body, &self.config.limits.amf0)?;
                self.publish_amf0_diagnostics(diagnostics, events)?;
                self.handle_command(&command, msg, out, events)
            }
            MessageTypeId::Audio | MessageTypeId::Video | MessageTypeId::DataAmf0 => self
                .emit_media_if_publishing(
                    msg.message_type_id,
                    msg.timestamp.millis(),
                    msg.message_stream_id,
                    &msg.payload,
                    events,
                ),
            // #1108/RTMP-W6 (remainder): Aggregate(22) used to surface as
            // `Unsupported` — an encoder/relay that bundles media in
            // aggregates (FMS/Wowza-style relays, some hardware encoders)
            // still produced zero `Media` events. Now unpacked into its
            // contained sub-messages per §7.1.6 (see
            // `deliver_aggregate`).
            MessageTypeId::Aggregate => self.deliver_aggregate(msg, events),
            // Data-AMF3(15), Shared Object(16/19), and anything
            // unrecognised: out of scope for this ingest engine (see the
            // crate's non-goals) — accepted, not fatal, and surfaced to
            // the caller instead of silently dropped with no signal at
            // all. `Unsupported` names the type; the report is what the
            // caller's policy decides on.
            other => {
                events.push(ServerEvent::Unsupported {
                    message_type_id: other,
                });
                let damage = crate::damage::uninterpreted("RTMP message type");
                crate::damage::publish(
                    &self.config.damage_policy,
                    damage,
                    events,
                    ServerEvent::Damage,
                )
            }
        }
    }

    /// Hand every report the chunk assembler collected to the caller's
    /// policy, in wire order ahead of the message they preceded.
    fn publish_chunk_damage(&mut self, events: &mut Vec<ServerEvent>) -> Result<()> {
        for damage in self.assembler.take_damage() {
            crate::damage::publish(
                &self.config.damage_policy,
                damage,
                events,
                ServerEvent::Damage,
            )?;
        }
        Ok(())
    }

    /// Hand the AMF0 reports a command body produced to the caller's policy.
    fn publish_amf0_diagnostics(
        &self,
        diagnostics: Vec<broadcast_core::damage::Damage>,
        events: &mut Vec<ServerEvent>,
    ) -> Result<()> {
        for damage in diagnostics {
            crate::damage::publish(
                &self.config.damage_policy,
                damage,
                events,
                ServerEvent::Damage,
            )?;
        }
        Ok(())
    }

    /// Apply a protocol control message's effect (§5.4). A malformed payload is rejected earlier,
    /// in [`ProtocolControl::from_message`]; a chunk size above the caller's ceiling is refused.
    fn handle_protocol_control(&mut self, pc: ProtocolControl) -> Result<()> {
        match pc {
            ProtocolControl::SetChunkSize(n) => self.assembler.adopt_peer_chunk_size(n)?,
            ProtocolControl::WindowAckSize(w) => self.ack_threshold = w,
            // #1108/RTMP-W7: was `self.ack_threshold = ack_window_size` —
            // conflated the peer's outbound-bandwidth limit (§5.4.5) with
            // our own ack threshold (§5.4.4). See `peer_bandwidth`'s doc.
            ProtocolControl::SetPeerBandwidth {
                ack_window_size, ..
            } => self.peer_bandwidth = Some(ack_window_size),
            // #1108/RTMP-W2: was ignored — see `ChunkAssembler::abort`'s doc.
            ProtocolControl::Abort { chunk_stream_id } => {
                self.assembler.abort(ChunkStreamId::new(chunk_stream_id))
            }
            ProtocolControl::Acknowledgement(_) => {}
        }
        Ok(())
    }

    /// Route a Command Message (§7.1.1) by `command.name` (§7.2).
    fn handle_command(
        &mut self,
        command: &Command,
        msg: &Message,
        out: &mut Vec<u8>,
        events: &mut Vec<ServerEvent>,
    ) -> Result<()> {
        match command.name.as_str() {
            "connect" => self.handle_connect(command, msg, out, events),
            "releaseStream" | "FCPublish" => {
                self.reply_result(command, msg, vec![Amf0Value::Undefined], out)
            }
            "createStream" => self.handle_create_stream(command, msg, out),
            "publish" => self.handle_publish(command, msg, out, events),
            "deleteStream" | "FCUnpublish" => {
                self.state = State::Closed;
                events.push(ServerEvent::Eof);
                Ok(())
            }
            // Unrecognised command name: ignore rather than error, per the
            // "never error on OBS/extra commands" design goal — and report
            // it, so a publisher whose command this engine did not act on is
            // not left believing it was.
            _ => {
                let damage = crate::damage::uninterpreted("RTMP command");
                crate::damage::publish(
                    &self.config.damage_policy,
                    damage,
                    events,
                    ServerEvent::Damage,
                )
            }
        }
    }

    /// `connect` (§7.2.1, `NetConnection`): capture `app`, reply
    /// WindowAckSize + SetPeerBandwidth + SetChunkSize + `_result`, emit
    /// [`ServerEvent::Connected`].
    ///
    /// # Errors
    /// [`RtmpError::Malformed`] if the command has no command-object
    /// argument (arg0), or arg0 is not an AMF0 Object, or the object has no
    /// `app` property of type String — a present-but-empty `app` string
    /// (`""`) is tolerated (it is a valid, if unhelpful, application name).
    /// [`RtmpError::UnexpectedState`] if the session has already reached
    /// [`State::Closed`] or is [`State::Publishing`]: `connect` opens the
    /// `NetConnection` once (§7.2.1.1), so a repeat during publishing is
    /// refused and the session keeps publishing.
    fn handle_connect(
        &mut self,
        command: &Command,
        msg: &Message,
        out: &mut Vec<u8>,
        events: &mut Vec<ServerEvent>,
    ) -> Result<()> {
        if self.state == State::Closed {
            return Err(RtmpError::UnexpectedState {
                what: "connect received after the session was closed",
            });
        }
        if self.state == State::Publishing {
            return Err(RtmpError::UnexpectedState {
                what: "connect received while publishing",
            });
        }

        let Some(Amf0Value::Object(pairs)) = command.arguments.first() else {
            return Err(RtmpError::UnexpectedState {
                what: "connect carries no command object",
            });
        };
        let Some(app) = pairs.iter().find_map(|(k, v)| {
            if k == "app" {
                match v {
                    Amf0Value::String(s) => Some(s.clone()),
                    _ => None,
                }
            } else {
                None
            }
        }) else {
            return Err(RtmpError::UnexpectedState {
                what: "connect command object carries no string app",
            });
        };

        self.app = Some(app.clone());
        self.peer_caps = crate::ertmp::EnhancedCaps::from_properties(pairs);
        self.state = State::Connected;

        let window_ack = ProtocolControl::WindowAckSize(self.config.window_ack_size).to_message();
        out.extend_from_slice(&self.writer.write(&window_ack)?);

        let peer_bandwidth = ProtocolControl::SetPeerBandwidth {
            ack_window_size: self.config.peer_bandwidth,
            limit_type: LimitType::Dynamic,
        }
        .to_message();
        out.extend_from_slice(&self.writer.write(&peer_bandwidth)?);

        let chunk_size = ChunkSize::try_new(self.config.chunk_size)?;
        let set_chunk_size = ProtocolControl::SetChunkSize(chunk_size).to_message();
        out.extend_from_slice(&self.writer.write(&set_chunk_size)?);
        self.writer.set_chunk_size(chunk_size);

        let result = Command {
            name: "_result".to_string(),
            transaction_id: command.transaction_id,
            arguments: vec![
                Amf0Value::Object(self.connect_result_properties()),
                Amf0Value::Object(vec![
                    ("level".to_string(), Amf0Value::String("status".to_string())),
                    (
                        "code".to_string(),
                        Amf0Value::String("NetConnection.Connect.Success".to_string()),
                    ),
                    (
                        "description".to_string(),
                        Amf0Value::String("Connection succeeded.".to_string()),
                    ),
                ]),
            ],
        };
        out.extend_from_slice(&self.writer.write(&self.command_message(msg, &result)?)?);

        events.push(ServerEvent::Connected { app });
        Ok(())
    }

    /// The `_result` properties of `connect`: `fmsVer`, `capabilities` and
    /// the configured E-RTMP capabilities.
    fn connect_result_properties(&self) -> Vec<(String, Amf0Value)> {
        let mut properties = vec![
            (
                "fmsVer".to_string(),
                Amf0Value::String(FMS_VERSION.to_string()),
            ),
            ("capabilities".to_string(), Amf0Value::Number(CAPABILITIES)),
        ];
        if let Some(caps) = &self.config.enhanced {
            properties.extend(caps.to_properties());
        }
        properties
    }

    /// `createStream` (§7.2.2, `NetConnection`): allocate a message stream
    /// id, reply `_result` with it.
    ///
    /// # Errors
    /// [`RtmpError::UnexpectedState`] unless `state == State::Connected` —
    /// this rejects `createStream` before a successful `connect`, and also
    /// after [`State::Closed`] (post-`deleteStream`/`FCUnpublish`).
    fn handle_create_stream(
        &mut self,
        command: &Command,
        msg: &Message,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        if self.state != State::Connected {
            return Err(RtmpError::UnexpectedState {
                what: "createStream received before a successful connect (or after the session was closed)",
            });
        }

        let stream_id = self.next_stream_id;
        self.next_stream_id = self.next_stream_id.saturating_add(1);
        self.created_stream_id = Some(stream_id);

        let result = Command {
            name: "_result".to_string(),
            transaction_id: command.transaction_id,
            arguments: vec![Amf0Value::Null, Amf0Value::Number(f64::from(stream_id))],
        };
        out.extend_from_slice(&self.writer.write(&self.command_message(msg, &result)?)?);
        Ok(())
    }

    /// `publish` (§7.2.2.6, `NetStream`): capture the stream key, enforce
    /// `expected_stream_key` if configured, reply StreamBegin + `onStatus`,
    /// transition to [`State::Publishing`], emit [`ServerEvent::Publish`].
    ///
    /// # Errors
    /// [`RtmpError::UnexpectedState`] unless `state == State::Connected`
    /// *and* a stream was actually allocated by a preceding `createStream`
    /// (`created_stream_id.is_some()`) — this rejects `publish` before
    /// `connect`, `publish` before `createStream`, and `publish` after
    /// [`State::Closed`]. Also [`RtmpError::UnexpectedState`] once this
    /// connection has already exhausted `ServerLimits::max_failed_publish_attempts`
    /// mismatched-key attempts — the session is closed at that point and the
    /// caller must not keep driving it (see [`ServerSession::handle_data`]).
    fn handle_publish(
        &mut self,
        command: &Command,
        msg: &Message,
        out: &mut Vec<u8>,
        events: &mut Vec<ServerEvent>,
    ) -> Result<()> {
        if self.state != State::Connected || self.created_stream_id.is_none() {
            return Err(RtmpError::UnexpectedState {
                what: "publish received before a successful connect+createStream (or after the session was closed)",
            });
        }
        if self.failed_publish_attempts >= self.config.limits.max_failed_publish_attempts {
            self.state = State::Closed;
            return Err(RtmpError::UnexpectedState {
                what: "publish rejected too many times on this connection (stream key mismatch); session closed",
            });
        }
        let Some(app) = self.app.clone() else {
            return Err(RtmpError::UnexpectedState {
                what: "publish received in Connected state without a captured app",
            });
        };

        let stream_key = match command.arguments.get(1) {
            Some(Amf0Value::String(s)) => s.clone(),
            _ => {
                return Err(RtmpError::UnexpectedState {
                    what: "publish carries no publishing-name (string) argument",
                });
            }
        };
        let stream_id = msg.message_stream_id.get();

        if let Some(expected) = &self.config.expected_stream_key
            && !constant_time_eq(expected.as_bytes(), stream_key.as_bytes())
        {
            self.failed_publish_attempts += 1;
            let on_status = Command {
                name: "onStatus".to_string(),
                transaction_id: 0.0,
                arguments: vec![
                    Amf0Value::Null,
                    Amf0Value::Object(vec![
                        ("level".to_string(), Amf0Value::String("error".to_string())),
                        (
                            "code".to_string(),
                            Amf0Value::String("NetStream.Publish.BadName".to_string()),
                        ),
                        (
                            "description".to_string(),
                            Amf0Value::String("Stream key mismatch.".to_string()),
                        ),
                    ]),
                ],
            };
            out.extend_from_slice(&self.writer.write(&self.command_message(msg, &on_status)?)?);
            // No Publish/Media events; state unchanged (not Publishing).
            return Ok(());
        }

        let stream_begin = UserControl::StreamBegin(stream_id).to_message()?;
        out.extend_from_slice(&self.writer.write(&stream_begin)?);

        let on_status = Command {
            name: "onStatus".to_string(),
            transaction_id: 0.0,
            arguments: vec![
                Amf0Value::Null,
                Amf0Value::Object(vec![
                    ("level".to_string(), Amf0Value::String("status".to_string())),
                    (
                        "code".to_string(),
                        Amf0Value::String("NetStream.Publish.Start".to_string()),
                    ),
                    (
                        "description".to_string(),
                        Amf0Value::String(format!("{stream_key} is now published.")),
                    ),
                ]),
            ],
        };
        out.extend_from_slice(&self.writer.write(&self.command_message(msg, &on_status)?)?);

        self.state = State::Publishing;
        self.publish_stream_id = Some(stream_id);
        self.assembler
            .set_media_stream(Some(MessageStreamId::new(stream_id)));
        events.push(ServerEvent::Publish {
            app,
            stream_key,
            stream_id,
        });
        Ok(())
    }

    /// Reply a benign `_result` command echoing `command`'s transaction id
    /// (used for the OBS extras `releaseStream`/`FCPublish`, which never
    /// error even when tolerated rather than fully implemented).
    fn reply_result(
        &mut self,
        command: &Command,
        msg: &Message,
        arguments: Vec<Amf0Value>,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        let result = Command {
            name: "_result".to_string(),
            transaction_id: command.transaction_id,
            arguments,
        };
        out.extend_from_slice(&self.writer.write(&self.command_message(msg, &result)?)?);
        Ok(())
    }

    /// Wrap `command` in a [`Message`] on [`COMMAND_CHUNK_STREAM_ID`],
    /// echoing `request`'s message stream id (replies travel back on the
    /// same `NetConnection`/`NetStream` channel the request arrived on).
    fn command_message(&self, request: &Message, command: &Command) -> Result<Message> {
        Ok(Message {
            chunk_stream_id: ChunkStreamId::new(COMMAND_CHUNK_STREAM_ID),
            timestamp: Timestamp::ZERO,
            message_type_id: MessageTypeId::CommandAmf0,
            message_stream_id: request.message_stream_id,
            payload: command.to_body()?,
        })
    }

    /// Convert an Audio(8)/Video(9)/Data-AMF0(18) message to an FLV tag and
    /// emit it as [`ServerEvent::Media`], but only while
    /// [`State::Publishing`] and only on the stream id `publish` was accepted
    /// on (§7.2.2.6). Media outside a published stream belongs to no output
    /// and is dropped, which is reported rather than done silently: a
    /// publisher whose stream id is wrong would otherwise look healthy while
    /// producing nothing.
    fn emit_media_if_publishing(
        &mut self,
        tag_type: MessageTypeId,
        timestamp: u32,
        message_stream_id: MessageStreamId,
        payload: &[u8],
        events: &mut Vec<ServerEvent>,
    ) -> Result<()> {
        let inside_stream = self.state == State::Publishing
            && self.publish_stream_id == Some(message_stream_id.get());
        if !inside_stream {
            let what = if self.state == State::Publishing {
                "RTMP media on an unknown stream id"
            } else {
                "RTMP media before publish"
            };
            let damage = crate::damage::outside_stream(what, timestamp);
            return crate::damage::publish(
                &self.config.damage_policy,
                damage,
                events,
                ServerEvent::Damage,
            );
        }

        let flv = self.flv.tag(tag_type, timestamp, payload)?;
        events.push(ServerEvent::Media { flv });
        Ok(())
    }

    /// Unpack an Aggregate Message (22, §7.1.6) and deliver each contained
    /// sub-message exactly as an ordinary Audio/Video/Data-AMF0 message
    /// would be delivered; see [`crate::flv::unpack_aggregate`].
    ///
    /// A sub-message whose framing does not hold ends the aggregate (the
    /// good ones before it are already delivered) and is reported; the
    /// connection continues.
    fn deliver_aggregate(&mut self, msg: &Message, events: &mut Vec<ServerEvent>) -> Result<()> {
        let message_stream_id = msg.message_stream_id;
        let mut damage = Vec::new();
        unpack_aggregate(msg, &mut damage, |tag_type, timestamp, payload| {
            self.emit_media_if_publishing(tag_type, timestamp, message_stream_id, payload, events)
        })?;
        for report in damage {
            crate::damage::publish(
                &self.config.damage_policy,
                report,
                events,
                ServerEvent::Damage,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flv::{FLV_HEADER_LEN, FLV_PREV_TAG_SIZE_LEN, FLV_TAG_HEADER_LEN, FlvHeader};
    use crate::handshake::{HANDSHAKE_PACKET_LEN, RTMP_VERSION};
    use crate::ids::MessageStreamId;
    use crate::message::CONTROL_CHUNK_STREAM_ID as CTRL_CSID;
    use crate::test_support::{
        DEFAULT_AMF0_LIMITS, MAX_CHUNK_SIZE, MAX_COMMAND_LEN, MAX_FAILED_PUBLISH_ATTEMPTS,
        TEST_CHUNK_LIMITS,
    };
    use broadcast_core::ParseWith;
    use broadcast_core::Serialize;

    // ── Test-only wire builders (this crate's own encoders) ─────────────

    const CLIENT_CSID: u32 = 3;

    fn build_c0_c1() -> Vec<u8> {
        let mut v = vec![0u8; 1 + HANDSHAKE_PACKET_LEN];
        v[0] = RTMP_VERSION;
        v
    }

    fn build_c2() -> Vec<u8> {
        vec![0u8; HANDSHAKE_PACKET_LEN]
    }

    fn command_message(
        csid: u32,
        stream_id: u32,
        name: &str,
        txn: f64,
        args: Vec<Amf0Value>,
    ) -> Message {
        let body = Command {
            name: name.to_string(),
            transaction_id: txn,
            arguments: args,
        }
        .to_body()
        .unwrap();
        Message {
            chunk_stream_id: ChunkStreamId::new(csid),
            timestamp: Timestamp::ZERO,
            message_type_id: MessageTypeId::CommandAmf0,
            message_stream_id: MessageStreamId::new(stream_id),
            payload: body,
        }
    }

    fn connect_bytes(app: &str) -> Vec<u8> {
        let args = vec![Amf0Value::Object(vec![
            ("app".to_string(), Amf0Value::String(app.to_string())),
            (
                "type".to_string(),
                Amf0Value::String("nonprivate".to_string()),
            ),
        ])];
        let msg = command_message(CLIENT_CSID, 0, "connect", 1.0, args);
        ChunkWriter::new().write(&msg).unwrap()
    }

    fn connect_bytes_no_args() -> Vec<u8> {
        let msg = command_message(CLIENT_CSID, 0, "connect", 1.0, vec![]);
        ChunkWriter::new().write(&msg).unwrap()
    }

    fn create_stream_bytes() -> Vec<u8> {
        let msg = command_message(CLIENT_CSID, 0, "createStream", 2.0, vec![Amf0Value::Null]);
        ChunkWriter::new().write(&msg).unwrap()
    }

    fn publish_bytes(stream_id: u32, stream_key: &str) -> Vec<u8> {
        let args = vec![
            Amf0Value::Null,
            Amf0Value::String(stream_key.to_string()),
            Amf0Value::String("live".to_string()),
        ];
        let msg = command_message(CLIENT_CSID, stream_id, "publish", 3.0, args);
        ChunkWriter::new().write(&msg).unwrap()
    }

    fn av_bytes(
        stream_id: u32,
        message_type_id: MessageTypeId,
        csid: u32,
        timestamp: u32,
        payload: Vec<u8>,
    ) -> Vec<u8> {
        let msg = Message {
            chunk_stream_id: ChunkStreamId::new(csid),
            timestamp: Timestamp::from_millis(timestamp),
            message_type_id,
            message_stream_id: MessageStreamId::new(stream_id),
            payload,
        };
        ChunkWriter::new().write(&msg).unwrap()
    }

    /// Decode every reassembled [`Message`] out of a reply byte stream.
    /// Pre-sets a generous chunk size: this session's own `_result`/
    /// `onStatus` replies are always written with the writer's *current*
    /// chunk size (128 until `connect`'s `SetChunkSize` control message is
    /// sent, `config.chunk_size` after) but every individual message in
    /// these tests fits in a single chunk either way, so decoding under a
    /// single generous assumption reproduces the same framing without
    /// needing to replay `SetChunkSize` mid-decode.
    fn decode_messages(bytes: &[u8]) -> Vec<Message> {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        assembler.set_chunk_size(ChunkSize::new(65536).expect("a valid chunk size"));
        assembler.push(bytes).expect("well-formed reply stream")
    }

    fn decode_commands(bytes: &[u8]) -> Vec<Command> {
        decode_messages(bytes)
            .iter()
            .filter(|m| m.message_type_id == MessageTypeId::CommandAmf0)
            .map(|m| {
                Command::parse_with(&m.payload, &DEFAULT_AMF0_LIMITS)
                    .expect("well-formed command reply")
            })
            .collect()
    }

    fn onstatus_code(cmd: &Command) -> Option<String> {
        cmd.arguments.iter().find_map(|v| match v {
            Amf0Value::Object(pairs) => pairs.iter().find_map(|(k, v)| {
                if k == "code" {
                    match v {
                        Amf0Value::String(s) => Some(s.clone()),
                        _ => None,
                    }
                } else {
                    None
                }
            }),
            _ => None,
        })
    }

    /// Drive a session through handshake → connect → createStream →
    /// publish, returning `(session, all reply bytes, all events)`.
    fn publish_flow(
        config: RtmpServerConfig,
        stream_key: &str,
    ) -> (ServerSession, Vec<u8>, Vec<ServerEvent>) {
        let mut session = ServerSession::new(config);
        // `all_out` accumulates only *post-handshake* (chunk-encoded) reply
        // bytes: the handshake reply (S0+S1+S2) is a raw fixed-length
        // packet, not chunk-stream framing, so it must not be fed into a
        // `ChunkAssembler` alongside the chunk-encoded command replies.
        let mut all_out = Vec::new();
        let mut all_events = Vec::new();

        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        let (out, events) = session.handle_data(&connect_bytes("live")).unwrap();
        all_out.extend(out);
        all_events.extend(events);

        let (out, events) = session.handle_data(&create_stream_bytes()).unwrap();
        all_out.extend(out);
        all_events.extend(events);

        // ServerSession always allocates stream ids starting at 1.
        let (out, events) = session.handle_data(&publish_bytes(1, stream_key)).unwrap();
        all_out.extend(out);
        all_events.extend(events);

        (session, all_out, all_events)
    }

    // ── Handshake ─────────────────────────────────────────────────────────

    #[test]
    fn handshake_completes_and_reply_contains_s0_s1_s2() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        let (out1, events1) = session.handle_data(&build_c0_c1()).unwrap();
        assert_eq!(
            out1.len(),
            1 + HANDSHAKE_PACKET_LEN + HANDSHAKE_PACKET_LEN,
            "S0+S1+S2 must be a single 3073-byte reply"
        );
        assert!(events1.is_empty());

        let (out2, events2) = session.handle_data(&build_c2()).unwrap();
        assert!(out2.is_empty(), "C2 receipt produces no reply bytes itself");
        assert!(events2.is_empty());
    }

    #[test]
    fn handshake_split_across_calls_still_completes() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        let c0c1 = build_c0_c1();
        let (out1, _) = session.handle_data(&c0c1[..500]).unwrap();
        assert!(out1.is_empty(), "partial C0+C1 produces no reply yet");
        let (out2, _) = session.handle_data(&c0c1[500..]).unwrap();
        assert_eq!(out2.len(), 1 + 2 * HANDSHAKE_PACKET_LEN);
        let (_out3, _) = session.handle_data(&build_c2()).unwrap();
    }

    #[test]
    fn c2_pipelined_with_connect_chunk_in_one_call_still_parses_connect() {
        // Real clients commonly send C2 back-to-back with the very next
        // chunk-encoded message (e.g. `connect`) in the same TCP segment,
        // so both arrive together in a single `handle_data` call. The
        // post-handshake leftover bytes from that call must be handed to
        // the chunk assembler within the SAME call, not merely buffered
        // for a subsequent one.
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();

        let mut pipelined = build_c2();
        pipelined.extend_from_slice(&connect_bytes("live"));

        let (_out, events) = session.handle_data(&pipelined).unwrap();
        assert_eq!(
            events,
            vec![ServerEvent::Connected {
                app: "live".to_string()
            }],
            "C2 pipelined with the connect chunk in one handle_data call must \
             still yield Connected from that call (leftover bytes must not be dropped)"
        );
    }

    // ── connect ───────────────────────────────────────────────────────────

    #[test]
    fn connect_emits_connected_event_and_result_reply() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        let (out, events) = session.handle_data(&connect_bytes("live")).unwrap();
        assert_eq!(
            events,
            vec![ServerEvent::Connected {
                app: "live".to_string()
            }]
        );

        let commands = decode_commands(&out);
        assert!(
            commands.iter().any(|c| c.name == "_result"),
            "connect reply must contain a _result command"
        );
    }

    /// T12/T15: a configured `chunk_size` of 0 is not a valid Set Chunk Size
    /// value (§5.4.1); the connect reply must return `Err`, not panic.
    #[test]
    fn connect_with_invalid_configured_chunk_size_errors_not_panics() {
        let mut session = ServerSession::new(RtmpServerConfig::default().with_chunk_size(0));
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();
        let err = session.handle_data(&connect_bytes("live")).unwrap_err();
        assert!(
            matches!(err, RtmpError::ChunkSizeOutOfRange { value: 0 }),
            "{err:?}"
        );
    }

    /// RTMP-W6 (#1108): an AMF3-encoded `connect` (message type 17) is a
    /// leading format-marker byte + an otherwise-ordinary AMF0 command
    /// body — not a distinct grammar. Pre-fix, this hit the catch-all and
    /// got no reply at all (the client would hang until its own timeout).
    #[test]
    fn amf3_connect_is_answered_like_amf0() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        let args = vec![Amf0Value::Object(vec![(
            "app".to_string(),
            Amf0Value::String("live".to_string()),
        )])];
        let amf0_body = Command {
            name: "connect".to_string(),
            transaction_id: 1.0,
            arguments: args,
        }
        .to_body()
        .unwrap();
        let mut amf3_body = vec![0x00]; // AMF3 encoding marker byte
        amf3_body.extend(amf0_body);
        let msg = Message {
            chunk_stream_id: ChunkStreamId::new(CLIENT_CSID),
            timestamp: Timestamp::ZERO,
            message_type_id: MessageTypeId::CommandAmf3,
            message_stream_id: MessageStreamId::new(0),
            payload: amf3_body,
        };
        let bytes = ChunkWriter::new().write(&msg).unwrap();

        let (out, events) = session.handle_data(&bytes).unwrap();
        assert_eq!(
            events,
            vec![ServerEvent::Connected {
                app: "live".to_string()
            }]
        );
        let commands = decode_commands(&out);
        assert!(
            commands.iter().any(|c| c.name == "_result"),
            "AMF3 connect must still get a _result reply"
        );
    }

    /// RTMP-W6 (#1108): an Aggregate (22) message used to be silently
    /// dropped with no signal at all (then, briefly, surfaced as
    /// `ServerEvent::Unsupported`). It is now unpacked into its contained
    /// sub-messages; a *malformed* one is a `Malformed` error, and the
    /// opaque `0xAA` filler below is exactly that (a bogus `DataSize`/
    /// `Back Pointer`), so this exercises the reject side of the new
    /// behaviour.
    #[test]
    fn aggregate_message_surfaces_unsupported_event() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();
        session.handle_data(&connect_bytes("live")).unwrap();

        let msg = Message {
            chunk_stream_id: ChunkStreamId::new(CLIENT_CSID),
            timestamp: Timestamp::ZERO,
            message_type_id: MessageTypeId::Aggregate,
            message_stream_id: MessageStreamId::new(0),
            payload: vec![0xAA; 20], // opaque; not a valid aggregate body
        };
        let bytes = ChunkWriter::new().write(&msg).unwrap();

        let (_out, events) = session
            .handle_data(&bytes)
            .expect("a garbage aggregate body must not end the session");
        assert!(
            events.iter().any(|e| matches!(
                e,
                ServerEvent::Damage(d) if d.kind() == broadcast_core::damage::DamageKind::MediaUnitDropped
            )),
            "a garbage aggregate body must be reported, got {events:?}"
        );
    }

    /// Builds one Aggregate (22) body from `(tag type, timestamp, data)`
    /// sub-messages, writing the timestamps in FLV layout (24-bit high +
    /// extended low byte) and each `Back Pointer` as "size of this message
    /// including its header" (§7.1.6).
    fn aggregate_body(subs: &[(MessageTypeId, u32, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for &(tag_type, timestamp, data) in subs {
            let data_size = data.len() as u32;
            body.push(tag_type.to_u8());
            body.push((data_size >> 16) as u8);
            body.push((data_size >> 8) as u8);
            body.push(data_size as u8);
            body.push((timestamp >> 16) as u8);
            body.push((timestamp >> 8) as u8);
            body.push(timestamp as u8);
            body.push((timestamp >> 24) as u8);
            body.extend_from_slice(&[0, 0, 0]); // StreamID, always 0.
            body.extend_from_slice(data);
            let back_pointer = (11 + data.len()) as u32;
            body.extend_from_slice(&back_pointer.to_be_bytes());
        }
        body
    }

    /// Pulls the `(tag_type, timestamp)` out of one `Media` event's FLV
    /// bytes (the tag starts after the one-time FLV file header).
    fn first_flv_tag_header(flv: &[u8]) -> (MessageTypeId, u32) {
        let tag = if flv.len() > 13 && flv.starts_with(b"FLV") {
            &flv[13..]
        } else {
            flv
        };
        let ts_low24 = u32::from_be_bytes([0, tag[4], tag[5], tag[6]]);
        (
            MessageTypeId::from_u8(tag[0]),
            ts_low24 | (u32::from(tag[7]) << 24),
        )
    }

    /// Publishes through the full handshake/connect/createStream/publish
    /// sequence so subsequent media is actually emitted.
    fn publishing_session() -> ServerSession {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();
        session.handle_data(&connect_bytes("live")).unwrap();
        session.handle_data(&create_stream_bytes()).unwrap();
        session.handle_data(&publish_bytes(1, "mystream")).unwrap();
        session
    }

    /// RTMP-W6 remainder (#1108): a well-formed aggregate of two video +
    /// one audio sub-message must be delivered as three ordinary `Media`
    /// events with the sub-message timestamps preserved.
    #[test]
    fn aggregate_message_is_unpacked_into_media_events() {
        let mut session = publishing_session();
        let body = aggregate_body(&[
            (MessageTypeId::Video, 1000, &[0x17, 0x01, 0xAA, 0xBB]),
            (MessageTypeId::Video, 1040, &[0x27, 0x01, 0xCC]),
            (MessageTypeId::Audio, 1005, &[0xAF, 0x01, 0xDD, 0xEE]),
        ]);
        let msg = Message {
            chunk_stream_id: ChunkStreamId::new(CLIENT_CSID),
            timestamp: Timestamp::from_millis(1000), // == first sub-message ts, so offset is 0
            message_type_id: MessageTypeId::Aggregate,
            message_stream_id: MessageStreamId::new(1),
            payload: body,
        };
        let bytes = ChunkWriter::new().write(&msg).unwrap();
        let (_out, events) = session.handle_data(&bytes).unwrap();
        let tags: Vec<(MessageTypeId, u32)> = events
            .iter()
            .map(|e| match e {
                ServerEvent::Media { flv } => first_flv_tag_header(flv),
                other => panic!("expected only Media events, got {other:?}"),
            })
            .collect();
        assert_eq!(
            tags,
            vec![
                (MessageTypeId::Video, 1000),
                (MessageTypeId::Video, 1040),
                (MessageTypeId::Audio, 1005),
            ]
        );
    }

    /// §7.1.6 timestamp renormalization: when the first sub-message's ts
    /// differs from the aggregate's own, offset = (aggregate ts − first
    /// sub ts) is added to every sub-message ts.
    #[test]
    fn aggregate_timestamps_are_renormalized_against_the_aggregate() {
        let mut session = publishing_session();
        let body = aggregate_body(&[
            (MessageTypeId::Video, 50, &[0x17, 0x01]),
            (MessageTypeId::Audio, 60, &[0xAF, 0x01]),
        ]);
        let msg = Message {
            chunk_stream_id: ChunkStreamId::new(CLIENT_CSID),
            timestamp: Timestamp::from_millis(100),
            message_type_id: MessageTypeId::Aggregate,
            message_stream_id: MessageStreamId::new(1),
            payload: body,
        };
        let bytes = ChunkWriter::new().write(&msg).unwrap();
        let (_out, events) = session.handle_data(&bytes).unwrap();
        let tags: Vec<(MessageTypeId, u32)> = events
            .iter()
            .map(|e| match e {
                ServerEvent::Media { flv } => first_flv_tag_header(flv),
                other => panic!("expected only Media events, got {other:?}"),
            })
            .collect();
        // offset = 100 − 50 = 50 added to each.
        assert_eq!(
            tags,
            vec![(MessageTypeId::Video, 100), (MessageTypeId::Audio, 110)]
        );
    }

    /// RTMP-W6 remainder (#1108): a truncated aggregate (last sub-message
    /// claims more data than the body actually carries) must error, not
    /// partially deliver or silently drop.
    #[test]
    fn truncated_aggregate_message_errors() {
        let mut session = publishing_session();
        let mut body = aggregate_body(&[(MessageTypeId::Video, 0, &[0x17, 0x01, 0xAA])]);
        // Chop off the last sub-message's data + back pointer: its header
        // now claims 3 data bytes the body no longer has.
        body.truncate(body.len() - 5);
        let msg = Message {
            chunk_stream_id: ChunkStreamId::new(CLIENT_CSID),
            timestamp: Timestamp::ZERO,
            message_type_id: MessageTypeId::Aggregate,
            message_stream_id: MessageStreamId::new(1),
            payload: body,
        };
        let bytes = ChunkWriter::new().write(&msg).unwrap();
        let (_out, events) = session
            .handle_data(&bytes)
            .expect("a truncated aggregate must not end the session");
        assert!(
            events.iter().any(|e| matches!(
                e,
                ServerEvent::Damage(d) if d.kind() == broadcast_core::damage::DamageKind::MediaUnitDropped
            )),
            "a truncated aggregate must be reported, got {events:?}"
        );
    }

    /// A `Back Pointer` that disagrees with the sub-message's actual size
    /// is corruption — reject rather than trust it for framing.
    #[test]
    fn aggregate_with_bad_back_pointer_errors() {
        let mut session = publishing_session();
        let mut body = aggregate_body(&[(MessageTypeId::Video, 0, &[0x17, 0x01, 0xAA])]);
        let back_at = body.len() - 4;
        body[back_at] = 0xFF; // corrupt the back pointer
        let msg = Message {
            chunk_stream_id: ChunkStreamId::new(CLIENT_CSID),
            timestamp: Timestamp::ZERO,
            message_type_id: MessageTypeId::Aggregate,
            message_stream_id: MessageStreamId::new(1),
            payload: body,
        };
        let bytes = ChunkWriter::new().write(&msg).unwrap();
        let (_out, events) = session
            .handle_data(&bytes)
            .expect("a lying Back Pointer must not end the session");
        assert!(
            events.iter().any(|e| matches!(
                e,
                ServerEvent::Damage(d) if d.kind() == broadcast_core::damage::DamageKind::MediaUnitDropped
            )),
            "a lying Back Pointer must be reported, got {events:?}"
        );
    }

    #[test]
    fn connect_without_command_object_is_malformed() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        // No arguments at all: arg0 (the command object) is missing.
        let err = session.handle_data(&connect_bytes_no_args()).unwrap_err();
        assert!(
            matches!(err, RtmpError::UnexpectedState { .. }),
            "connect with no command-object argument must error, not default app to \"\""
        );
    }

    /// Gap 3 regression test (#738): connect with a command object present
    /// but missing the `app` key must be rejected.
    #[test]
    fn connect_with_object_missing_app_key_is_malformed() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        // Object is present but has no `app` key.
        let args = vec![Amf0Value::Object(vec![(
            "type".to_string(),
            Amf0Value::String("nonprivate".to_string()),
        )])];
        let msg = command_message(CLIENT_CSID, 0, "connect", 1.0, args);
        let bytes = ChunkWriter::new().write(&msg).unwrap();

        let err = session.handle_data(&bytes).unwrap_err();
        assert!(
            matches!(err, RtmpError::UnexpectedState { .. }),
            "connect with object missing 'app' key must error"
        );
    }

    /// Gap 3 regression test (#738): connect with a command object present
    /// but `app` value is not a String must be rejected.
    #[test]
    fn connect_with_app_as_number_is_malformed() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        // Object has `app` key but value is a Number, not a String.
        let args = vec![Amf0Value::Object(vec![
            ("app".to_string(), Amf0Value::Number(123.0)),
            (
                "type".to_string(),
                Amf0Value::String("nonprivate".to_string()),
            ),
        ])];
        let msg = command_message(CLIENT_CSID, 0, "connect", 1.0, args);
        let bytes = ChunkWriter::new().write(&msg).unwrap();

        let err = session.handle_data(&bytes).unwrap_err();
        assert!(
            matches!(err, RtmpError::UnexpectedState { .. }),
            "connect with app as Number must error, not accept numeric value"
        );
    }

    // ── createStream ──────────────────────────────────────────────────────

    #[test]
    fn create_stream_replies_result_with_stream_id() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();
        session.handle_data(&connect_bytes("live")).unwrap();

        let (out, _events) = session.handle_data(&create_stream_bytes()).unwrap();
        let commands = decode_commands(&out);
        let result = commands
            .iter()
            .find(|c| c.name == "_result")
            .expect("createStream _result reply");
        assert_eq!(
            result.arguments.get(1),
            Some(&Amf0Value::Number(1.0)),
            "first allocated stream id must be 1"
        );
    }

    #[test]
    fn create_stream_before_connect_is_unexpected_state() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        let err = session.handle_data(&create_stream_bytes()).unwrap_err();
        assert!(matches!(err, RtmpError::UnexpectedState { .. }));
    }

    // ── publish ───────────────────────────────────────────────────────────

    /// Release audit (CRITICAL): a peer-chosen publishing name of 65 518..=65 535
    /// bytes fits the request's AMF0 u16 string prefix but, echoed into the
    /// `"<key> is now published."` onStatus description, overflows it. That
    /// used to hit `to_bytes().expect(..)` and panic the server remotely.
    /// Such a `publish` body is now longer than `ServerLimits::max_command_len` and is
    /// rejected before parsing (#2813), so the remote path ends in a typed
    /// error even earlier.
    #[test]
    fn oversized_publish_name_errors_instead_of_panicking() {
        for len in [65_518usize, 65_530, 65_535] {
            let mut session = ServerSession::new(RtmpServerConfig::default());
            session.handle_data(&build_c0_c1()).unwrap();
            session.handle_data(&build_c2()).unwrap();
            session.handle_data(&connect_bytes("live")).unwrap();
            session.handle_data(&create_stream_bytes()).unwrap();
            let key = "k".repeat(len);
            let err = session
                .handle_data(&publish_bytes(1, &key))
                .expect_err("an oversized publish command must be an Err");
            assert!(
                matches!(err, RtmpError::CommandTooLong { .. }),
                "len {len}: {err:?}"
            );
        }
    }

    #[test]
    fn publish_reaches_publishing_emits_event_and_stream_begin_plus_onstatus() {
        let (_session, out, events) = publish_flow(RtmpServerConfig::default(), "testkey");

        assert!(events.contains(&ServerEvent::Publish {
            app: "live".to_string(),
            stream_key: "testkey".to_string(),
            stream_id: 1,
        }));

        let messages = decode_messages(&out);
        let has_stream_begin = messages.iter().any(|m| {
            m.message_type_id == MessageTypeId::UserControl
                && matches!(
                    UserControl::parse(&m.payload),
                    Ok(UserControl::StreamBegin(1))
                )
        });
        assert!(
            has_stream_begin,
            "publish reply must include StreamBegin(1)"
        );

        let commands = decode_commands(&out);
        let on_status = commands
            .iter()
            .find(|c| c.name == "onStatus")
            .expect("onStatus reply to publish");
        assert_eq!(
            onstatus_code(on_status).as_deref(),
            Some("NetStream.Publish.Start")
        );
    }

    #[test]
    fn publish_before_connect_is_unexpected_state() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        let err = session
            .handle_data(&publish_bytes(1, "testkey"))
            .unwrap_err();
        assert!(matches!(err, RtmpError::UnexpectedState { .. }));
    }

    #[test]
    fn publish_without_create_stream_is_unexpected_state() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();
        session.handle_data(&connect_bytes("live")).unwrap();

        // createStream never called: publish must not succeed on app-only.
        let err = session
            .handle_data(&publish_bytes(1, "testkey"))
            .unwrap_err();
        assert!(matches!(err, RtmpError::UnexpectedState { .. }));
    }

    #[test]
    fn create_stream_after_closed_is_unexpected_state() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();
        session.handle_data(&connect_bytes("live")).unwrap();
        session.handle_data(&create_stream_bytes()).unwrap();
        session.handle_data(&publish_bytes(1, "testkey")).unwrap();

        let delete_stream = command_message(
            CLIENT_CSID,
            1,
            "deleteStream",
            4.0,
            vec![Amf0Value::Null, Amf0Value::Number(1.0)],
        );
        let (_out, events) = session
            .handle_data(&ChunkWriter::new().write(&delete_stream).unwrap())
            .unwrap();
        assert_eq!(events, vec![ServerEvent::Eof]);

        let err = session.handle_data(&create_stream_bytes()).unwrap_err();
        assert!(
            matches!(err, RtmpError::UnexpectedState { .. }),
            "createStream after State::Closed must be rejected, not silently re-allowed"
        );
    }

    // ── Audio/Video → Media / FLV ─────────────────────────────────────────

    #[test]
    fn audio_and_video_emit_media_first_carries_flv_file_header() {
        let (mut session, _out, _events) = publish_flow(RtmpServerConfig::default(), "testkey");

        let (_out1, events1) = session
            .handle_data(&av_bytes(
                1,
                MessageTypeId::Audio,
                4,
                0,
                vec![0xAF, 0x01, 0xDE, 0xAD],
            ))
            .unwrap();
        assert_eq!(events1.len(), 1);
        let ServerEvent::Media { flv } = &events1[0] else {
            panic!("expected Media event");
        };
        assert!(
            flv.starts_with(b"FLV"),
            "the first Media event must carry the FLV file header"
        );

        let (_out2, events2) = session
            .handle_data(&av_bytes(
                1,
                MessageTypeId::Video,
                6,
                40,
                vec![0x17, 0x01, 0x00, 0x00, 0x00, 0xDE, 0xAD, 0xBE, 0xEF],
            ))
            .unwrap();
        assert_eq!(events2.len(), 1);
        let ServerEvent::Media { flv } = &events2[0] else {
            panic!("expected Media event");
        };
        assert!(
            !flv.starts_with(b"FLV"),
            "only the first Media event carries the file header"
        );
    }

    #[test]
    fn second_connect_while_publishing_is_rejected_and_media_keeps_flowing() {
        let (mut session, _out, _events) = publish_flow(RtmpServerConfig::default(), "testkey");

        let err = session.handle_data(&connect_bytes("live")).unwrap_err();
        assert!(matches!(err, RtmpError::UnexpectedState { .. }));

        let (_out, events) = session
            .handle_data(&av_bytes(
                1,
                MessageTypeId::Audio,
                4,
                0,
                vec![0xAF, 0x01, 0xDE, 0xAD],
            ))
            .unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ServerEvent::Media { .. })),
            "the rejected connect must not demote the session out of Publishing"
        );
    }

    #[test]
    fn concatenated_media_forms_structurally_valid_flv() {
        let (mut session, _out, _events) = publish_flow(RtmpServerConfig::default(), "testkey");

        let mut flv_stream = Vec::new();
        let (_out1, events1) = session
            .handle_data(&av_bytes(
                1,
                MessageTypeId::Audio,
                4,
                0,
                vec![0xAF, 0x01, 1, 2, 3],
            ))
            .unwrap();
        let (_out2, events2) = session
            .handle_data(&av_bytes(
                1,
                MessageTypeId::Video,
                6,
                33,
                vec![0x17, 0x01, 0, 0, 0, 4, 5, 6],
            ))
            .unwrap();
        for e in events1.into_iter().chain(events2) {
            if let ServerEvent::Media { flv } = e {
                flv_stream.extend(flv);
            }
        }

        // File header (13 bytes): signature/version/flags/data-offset/prevTagSize0.
        assert_eq!(&flv_stream[0..3], b"FLV");
        assert_eq!(flv_stream[3], 1, "FLV version");
        assert_eq!(flv_stream[4], 0b0000_0101, "audio+video TypeFlags");
        assert_eq!(
            u32::from_be_bytes(flv_stream[5..9].try_into().unwrap()),
            9,
            "DataOffset (header size)"
        );
        assert_eq!(
            u32::from_be_bytes(flv_stream[9..13].try_into().unwrap()),
            0,
            "PreviousTagSize0"
        );

        // First tag (audio): TagType=8, DataSize=5.
        let tag1 = &flv_stream[13..];
        assert_eq!(tag1[0], MessageTypeId::Audio.to_u8());
        let data_size1 =
            (u32::from(tag1[1]) << 16) | (u32::from(tag1[2]) << 8) | u32::from(tag1[3]);
        assert_eq!(data_size1, 5);
        let tag1_total = FLV_TAG_HEADER_LEN + 5 + FLV_PREV_TAG_SIZE_LEN;
        let prev_tag_size1 = u32::from_be_bytes(
            flv_stream[13 + tag1_total - 4..13 + tag1_total]
                .try_into()
                .unwrap(),
        );
        assert_eq!(prev_tag_size1 as usize, FLV_TAG_HEADER_LEN + 5);

        // Second tag (video) immediately follows.
        let tag2 = &flv_stream[13 + tag1_total..];
        assert_eq!(tag2[0], MessageTypeId::Video.to_u8());
        let data_size2 =
            (u32::from(tag2[1]) << 16) | (u32::from(tag2[2]) << 8) | u32::from(tag2[3]);
        assert_eq!(data_size2, 8);
        assert_eq!(
            flv_stream.len(),
            13 + tag1_total + FLV_TAG_HEADER_LEN + 8 + FLV_PREV_TAG_SIZE_LEN
        );
    }

    #[test]
    fn data_amf0_onmetadata_emits_media_with_script_tag_type() {
        let (mut session, _out, _events) = publish_flow(RtmpServerConfig::default(), "testkey");

        // A representative onMetadata Data-AMF0 payload: handler-name
        // string followed by a properties object (§7.1's Data Message
        // shape), same as e.g. width/height/framerate metadata a real
        // encoder sends.
        let mut payload = Amf0Value::String("onMetaData".to_string())
            .try_to_bytes()
            .unwrap();
        payload.extend(
            Amf0Value::Object(vec![
                ("width".to_string(), Amf0Value::Number(1920.0)),
                ("height".to_string(), Amf0Value::Number(1080.0)),
            ])
            .try_to_bytes()
            .unwrap(),
        );

        let (_out, events) = session
            .handle_data(&av_bytes(1, MessageTypeId::DataAmf0, 4, 0, payload))
            .unwrap();

        assert_eq!(events.len(), 1);
        let ServerEvent::Media { flv } = &events[0] else {
            panic!("expected Media event");
        };
        assert!(
            flv.starts_with(b"FLV"),
            "the first Media event must carry the FLV file header"
        );
        let tag_type = flv[FLV_HEADER_LEN + FLV_PREV_TAG_SIZE_LEN];
        assert_eq!(
            tag_type,
            MessageTypeId::DataAmf0.to_u8(),
            "Data-AMF0 message must produce a script(18) FLV tag"
        );
    }

    #[test]
    fn set_data_frame_prefix_is_stripped_from_the_script_tag() {
        let (mut session, _out, _events) = publish_flow(RtmpServerConfig::default(), "testkey");
        let mut payload = Amf0Value::String("@setDataFrame".to_string())
            .try_to_bytes()
            .unwrap();
        let metadata = Amf0Value::String("onMetaData".to_string())
            .try_to_bytes()
            .unwrap();
        payload.extend(&metadata);
        payload.extend(
            Amf0Value::Object(vec![("width".to_string(), Amf0Value::Number(1920.0))])
                .try_to_bytes()
                .unwrap(),
        );

        let (_out, events) = session
            .handle_data(&av_bytes(1, MessageTypeId::DataAmf0, 4, 0, payload))
            .unwrap();
        let ServerEvent::Media { flv } = &events[0] else {
            panic!("expected Media event");
        };
        let body_at = FLV_HEADER_LEN + FLV_PREV_TAG_SIZE_LEN + FLV_TAG_HEADER_LEN;
        assert_eq!(
            &flv[body_at..body_at + metadata.len()],
            metadata.as_slice(),
            "the script tag must start with the onMetaData name, not @setDataFrame"
        );
    }

    #[test]
    fn media_before_publishing_is_silently_dropped() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();
        session.handle_data(&connect_bytes("live")).unwrap();
        session.handle_data(&create_stream_bytes()).unwrap();

        // publish never called: state is Connected, not Publishing. The
        // media belongs to no published stream, so it is dropped — and
        // reported, so a publisher is not left believing it went out.
        let (_out, events) = session
            .handle_data(&av_bytes(1, MessageTypeId::Audio, 4, 0, vec![0xAF, 0x01]))
            .unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(matches!(
            &events[0],
            ServerEvent::Damage(d)
                if d.kind() == broadcast_core::damage::DamageKind::MediaUnitDropped
                    && d.severity() == broadcast_core::damage::Severity::Informational
        ));
    }

    // ── expected_stream_key mismatch ──────────────────────────────────────

    #[test]
    fn stream_key_mismatch_suppresses_publish_and_media_events() {
        let config = RtmpServerConfig {
            expected_stream_key: Some("rightkey".to_string()),
            ..RtmpServerConfig::default()
        };
        let (mut session, out, events) = publish_flow(config, "wrongkey");

        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ServerEvent::Publish { .. })),
            "mismatched stream key must not emit Publish"
        );

        let commands = decode_commands(&out);
        let on_status = commands
            .iter()
            .find(|c| c.name == "onStatus")
            .expect("onStatus reply on mismatch");
        assert_eq!(
            onstatus_code(on_status).as_deref(),
            Some("NetStream.Publish.BadName")
        );

        // Session never entered Publishing: subsequent A/V produces no Media,
        // only the report that it was dropped.
        let (_out2, events2) = session
            .handle_data(&av_bytes(1, MessageTypeId::Audio, 4, 0, vec![0xAF, 0x01]))
            .unwrap();
        assert!(
            !events2
                .iter()
                .any(|e| matches!(e, ServerEvent::Media { .. })),
            "no Media may be emitted after a rejected publish"
        );
        assert_eq!(events2.len(), 1, "{events2:?}");
        assert!(matches!(&events2[0], ServerEvent::Damage(_)));
    }

    #[test]
    fn stream_key_match_still_publishes_with_key_configured() {
        let config = RtmpServerConfig {
            expected_stream_key: Some("rightkey".to_string()),
            ..RtmpServerConfig::default()
        };
        let (_session, _out, events) = publish_flow(config, "rightkey");
        assert!(
            events.contains(&ServerEvent::Publish {
                app: "live".to_string(),
                stream_key: "rightkey".to_string(),
                stream_id: 1,
            }),
            "a stream key matching expected_stream_key must still publish"
        );
    }

    #[test]
    fn too_many_failed_publish_attempts_closes_the_session() {
        let config = RtmpServerConfig {
            expected_stream_key: Some("rightkey".to_string()),
            ..RtmpServerConfig::default()
        };
        let mut session = ServerSession::new(config);
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();
        session.handle_data(&connect_bytes("live")).unwrap();
        session.handle_data(&create_stream_bytes()).unwrap();

        for attempt in 1..=MAX_FAILED_PUBLISH_ATTEMPTS {
            let (_out, events) = session.handle_data(&publish_bytes(1, "wrongkey")).unwrap_or_else(|e| {
                panic!("attempt {attempt} of {MAX_FAILED_PUBLISH_ATTEMPTS} must still be rejected, not error out: {e}")
            });
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, ServerEvent::Publish { .. })),
                "attempt {attempt} must not publish"
            );
        }

        // The attempt beyond MAX_FAILED_PUBLISH_ATTEMPTS must end the
        // session instead of replying BadName again.
        let err = session
            .handle_data(&publish_bytes(1, "wrongkey"))
            .expect_err("the attempt beyond MAX_FAILED_PUBLISH_ATTEMPTS must close the session");
        assert!(matches!(err, RtmpError::UnexpectedState { .. }));

        // The session stays closed even for the correct key.
        let err = session
            .handle_data(&publish_bytes(1, "rightkey"))
            .expect_err(
                "publish must be rejected once the session was closed for too many failures",
            );
        assert!(matches!(err, RtmpError::UnexpectedState { .. }));
    }

    #[test]
    fn constant_time_eq_matches_naive_equality() {
        assert!(constant_time_eq(b"rightkey", b"rightkey"));
        assert!(!constant_time_eq(b"rightkey", b"wrongkey"));
        assert!(!constant_time_eq(b"short", b"muchlonger"));
        assert!(constant_time_eq(b"", b""));
    }

    // ── Ack accounting ────────────────────────────────────────────────────

    #[test]
    fn ack_written_once_window_ack_size_is_crossed() {
        let config = RtmpServerConfig {
            window_ack_size: 32,
            ..RtmpServerConfig::default()
        };
        let mut session = ServerSession::new(config);
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        // connect's chunk-encoded bytes comfortably exceed 32 bytes.
        let (out, _events) = session.handle_data(&connect_bytes("live")).unwrap();
        let messages = decode_messages(&out);
        let has_ack = messages.iter().any(|m| {
            matches!(
                ProtocolControl::from_message(m),
                Ok(Some(ProtocolControl::Acknowledgement(_)))
            )
        });
        assert!(
            has_ack,
            "crossing window_ack_size must produce an Acknowledgement"
        );
    }

    #[test]
    fn no_ack_below_window_ack_size() {
        let config = RtmpServerConfig {
            window_ack_size: 10_000_000,
            ..RtmpServerConfig::default()
        };
        let mut session = ServerSession::new(config);
        session.handle_data(&build_c0_c1()).unwrap();
        let (out, _events) = session.handle_data(&build_c2()).unwrap();
        let messages = decode_messages(&out);
        assert!(
            !messages.iter().any(|m| matches!(
                ProtocolControl::from_message(m),
                Ok(Some(ProtocolControl::Acknowledgement(_)))
            )),
            "no Acknowledgement should be due yet"
        );
    }

    // ── Garbage / truncated input never panics ────────────────────────────

    #[test]
    fn garbage_command_payload_after_handshake_is_error_not_panic() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        // A structurally valid chunk envelope (Type0 header, Command-AMF0
        // type id) whose payload is not valid AMF0 (0xFF is not a defined
        // AMF0 marker) — Command::parse must reject this, not panic.
        let bogus = Message {
            chunk_stream_id: ChunkStreamId::new(CLIENT_CSID),
            timestamp: Timestamp::ZERO,
            message_type_id: MessageTypeId::CommandAmf0,
            message_stream_id: MessageStreamId::new(0),
            payload: vec![0xFF, 0xFF, 0xFF, 0xFF],
        };
        let bytes = ChunkWriter::new().write(&bogus).unwrap();
        let err = session.handle_data(&bytes).unwrap_err();
        assert!(matches!(
            err,
            RtmpError::UnsupportedAmf0Marker { .. }
                | RtmpError::Malformed { .. }
                | RtmpError::BufferTooShort(..)
        ));
    }

    /// #2813: a Command Message body is decoded into a full AMF0 value tree
    /// before any state-machine check (including the `connect` stream-key
    /// gate), on any connection, before authentication. A body over
    /// `ServerLimits::max_command_len` is now rejected before that parse.
    #[test]
    fn command_body_over_the_length_cap_is_rejected_before_amf0_parsing() {
        for message_type_id in [MessageTypeId::CommandAmf0, MessageTypeId::CommandAmf3] {
            let mut session = ServerSession::new(RtmpServerConfig::default());
            session.handle_data(&build_c0_c1()).unwrap();
            session.handle_data(&build_c2()).unwrap();

            let oversized = Message {
                chunk_stream_id: ChunkStreamId::new(CLIENT_CSID),
                timestamp: Timestamp::ZERO,
                message_type_id,
                message_stream_id: MessageStreamId::new(0),
                payload: vec![crate::amf0::marker::NULL; MAX_COMMAND_LEN + 1],
            };
            let bytes = ChunkWriter::new().write(&oversized).unwrap();
            let err = session.handle_data(&bytes).unwrap_err();
            assert!(matches!(
                err,
                RtmpError::CommandTooLong { len, max }
                    if len == MAX_COMMAND_LEN + 1 && max == MAX_COMMAND_LEN
            ));
        }
    }

    #[test]
    fn truncated_post_handshake_bytes_do_not_panic() {
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();

        // A handful of arbitrary bytes with no complete chunk in them.
        let (out, events) = session.handle_data(&[0x03, 0x01, 0x02]).unwrap();
        assert!(out.is_empty());
        assert!(events.is_empty());
    }

    // ── Mutation-check sentinels ──────────────────────────────────────────

    #[test]
    fn mutation_check_publish_event_must_echo_actual_stream_key() {
        let (_session, _out, events) =
            publish_flow(RtmpServerConfig::default(), "specific-key-xyz");
        let publish_event = events
            .iter()
            .find_map(|e| match e {
                ServerEvent::Publish { stream_key, .. } => Some(stream_key.clone()),
                _ => None,
            })
            .expect("Publish event");
        assert_eq!(
            publish_event, "specific-key-xyz",
            "a hardcoded/ignored stream_key would fail this"
        );
    }

    #[test]
    fn mutation_check_flv_file_header_bytes_are_exact() {
        let header = FlvHeader::new(true, true).try_to_bytes().unwrap();
        assert_eq!(
            header,
            vec![
                b'F',
                b'L',
                b'V',        // Signature
                1,           // Version
                0b0000_0101, // TypeFlags: audio + video
                0,
                0,
                0,
                9, // DataOffset = 9
                0,
                0,
                0,
                0, // PreviousTagSize0 = 0
            ]
        );
    }

    // ── Regression: client Set Chunk Size mid-buffer (#738 Task 8) ────────

    #[test]
    fn client_set_chunk_size_takes_effect_before_next_message_in_same_call() {
        // Reproduces the exact bug a real `ffmpeg` publish surfaced: the
        // client sends its own SetChunkSize (as ffmpeg does, right after
        // `connect`) and, in the very same TCP segment / `handle_data` call,
        // the next message is already framed at the *new* chunk size. If
        // `ServerSession` collected a whole batch of messages from one
        // `ChunkAssembler::push` before dispatching any of them (applying
        // SetChunkSize's effect only afterwards), that next message would
        // be misparsed under the *old* chunk size.
        let (mut session, _out, _events) = publish_flow(RtmpServerConfig::default(), "testkey");

        let new_chunk_size = ChunkSize::new(4096).expect("a valid chunk size");
        let set_chunk_size_bytes = ChunkWriter::new()
            .write(&ProtocolControl::SetChunkSize(new_chunk_size).to_message())
            .unwrap();

        // A video payload bigger than the *default* 128-byte chunk size but
        // written by a client-side writer already using the new size, so it
        // lands as a single physical chunk — the shape a real client
        // produces immediately after raising its chunk size.
        let big_payload = vec![0x17u8; 300];
        let mut client_writer = ChunkWriter::new();
        client_writer.set_chunk_size(new_chunk_size);
        let video_bytes = client_writer
            .write(&Message {
                chunk_stream_id: ChunkStreamId::new(6),
                timestamp: Timestamp::ZERO,
                message_type_id: MessageTypeId::Video,
                message_stream_id: MessageStreamId::new(1),
                payload: big_payload.clone(),
            })
            .unwrap();

        let mut combined = set_chunk_size_bytes;
        combined.extend_from_slice(&video_bytes);

        // Both messages arrive in a single `handle_data` call: this is the
        // exact shape that broke before the incremental-dispatch fix.
        let (_out, events) = session.handle_data(&combined).expect(
            "SetChunkSize must take effect before parsing the message that follows it \
                     in the same handle_data call, not only on a subsequent call",
        );

        let media = events
            .iter()
            .find_map(|e| match e {
                ServerEvent::Media { flv } => Some(flv.clone()),
                _ => None,
            })
            .expect("the video message must still be parsed into a Media event");
        assert!(
            media
                .windows(big_payload.len())
                .any(|w| w == big_payload.as_slice()),
            "the video payload must survive intact through the chunk-size change"
        );
    }

    /// #2741: a peer that announces a chunk size above the caller's ceiling
    /// used to be accepted with the size silently clamped to
    /// the ceiling; the session then parsed the peer's next chunks at a
    /// size the peer never used, mis-framing the rest of the stream with no
    /// signal. The announcement is now refused, so the session closes with
    /// an error naming the field instead of corrupting what follows.
    #[test]
    fn an_announced_chunk_size_above_the_engine_ceiling_is_refused_not_clamped() {
        let (mut session, _out, _events) = publish_flow(RtmpServerConfig::default(), "testkey");
        let above_ceiling = MAX_CHUNK_SIZE + 1;
        assert!(
            ChunkSize::new(above_ceiling).is_ok(),
            "the announced value must be a legal wire size the caller's ceiling refuses"
        );
        let payload = above_ceiling.to_be_bytes().to_vec();
        let announcement = Message {
            chunk_stream_id: CTRL_CSID,
            timestamp: Timestamp::ZERO,
            message_type_id: MessageTypeId::SetChunkSize,
            message_stream_id: MessageStreamId::new(0),
            payload,
        };
        let bytes = ChunkWriter::new().write(&announcement).unwrap();
        let err = session
            .handle_data(&bytes)
            .expect_err("a chunk size above the engine ceiling must be refused");
        assert!(
            matches!(
                err,
                RtmpError::ChunkSizeOutOfRange { value } if value == MAX_CHUNK_SIZE + 1
            ),
            "{err:?}"
        );
    }

    /// #1108 incremental dispatch, carried over once the announcement is its
    /// own message: a Set Chunk Size and the chunks framed at the new size in
    /// the same `handle_data` call must be parsed at the new size, with
    /// nothing parsed twice on either side of the change.
    #[test]
    fn a_chunk_size_announced_at_the_ceiling_takes_effect_within_the_same_call() {
        let (mut session, _out, _events) = publish_flow(RtmpServerConfig::default(), "testkey");
        let ceiling = ChunkSize::new(MAX_CHUNK_SIZE).expect("the ceiling is a valid size");
        let announcement = ProtocolControl::SetChunkSize(ceiling).to_message();
        let mut combined = ChunkWriter::new().write(&announcement).unwrap();

        let payload = vec![0x17u8; 300];
        let mut client_writer = ChunkWriter::new();
        client_writer.set_chunk_size(ceiling);
        combined.extend_from_slice(
            &client_writer
                .write(&Message {
                    chunk_stream_id: ChunkStreamId::new(6),
                    timestamp: Timestamp::ZERO,
                    message_type_id: MessageTypeId::Video,
                    message_stream_id: MessageStreamId::new(1),
                    payload: payload.clone(),
                })
                .unwrap(),
        );

        let (_out, events) = session
            .handle_data(&combined)
            .expect("the announcement and the chunks framed after it parse in one call");
        let media = events
            .iter()
            .find_map(|e| match e {
                ServerEvent::Media { flv } => Some(flv.clone()),
                _ => None,
            })
            .expect("the video message is parsed into a Media event exactly once");
        assert!(media.windows(payload.len()).any(|w| w == payload));
    }

    #[test]
    fn control_chunk_stream_id_constant_matches_message_module() {
        // Sanity: our reply csid choice for command messages must not
        // collide with the reserved control/user-control csid.
        assert_ne!(COMMAND_CHUNK_STREAM_ID, CTRL_CSID.get());
    }

    #[test]
    fn next_stream_id_saturates_instead_of_overflowing() {
        // Mutation check: with `next_stream_id` already at `u32::MAX`, a
        // bare `+= 1` panics (debug-mode overflow check) or wraps to 0
        // (release mode) — either way, the wrong behaviour. `saturating_add`
        // must instead keep it pinned at `u32::MAX`.
        let mut session = ServerSession::new(RtmpServerConfig::default());
        session.handle_data(&build_c0_c1()).unwrap();
        session.handle_data(&build_c2()).unwrap();
        session.handle_data(&connect_bytes("live")).unwrap();

        session.next_stream_id = u32::MAX;
        let (out, _events) = session
            .handle_data(&create_stream_bytes())
            .expect("createStream must not panic when next_stream_id is already u32::MAX");

        let commands = decode_commands(&out);
        let result = commands
            .iter()
            .find(|c| c.name == "_result")
            .expect("createStream _result reply");
        assert_eq!(
            result.arguments.get(1),
            Some(&Amf0Value::Number(f64::from(u32::MAX))),
            "the stream id allocated at the u32::MAX boundary must still be u32::MAX"
        );
        assert_eq!(
            session.next_stream_id,
            u32::MAX,
            "next_stream_id must saturate at u32::MAX, not wrap to 0"
        );
    }

    // ── serde (feature "serde") ────────────────────────────────────────────

    #[cfg(feature = "serde")]
    #[test]
    fn server_config_and_server_event_serde_round_trip() {
        let config = RtmpServerConfig::default()
            .with_chunk_size(8192)
            .with_expected_stream_key(Some("k".to_string()));
        let json = serde_json::to_string(&config).expect("serialize RtmpServerConfig");
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(value["chunk_size"], serde_json::json!(8192));
        assert_eq!(value["expected_stream_key"], serde_json::json!("k"));

        // The event itself is write-only (see `ServerEvent`'s doc): its
        // `Damage` arm cannot be reconstructed, so the shape is what is
        // asserted rather than a round trip.
        let event = ServerEvent::Publish {
            app: "live".to_string(),
            stream_key: "testkey".to_string(),
            stream_id: 1,
        };
        let json = serde_json::to_string(&event).expect("serialize ServerEvent");
        let shape: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(shape["Publish"]["app"], serde_json::json!("live"));
        assert_eq!(shape["Publish"]["stream_id"], serde_json::json!(1));
    }
}
