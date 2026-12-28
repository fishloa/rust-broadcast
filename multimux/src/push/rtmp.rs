//! RTMP push transport — client publish to a remote RTMP server.
//!
//! Adobe RTMP 1.0 §7.2 (NetConnection/NetStream commands). RTMP Audio (type
//! 8) / Video (type 9) messages carry FLV `AudioTagHeader`+`AACAUDIODATA` /
//! `VideoTagHeader`+`AVCVIDEOPACKET` bodies (Adobe FLV v10.1 Annex E
//! §E.4.2/§E.4.3) — **not** MPEG-2 TS (issue #934: the pre-fix defect muxed
//! every push output, RTMP included, to MPEG-2 TS and shipped those TS bytes
//! as a video message, which no RTMP server can decode). `PushTransport::setup`
//! checks the tracks against the server's Enhanced RTMP capabilities, sends
//! `onMetaData` plus every track's sequence header once (AVC/AAC in the
//! Annex E layout, the E-RTMP FourCC codecs and further tracks as E-RTMP
//! messages), then
//! the connection's `RtmpMuxStage` frames every later sample as FLV-framed
//! payloads (`transmux::flv_frame_payloads`) dispatched through
//! `send_video`/`send_audio` — see `transmux::flv` for the tag-body layout this
//! reuses.
//!
//! # `rtmps://` (TLS)
//!
//! An `rtmps://` target runs over TLS from the first byte, on port 443 when the
//! URL names none, over the TLS client of `rtsp-runtime` that the `rtsps://`
//! push uses: `rtmp-runtime` takes any stream
//! ([`AsyncRtmpClient::from_stream`](rtmp_runtime::io::AsyncRtmpClient::from_stream))
//! and has no TLS of its own. The server's certificate and name are verified; a
//! refused certificate or a failed handshake fails the connect, never falling
//! back to plain TCP. Without this crate's `tls` feature the target is refused
//! when the configuration is read.

use crate::push::{MuxError, PushTransport, SendMediaError};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant as StageTimestamp, Stage};
use rtmp_runtime::flv::{PublishMessage, publish_open_with_color};
use rtmp_runtime::ids::Timestamp;
use rtmp_runtime::target::RtmpTarget;
use std::future::Future;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use transmux::CodecConfig;
use transmux::RtmpMuxStage;
use transmux::flv_track_kind;
#[cfg(all(test, feature = "whip", feature = "whep"))]
use transmux::ir::DataIdentity;
use transmux::ir::TrackSpec;
use transmux::mux_stage::{InterleaveOrder, InterleaveStage, MuxInput, MuxOutput};

/// Per-connection configuration for the RTMP push transport.
///
/// The target is parsed once by the caller with [`RtmpTarget::parse`] (or
/// [`RtmpTarget::parse_or_default`]); the transport never parses the URL
/// again, so the app, key and `tcUrl` cannot disagree between the two.
#[derive(Clone)]
#[non_exhaustive]
pub struct RtmpTransportConfig {
    /// The fully resolved publish target.
    pub target: RtmpTarget,
    /// Bounds on every awaited IO the push performs (SP6.1, defect 4; audit run
    /// 7, W17): the connect and handshake, and each outbound write. A test, or
    /// an operator with an unusually slow peer, overrides them here.
    pub timeouts: broadcast_net::timeouts::Timeouts,
    /// See [`Self::with_tls`].
    pub(crate) tls_files: crate::config::TlsClientSpec,
    /// How an `rtmps://` server is verified, in place of `tls_files`.
    #[cfg(feature = "tls")]
    pub(crate) tls: Option<rtsp_runtime::tls::TlsClientConfig>,
}

/// Manual `Debug`: the stream key is a publish secret and never renders
/// (issue #1142).
impl std::fmt::Debug for RtmpTransportConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtmpTransportConfig")
            .field("target", &self.target)
            .field("timeouts", &self.timeouts)
            .finish()
    }
}

impl RtmpTransportConfig {
    /// A publish target and the caller's IO bounds.
    #[must_use]
    pub fn new(target: RtmpTarget, timeouts: broadcast_net::timeouts::Timeouts) -> Self {
        Self {
            target,
            timeouts,
            tls_files: crate::config::TlsClientSpec::default(),
            #[cfg(feature = "tls")]
            tls: None,
        }
    }

    /// Set how an `rtmps://` server is verified and what is presented to it.
    /// The files are read for each connection; the default is the platform
    /// trust store and no client certificate.
    #[must_use]
    pub fn with_tls(mut self, tls: crate::config::TlsClientSpec) -> Self {
        self.tls_files = tls;
        self
    }

    /// Set the IO timeouts (SP6.1); `handshake` bounds the TLS handshake of an
    /// `rtmps://` target and, after it, the RTMP one.
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: broadcast_net::timeouts::Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }
}

/// The connection of a push: TCP, or TLS over it.
trait Connection: AsyncRead + AsyncWrite + Unpin + Send + Sync {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + Sync> Connection for T {}

type PushClient = rtmp_runtime::io::AsyncRtmpClient<Box<dyn Connection>>;

/// `work`, or a timeout error naming `what` after `limit`.
async fn bounded<T>(
    limit: std::time::Duration,
    what: &'static str,
    work: impl Future<Output = Result<T, RtmpConnectError>>,
) -> Result<T, RtmpConnectError> {
    tokio::time::timeout(limit, work).await.unwrap_or_else(|_| {
        Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{what} timed out")).into())
    })
}

/// The push's TCP connection, its unsent bytes bounded the way the origin
/// bounds its connections' (`TCP_NOTSENT_LOWAT` on Linux; see
/// [`crate::origin::write_stall::report_progress_early`]).
async fn dial(config: &RtmpTransportConfig) -> Result<TcpStream, RtmpConnectError> {
    bounded(config.timeouts.connect, "connect", async {
        let addresses = config.target.resolve().await?;
        let stream = TcpStream::connect(&addresses[..]).await?;
        crate::origin::write_stall::report_progress_early(&stream);
        Ok(stream)
    })
    .await
}

async fn open(config: &RtmpTransportConfig) -> Result<Box<dyn Connection>, RtmpConnectError> {
    let target = &config.target;
    if target.tls && !cfg!(feature = "tls") {
        return Err(RtmpConnectError::TlsNotBuilt);
    }
    let tcp = dial(config).await?;
    if target.tls {
        bounded(
            config.timeouts.handshake,
            "TLS handshake",
            encrypt(tcp, config),
        )
        .await
    } else {
        Ok(Box::new(tcp))
    }
}

#[cfg(feature = "tls")]
async fn encrypt(
    tcp: TcpStream,
    config: &RtmpTransportConfig,
) -> Result<Box<dyn Connection>, RtmpConnectError> {
    let server_name = match &config.target.host {
        url::Host::Ipv6(ip) => ip.to_string(),
        host => host.to_string(),
    };
    let tls = match &config.tls {
        Some(tls) => tls.clone(),
        None => crate::source::client_host::tls_client_config(&config.tls_files)
            .map_err(|(_, reason)| RtmpConnectError::TlsFiles(reason))?,
    };
    let stream = rtsp_runtime::tls::connect(tcp, &server_name, &tls)
        .await
        .map_err(RtmpConnectError::Tls)?;
    Ok(Box::new(stream))
}

#[cfg(not(feature = "tls"))]
async fn encrypt(
    _tcp: TcpStream,
    _config: &RtmpTransportConfig,
) -> Result<Box<dyn Connection>, RtmpConnectError> {
    Err(RtmpConnectError::TlsNotBuilt)
}

/// The RTMP push transport: the rtmp-runtime async client adapter (SP6.1).
pub struct RtmpTransport {
    client: Option<PushClient>,
    /// Kept to blank the stream key out of any text the server sends back.
    stream_key: String,
    /// The connection's sample muxer: FLV tag framing, the RTMP chunk stream
    /// and the tag order all live here, so they continue across samples.
    muxer: Option<RtmpPushMux>,
    /// The tracks the last `setup` left out because the server did not offer
    /// them.
    dropped: Vec<DroppedTrack>,
}

/// A track an RTMP push leaves out because the server's `connect` `_result`
/// did not offer its codec, or a further track of its media type (E-RTMP v2
/// "Enhancing NetConnection connect Command").
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DroppedTrack {
    /// The track left out.
    pub track_id: TrackId,
    /// What the server did not offer for it.
    pub not_offered: rtmp_runtime::ertmp::NotOffered,
}

impl DroppedTrack {
    /// `track_id` left out because the server did not offer `not_offered`.
    #[must_use]
    pub fn new(track_id: TrackId, not_offered: rtmp_runtime::ertmp::NotOffered) -> Self {
        Self {
            track_id,
            not_offered,
        }
    }
}

impl RtmpTransport {
    /// The tracks the last [`PushTransport::setup`] left out, each with what
    /// the server did not offer; their samples are skipped.
    #[must_use]
    pub fn dropped_tracks(&self) -> &[DroppedTrack] {
        &self.dropped
    }
}

impl std::fmt::Debug for RtmpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtmpTransport")
            .field("connected", &self.client.is_some())
            .finish()
    }
}

/// The chunk size the publishing client's own chunk writer frames at.
///
/// The connection announces this size once at publish (RTMP 1.0 §5.4.1), and a
/// receiver applies it to every later chunk on the connection — including the
/// ones this transport's muxer writes through [`write_message`], so the muxer
/// must frame at exactly the same size.
fn publish_chunk_size() -> usize {
    usize::try_from(
        rtmp_runtime::client::RtmpClientConfig::for_profile(broadcast_core::Profile::Server)
            .chunk_size,
    )
    .unwrap_or(usize::MAX)
}

/// One opening message, chunk-stream-framed by the connection's own writer.
fn encode_opening(client: &mut PushClient, message: &PublishMessage) -> std::io::Result<Vec<u8>> {
    client.encode_publish_message(message)
}

/// Every message the stage has ready, as wire bytes.
fn drain(muxer: &mut RtmpMuxStage) -> Vec<bytes::Bytes> {
    let mut messages = Vec::new();
    while let Some(output) = muxer.poll() {
        if let MuxOutput::Bytes(bytes) = output {
            messages.push(bytes);
        }
    }
    messages
}

/// The per-connection RTMP muxer, behind the push egress's
/// [`MediaMuxer`](crate::push::MediaMuxer): [`RtmpTransport::setup`] creates
/// the stage and announces its tracks there (that is also where the sequence
/// headers go out), so [`MediaMuxer::set_tracks`] has nothing left to announce
/// — the egress refuses a changed set once committed.
struct RtmpPushMux {
    interleave: InterleaveStage,
    stage: RtmpMuxStage,
    /// The tracks the stage carries; a dropped track's samples are skipped.
    carried: Vec<TrackId>,
}

impl RtmpPushMux {
    /// A muxer carrying `tracks`, behind the push decode-order interleave.
    fn new(tracks: &[TrackSpec]) -> Result<Self, RtmpProtocolError> {
        let mut stage = RtmpMuxStage::with_chunk_size(
            publish_chunk_size(),
            rtmp_runtime::chunk::ChunkLimits::for_profile(broadcast_core::Profile::Server),
        )
        .frames_only();
        let mut interleave = InterleaveStage::new(
            crate::defaults::push_interleave_limits(),
            InterleaveOrder::Arrival,
        );
        for spec in tracks {
            stage
                .feed(
                    MuxInput::Track(Box::new(spec.clone())),
                    StageTimestamp::ZERO,
                )
                .map_err(RtmpProtocolError::Mux)?;
            interleave
                .feed(
                    MuxInput::Track(Box::new(spec.clone())),
                    StageTimestamp::ZERO,
                )
                .map_err(RtmpProtocolError::Interleave)?;
        }
        while interleave.poll().is_some() {}
        Ok(Self {
            interleave,
            stage,
            carried: tracks.iter().map(|t| t.track_id).collect(),
        })
    }

    fn feed(&mut self, input: MuxInput) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        if let MuxInput::Sample { track, .. } = &input
            && !self.carried.contains(track)
        {
            return Ok(Vec::new());
        }
        self.interleave
            .feed(input, StageTimestamp::ZERO)
            .map_err(|e| SendMediaError::Mux(MuxError::Package(e)))?;
        crate::push::report_interleave_damage(&mut self.interleave);
        while let Some(ordered) = self.interleave.poll() {
            if matches!(ordered, MuxInput::Track(_)) {
                continue;
            }
            self.stage
                .feed(ordered, StageTimestamp::ZERO)
                .map_err(|e| SendMediaError::Mux(MuxError::Rtmp(e)))?;
        }
        Ok(drain(&mut self.stage))
    }
}

impl crate::push::MediaMuxer for RtmpPushMux {
    fn set_tracks(&mut self, _tracks: &[TrackSpec]) -> Result<(), SendMediaError> {
        Ok(())
    }

    /// Frame one sample as RTMP messages, all of them already
    /// chunk-stream-framed.
    fn encode_sample(
        &mut self,
        track: TrackId,
        sample: &transmux::ir::Sample,
    ) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        self.feed(MuxInput::Sample {
            track,
            sample: sample.clone(),
        })
    }

    fn drain_ready(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        Ok(drain(&mut self.stage))
    }

    fn finish(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        self.feed(MuxInput::Flush)
    }

    /// Rebase the muxer's one millisecond timeline at the break, exactly as
    /// [`RtmpMuxStage`] does for its own stage input.
    fn discontinuity(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        self.feed(MuxInput::Discontinuity { track: None })
    }
}

#[async_trait::async_trait]
impl PushTransport for RtmpTransport {
    type Config = RtmpTransportConfig;
    type Error = RtmpPushError;

    async fn connect(_url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        // The caller parsed the URL once; the (IPv6-bracketed) `tcUrl`, app
        // and stream key all come from that one target, so the connect and
        // publish commands can never disagree with the origin's routing.
        let target = config.target.clone();
        let stream_key = target.stream_key.clone();

        // Every IO the adapter performs is bounded (SP6.1, defect 4):
        // connect/handshake and each write by `config.timeouts` (audit run 7, W17).
        let connection = open(config).await?;
        let mut client = PushClient::from_stream(
            connection,
            rtmp_runtime::io::RtmpClientConfig::new(
                target,
                rtmp_runtime::client::RtmpClientConfig::for_profile(
                    broadcast_core::Profile::Server,
                )
                .with_enhanced(Some(transmux::flv_publisher_caps())),
                config.timeouts,
            ),
        );
        client
            .publish()
            .await
            .map_err(|e| RtmpPushError::Connect(e.into()))?;

        Ok(Self {
            client: Some(client),
            stream_key,
            muxer: None,
            dropped: Vec::new(),
        })
    }

    async fn send(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| RtmpPushError::Connect(RtmpConnectError::NotConnected))?;
        client
            .send_video(Timestamp::ZERO, data)
            .await
            .map_err(|e| RtmpPushError::from_io(e, &self.stream_key))
    }

    /// Writes `message` to the socket verbatim (issue #942) — unlike
    /// [`send`](Self::send) above, this does **not** call `send_video`:
    /// `message` is already a complete chunk-stream-framed RTMP message
    /// (produced by the connection muxer), so framing it again here would
    /// nest one RTMP message inside the body of another.
    async fn write_message(&mut self, message: &[u8]) -> Result<(), Self::Error> {
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| RtmpPushError::Connect(RtmpConnectError::NotConnected))?;
        client
            .write_frame(message.to_vec())
            .await
            .map_err(|e| RtmpPushError::from_io(e, &self.stream_key))
    }

    async fn service(&mut self) -> Self::Error {
        match self.client.as_mut() {
            Some(client) => RtmpPushError::from_io(client.service().await, &self.stream_key),
            None => std::future::pending().await,
        }
    }

    /// The codecs FLV carries: AVC and AAC, and the Enhanced RTMP FourCC
    /// codecs — see `transmux::flv_track_kind`.
    fn supports_codec(&self, config: &CodecConfig) -> bool {
        flv_track_kind(config).is_some()
    }

    fn cut_off_cancels_closing_command(&self) -> bool {
        true
    }

    /// Send `onMetaData` plus every track's sequence header once, before any
    /// frame data (issue #934) — a decoder cannot initialise without them.
    /// Tracks FLV cannot carry (`transmux::flv_track_kind`) are excluded. A
    /// codec or further track the server's `connect` `_result` did not offer
    /// is left out and recorded as a [`DroppedTrack`]
    /// ([`RtmpTransport::dropped_tracks`]); a server that states no
    /// capability is legacy only and gets the first AVC and AAC track. The
    /// push fails with [`RtmpProtocolError::NotOffered`] only when nothing is
    /// left to send.
    ///
    /// This is also where the connection's [`RtmpMuxStage`] is created and
    /// given its tracks: the stage frames every later message, so its chunk
    /// stream state (and the FLV tag order) continues across batches.
    async fn setup(&mut self, tracks: &[TrackSpec]) -> Result<(), Self::Error> {
        let mut candidates = Vec::new();
        for spec in tracks
            .iter()
            .filter(|t| flv_track_kind(&t.config).is_some())
        {
            let described = transmux::publish_tracks(std::slice::from_ref(spec))
                .map_err(|e| RtmpPushError::Protocol(RtmpProtocolError::Flv(e)))?;
            candidates.extend(described.into_iter().map(|track| (spec.clone(), track)));
        }
        if candidates.is_empty() {
            return Err(RtmpPushError::Protocol(RtmpProtocolError::NoCarriableTrack));
        }
        // The muxer numbers each media type's tracks legacy carriage first
        // (`transmux::publish_tracks`), so the selection sees them in that
        // order too.
        candidates.sort_by_key(|(_, track)| !track.is_legacy());
        let described: Vec<_> = candidates.iter().map(|(_, track)| track.clone()).collect();
        let selection = self
            .client
            .as_mut()
            .ok_or_else(|| RtmpPushError::Connect(RtmpConnectError::NotConnected))?
            .server_caps()
            .select_publish(&described);
        self.dropped = selection
            .dropped()
            .iter()
            .map(|(index, not_offered)| {
                DroppedTrack::new(candidates[*index].0.track_id, *not_offered)
            })
            .collect();
        for dropped in &self.dropped {
            tracing::warn!(
                track = dropped.track_id.value(),
                not_offered = %dropped.not_offered,
                "the RTMP server did not offer this track; it is left out of the push"
            );
        }
        if selection.kept().is_empty() {
            let first = self
                .dropped
                .first()
                .map(|d| d.not_offered)
                .ok_or(RtmpPushError::Protocol(RtmpProtocolError::NoCarriableTrack))?;
            return Err(RtmpPushError::Protocol(RtmpProtocolError::NotOffered(
                first,
            )));
        }
        let flv_tracks: Vec<TrackSpec> = selection
            .kept()
            .iter()
            .map(|index| candidates[*index].0.clone())
            .collect();
        let described: Vec<_> = selection
            .kept()
            .iter()
            .map(|index| candidates[*index].1.clone())
            .collect();
        // The publish client's own chunk streams carry the connection's
        // opening messages: `@setDataFrame`/`onMetaData` and the sequence
        // headers, with each video track's `colorInfo`, in the order
        // `rtmp_runtime::flv::publish_open_with_color` plans them
        // (the RTMP publisher's own sequence, RTMP 1.0 §7.1). The muxer then
        // writes only the frame messages, on its own chunk streams, so one
        // writer never inherits another's chunk-header state.
        let colors: Vec<_> = flv_tracks.iter().map(transmux::flv_color_info).collect();
        let plan = publish_open_with_color(&described, &colors)
            .map_err(|e| RtmpPushError::Protocol(RtmpProtocolError::Publish(e)))?;
        for message in plan {
            let bytes = {
                let client = self
                    .client
                    .as_mut()
                    .ok_or_else(|| RtmpPushError::Connect(RtmpConnectError::NotConnected))?;
                encode_opening(client, &message).map_err(RtmpPushError::Io)?
            };
            self.write_message(&bytes).await?;
        }

        self.muxer = Some(RtmpPushMux::new(&flv_tracks).map_err(RtmpPushError::Protocol)?);
        Ok(())
    }

    /// The connection's per-sample muxer, so the push egress feeds it one
    /// sample at a time instead of building a one-sample batch.
    fn media_muxer(&mut self) -> Option<&mut dyn crate::push::MediaMuxer> {
        self.muxer
            .as_mut()
            .map(|muxer| muxer as &mut dyn crate::push::MediaMuxer)
    }

    fn close(&mut self) {
        self.client = None;
        self.muxer = None;
    }

    /// Ends the publish before the socket closes: the session engine writes
    /// `FCUnpublish` then `deleteStream` (§7.2.2.3) through the connection,
    /// bounded by `limit` (the share of the close deadline that is left after
    /// the held tail was written), so the server learns the stream ended
    /// before the connection drops. A failed or timed-out closing command
    /// still closes the connection.
    async fn close_gracefully_within(
        &mut self,
        limit: std::time::Duration,
    ) -> Result<(), Self::Error> {
        let Some(client) = self.client.as_mut() else {
            return Ok(());
        };
        let closed = tokio::time::timeout(limit, client.close_publish()).await;
        self.close();
        match closed {
            Ok(closed) => closed.map_err(|e| RtmpPushError::from_io(e, &self.stream_key)),
            Err(_) => {
                tracing::warn!(
                    timeout = ?limit,
                    "RTMP push close timed out sending the closing commands"
                );
                Ok(())
            }
        }
    }
}

/// Errors from the RTMP push transport.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum RtmpPushError {
    /// Connection failed.
    #[error("RTMP connect failed: {0}")]
    Connect(#[from] RtmpConnectError),
    /// Protocol error.
    #[error("RTMP protocol error: {0}")]
    Protocol(#[from] RtmpProtocolError),
    /// I/O error.
    #[error("RTMP I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// The server ended the publish: an error status, an `_error` or a close.
    #[error("RTMP server ended the publish: {code}{}", description_suffix(.description))]
    #[non_exhaustive]
    Server {
        /// The status code, cleaned for a log line.
        code: String,
        /// The description, cleaned for a log line; may be empty.
        description: String,
    },
}

/// The longest server text kept for a log line, in characters.
const SERVER_TEXT_LOG_CAP: usize = 200;

fn description_suffix(description: &str) -> String {
    if description.is_empty() {
        String::new()
    } else {
        format!(" ({description})")
    }
}

/// `text` as one log-safe line: control characters removed, then the stream
/// key blanked (so that it cannot be hidden by splitting it), at most [`SERVER_TEXT_LOG_CAP`] characters.
fn clean_server_text(text: &str, stream_key: &str) -> String {
    let mut text: String = text.chars().filter(|c| !c.is_control()).collect();
    if !stream_key.is_empty() {
        text = text.replace(stream_key, "<redacted>");
    }
    text.chars().take(SERVER_TEXT_LOG_CAP).collect()
}

impl RtmpPushError {
    /// An I/O failure of the connection, as the server's own words when it
    /// carries them.
    fn from_io(error: std::io::Error, stream_key: &str) -> Self {
        match error
            .get_ref()
            .and_then(|source| source.downcast_ref::<rtmp_runtime::io::ServerStatus>())
        {
            Some(status) => Self::Server {
                code: clean_server_text(&status.code, stream_key),
                description: clean_server_text(&status.description, stream_key),
            },
            None => Self::Io(error),
        }
    }
}

/// Why an RTMP push could not connect.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum RtmpConnectError {
    /// The push URL could not be turned into an RTMP target.
    #[error("bad rtmp URL: {0}")]
    Url(#[from] rtmp_runtime::target::RtmpUrlError),
    /// The client has not connected (or was closed) when a send was attempted.
    #[error("not connected")]
    NotConnected,
    /// The connect or publish handshake failed.
    #[error(transparent)]
    Handshake(#[from] std::io::Error),
    /// An `rtmps://` target in a build without this crate's `tls` feature.
    #[error("rtmps needs multimux's `tls` feature, which this build does not have")]
    TlsNotBuilt,
    /// The CA file or the client certificate of an `rtmps://` target cannot
    /// be used.
    #[error("{0}")]
    TlsFiles(String),
    /// The TLS handshake of an `rtmps://` target failed, a certificate that
    /// is not trusted or is for another host included.
    #[error(transparent)]
    Tls(rtsp_runtime::Error),
}

/// Why an RTMP push failed at the protocol/encoding layer.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum RtmpProtocolError {
    /// No track of the batch has an FLV carriage.
    #[error("no track FLV can carry to publish over RTMP")]
    NoCarriableTrack,
    /// Building the FLV/onMetaData payload failed.
    #[error(transparent)]
    Flv(#[from] transmux::FlvError),
    /// Framing the FLV tags as RTMP messages failed.
    #[error(transparent)]
    Mux(#[from] transmux::RtmpFlvError),
    /// Announcing a track to the decode-order interleave failed.
    #[error(transparent)]
    Interleave(transmux::Error),
    /// Decoding the onMetaData body failed.
    #[error(transparent)]
    Amf(#[from] rtmp_runtime::RtmpError),
    /// Building the publish opening sequence (`@setDataFrame`/`onMetaData`
    /// and the AVC/AAC sequence headers) failed.
    #[error("publish opening sequence: {0}")]
    Publish(rtmp_runtime::RtmpError),
    /// Encoding a message failed.
    #[error(transparent)]
    Encode(#[from] std::io::Error),
    /// The server's `connect` `_result` offered none of the push's tracks:
    /// what it did not offer for the first (E-RTMP v2 "Enhancing
    /// NetConnection connect Command").
    #[error("the RTMP server did not offer it: {0}")]
    NotOffered(rtmp_runtime::ertmp::NotOffered),
}

/// test hook: the `tcUrl` the shared URL parser gives the transport.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn tc_url_for_test(url: &str) -> Result<String, String> {
    RtmpTarget::parse(url)
        .map(|target| target.tc_url().to_owned())
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod interleave_tests {
    use super::*;
    use crate::push::MediaMuxer;

    /// 90 kHz ticks in one 40 ms video frame.
    const FRAME_TICKS: i64 = 3_600;
    /// Video frames fed while the audio track stays silent.
    const FRAMES: i64 = 250;
    /// The most frames the push lead bound (1 s of 40 ms frames) may hold
    /// before the first message goes out, plus the frame that releases them.
    const LEAD_FRAMES: i64 = 26;

    /// The video and audio track specs of the committed `h264-aac.ts` capture.
    fn fixture_specs() -> (TrackSpec, TrackSpec) {
        let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"))
            .expect("demux h264-aac.ts");
        let pick = |video: bool| {
            media
                .tracks
                .iter()
                .find(|t| t.spec.config.is_video() == video)
                .expect("a track")
                .spec
                .clone()
        };
        (pick(true), pick(false))
    }

    /// An RTMP push whose audio track never sends starts writing video within
    /// the push lead bound, not the interleave's whole sample limit, and the
    /// track given up on is counted in the push interleave damage metric.
    #[test]
    fn a_silent_rtmp_track_delays_output_by_at_most_the_lead() {
        const METRIC: &str = "multimux_push_interleave_damage_total";
        let counter = || {
            crate::prometheus::install()
                .render()
                .lines()
                .find(|line| line.starts_with(METRIC))
                .and_then(|line| line.rsplit(' ').next())
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        let before = counter();
        let (video, audio) = fixture_specs();
        let mut mux = RtmpPushMux::new(&[video.clone(), audio]).expect("muxer");
        let first_output = (0..FRAMES).find(|frame| {
            let ticks = frame * FRAME_TICKS * i64::from(video.timescale.get()) / 90_000;
            let sample = transmux::ir::Sample::new(
                vec![0, 0, 0, 2, 0x65, 0xAA],
                Some(ticks),
                Some(ticks),
                u32::try_from(FRAME_TICKS).ok(),
                true,
            )
            .expect("valid timing");
            let mut out = mux.encode_sample(video.track_id, &sample).expect("encode");
            out.extend(mux.drain_ready().expect("drain"));
            !out.is_empty()
        });
        assert!(
            first_output.is_some_and(|frame| frame <= LEAD_FRAMES),
            "the first RTMP message went out at frame {first_output:?}"
        );
        assert!(
            counter() >= before + 1.0,
            "the silent RTMP track given up on is counted"
        );
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    /// On Linux the push's socket caps the unsent bytes its kernel keeps
    /// (`TCP_NOTSENT_LOWAT`), the origin's bound: a peer that stopped
    /// reading fails the push's write bound instead of waiting for the
    /// megabytes the kernel's autotuning took (tcp(7), `tcp_wmem`).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[tokio::test]
    async fn the_push_socket_caps_its_unsent_bytes_on_linux() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let _server = tokio::spawn(async move {
            if let Ok((_sock, _)) = listener.accept().await {
                std::future::pending::<()>().await;
            }
        });
        let url = format!("rtmp://{addr}/live/key");
        let target = RtmpTarget::parse(&url).expect("target");
        let config = RtmpTransportConfig::new(target, crate::source::default_timeouts());
        let stream = dial(&config).await.expect("socket");
        let lowat = socket2::SockRef::from(&stream)
            .tcp_notsent_lowat()
            .expect("TCP_NOTSENT_LOWAT");
        assert_eq!(
            lowat,
            crate::origin::write_stall::MAX_UNSENT_BYTES,
            "the push socket's TCP_NOTSENT_LOWAT must be the origin's bound"
        );
    }

    /// Audit run 7, W17: a server that accepts the TCP connection but never
    /// replies to the RTMP handshake must fail the connect within the
    /// configured bound, not wedge forever. A real loopback listener accepts
    /// and then reads and discards without ever writing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connect_times_out_against_a_black_hole_peer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind black-hole listener");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                // Accept, then never respond — read and discard forever.
                let mut buf = [0u8; 4096];
                while matches!(sock.read(&mut buf).await, Ok(n) if n > 0) {}
            }
        });

        let url = format!("rtmp://{addr}/live/test");
        let cfg = RtmpTransportConfig::new(
            RtmpTarget::parse(&url).expect("a valid test target"),
            crate::source::default_timeouts()
                .with_connect(std::time::Duration::from_millis(200))
                .with_handshake(std::time::Duration::from_millis(200)),
        );
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            RtmpTransport::connect(&url, &cfg),
        )
        .await
        .expect("connect must return, not hang");
        server.abort();
        let err = result.expect_err("black-hole handshake must fail");
        assert!(
            matches!(&err, RtmpPushError::Connect(RtmpConnectError::Handshake(_))),
            "the failure must be the connect timeout: {err:?}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "the connect bound must fire promptly, took {:?}",
            started.elapsed()
        );
    }

    fn avc_config() -> CodecConfig {
        CodecConfig::Avc {
            config: isobmff::AVCConfigurationBox::new(isobmff::AVCDecoderConfigurationRecord {
                configuration_version: 1,
                profile_indication: 0x42,
                profile_compatibility: 0,
                level_indication: 0x1f,
                length_size_minus_one: 3,
                sps: Vec::new(),
                pps: Vec::new(),
                chroma_format: None,
                bit_depth_luma_minus8: None,
                bit_depth_chroma_minus8: None,
                sps_ext: Vec::new(),
            }),
            width: 0,
            height: 0,
        }
    }

    fn opaque_config() -> CodecConfig {
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: Vec::new(),
                carriage: transmux::ir::DataCarriage::Pes,
            },
        }
    }

    /// `PushTransport::supports_codec` (issue #942) must delegate to the
    /// real `transmux::flv_track_kind` — the one place `push::egress::
    /// PushTransportEgress::negotiate`/`renegotiate` decide whether a track
    /// is carriable at all, replacing the transport's own former ad-hoc
    /// check. Exercised against the real `RtmpTransport`, not a test
    /// double, since this is the exact call `drive_push` makes in
    /// production.
    ///
    /// MUTATION-CHECKED: changing this override's body to `true` (always
    /// carriable) makes both assertions fail identically — `supports_codec`
    /// would then never refuse the opaque config, which is exactly what
    /// would have let a `Data`-carried private stream silently reach
    /// `negotiate` as "carriable" and later fail deep inside the muxer's FLV
    /// framing instead of being refused truthfully at negotiation time.
    /// Reverted after confirming the failure.
    #[test]
    fn a_stream_key_split_by_control_characters_is_still_blanked() {
        let text = clean_server_text("no such stream s3c\u{7}re\nt-key", "s3cret-key");
        assert_eq!(text, "no such stream <redacted>");
    }

    #[test]
    fn supports_codec_matches_flv_track_kind() {
        let transport = RtmpTransport {
            client: None,
            stream_key: String::new(),
            muxer: None,
            dropped: Vec::new(),
        };
        assert!(
            transport.supports_codec(&avc_config()),
            "AVC must be RTMP-carriable"
        );
        assert!(
            !transport.supports_codec(&opaque_config()),
            "opaque PES data must not be RTMP-carriable"
        );
    }

    /// The `Debug` body names the type and its connection state.
    #[test]
    fn transport_debug_reports_the_connection_state() {
        let transport = RtmpTransport {
            client: None,
            stream_key: String::new(),
            muxer: None,
            dropped: Vec::new(),
        };
        let shown = format!("{transport:?}");
        assert!(shown.contains("RtmpTransport"), "{shown}");
        assert!(shown.contains("connected: false"), "{shown}");
    }
}

#[cfg(all(test, not(feature = "tls")))]
mod without_tls {
    use super::*;

    const URL: &str = "rtmps://operator:s3cret@127.0.0.1:1/live/key";

    #[test]
    fn an_rtmps_target_is_refused_when_the_configuration_is_read() {
        let config: crate::config::Config = serde_json::from_value(serde_json::json!({
            "routes": [{
                "name": "cam",
                "input": {"type": "ts_udp", "addr": "127.0.0.1:1"},
                "outputs": [{"rtmp_push": {"url": URL}}],
            }],
        }))
        .expect("the configuration parses");
        let error = config
            .validate()
            .expect_err("no TLS in this build")
            .to_string();
        assert!(error.contains("`tls` feature"), "{error}");
        assert!(!error.contains("s3cret"), "{error}");
    }

    #[tokio::test]
    async fn an_rtmps_target_is_never_dialled() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("rtmps://{}/live/key", listener.local_addr().unwrap());
        let config = RtmpTransportConfig::new(
            RtmpTarget::parse(&url).expect("target"),
            crate::source::default_timeouts(),
        );
        assert!(matches!(
            RtmpTransport::connect(&url, &config).await,
            Err(RtmpPushError::Connect(RtmpConnectError::TlsNotBuilt))
        ));
        let dialled =
            tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept()).await;
        assert!(dialled.is_err(), "nothing may be dialled");
    }
}
