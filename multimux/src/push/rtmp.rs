//! RTMP push transport — client publish to a remote RTMP server.
//!
//! Adobe RTMP 1.0 §7.2 (NetConnection/NetStream commands). RTMP Audio (type
//! 8) / Video (type 9) messages carry FLV `AudioTagHeader`+`AACAUDIODATA` /
//! `VideoTagHeader`+`AVCVIDEOPACKET` bodies (Adobe FLV v10.1 Annex E
//! §E.4.2/§E.4.3) — **not** MPEG-2 TS (issue #934: the pre-fix defect muxed
//! every push output, RTMP included, to MPEG-2 TS and shipped those TS bytes
//! as a video message, which no RTMP server can decode). `PushTransport::setup`
//! sends `onMetaData` plus the AVC/AAC sequence headers (`avcC`/ASC) once, then
//! the connection's `RtmpMuxStage` frames every later sample as FLV-framed
//! payloads (`transmux::flv_frame_payloads`) dispatched through
//! `send_video`/`send_audio` — see `transmux::flv` for the tag-body layout this
//! reuses.

use core::num::NonZeroUsize;

use crate::push::{MuxError, PushTransport, SendMediaError};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant as StageTimestamp, Stage};
use rtmp_runtime::flv::{PublishMessage, publish_open};
use rtmp_runtime::ids::Timestamp;
use rtmp_runtime::target::RtmpTarget;
use tokio::net::TcpStream;
use transmux::CodecConfig;
use transmux::RtmpMuxStage;
use transmux::flv_track_kind;
#[cfg(test)]
use transmux::ir::DataIdentity;
use transmux::ir::TrackSpec;
use transmux::mux_stage::{
    InterleaveLimits, InterleaveOrder, InterleaveStage, MuxInput, MuxOutput,
};

/// Per-connection configuration for the RTMP push transport.
#[derive(Clone)]
#[non_exhaustive]
pub struct RtmpTransportConfig {
    /// RTMP `app` name.
    pub app: String,
    /// Publishing name (stream key).
    pub stream_key: String,
    /// Bounds on every awaited IO the push performs (SP6.1, defect 4; audit run
    /// 7, W17): the connect and handshake, and each outbound write. A test, or
    /// an operator with an unusually slow peer, overrides them here.
    pub timeouts: broadcast_net::timeouts::Timeouts,
}

/// Manual `Debug`: the stream key is a publish secret and never renders
/// (issue #1142).
impl std::fmt::Debug for RtmpTransportConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtmpTransportConfig")
            .field("app", &self.app)
            .field("stream_key", &"<redacted>")
            .field("timeouts", &self.timeouts)
            .finish()
    }
}

impl Default for RtmpTransportConfig {
    fn default() -> Self {
        Self {
            app: "live".to_string(),
            stream_key: String::new(),
            timeouts: crate::source::default_timeouts(),
        }
    }
}

impl RtmpTransportConfig {
    /// Set the RTMP `app` name.
    #[must_use]
    pub fn with_app(mut self, app: String) -> Self {
        self.app = app;
        self
    }

    /// Set the publishing name (stream key).
    #[must_use]
    pub fn with_stream_key(mut self, stream_key: String) -> Self {
        self.stream_key = stream_key;
        self
    }

    /// Set the IO timeouts (SP6.1).
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: broadcast_net::timeouts::Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }
}

/// The RTMP push transport: the rtmp-runtime async client adapter (SP6.1).
pub struct RtmpTransport {
    client: Option<rtmp_runtime::io::AsyncRtmpClient<TcpStream>>,
    /// The connection's sample muxer: FLV tag framing, the RTMP chunk stream
    /// and the tag order all live here, so they continue across samples.
    muxer: Option<RtmpPushMux>,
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
    usize::try_from(crate::client_defaults::RTMP_CHUNK_SIZE).unwrap_or(usize::MAX)
}

/// One opening message, chunk-stream-framed by the connection's own writer.
fn encode_opening(
    client: &mut rtmp_runtime::io::AsyncRtmpClient<TcpStream>,
    message: &PublishMessage,
) -> std::io::Result<Vec<u8>> {
    client.encode_publish_message(message)
}

/// Most samples the push interleave holds before it releases out of order.
const PUSH_INTERLEAVE_MAX_SAMPLES: usize = 512;
/// Most sample bytes the push interleave holds before it releases out of
/// order.
const PUSH_INTERLEAVE_MAX_BYTES: usize = 16 * 1024 * 1024;

const PUSH_INTERLEAVE_LIMITS: InterleaveLimits = InterleaveLimits {
    max_held_samples: match NonZeroUsize::new(PUSH_INTERLEAVE_MAX_SAMPLES) {
        Some(limit) => limit,
        None => NonZeroUsize::MIN,
    },
    max_held_bytes: match NonZeroUsize::new(PUSH_INTERLEAVE_MAX_BYTES) {
        Some(limit) => limit,
        None => NonZeroUsize::MIN,
    },
};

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
}

impl RtmpPushMux {
    fn feed(&mut self, input: MuxInput) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        self.interleave
            .feed(input, StageTimestamp::ZERO)
            .map_err(|e| SendMediaError::Mux(MuxError::Package(e)))?;
        if let Some(damage) = self.interleave.take_damage() {
            tracing::warn!(
                what = damage.what(),
                releases = self.interleave.degraded_releases(),
                "RTMP push interleave reached its limit"
            );
        }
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

    fn flush(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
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

    async fn connect(url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        // Host, port and the (IPv6-bracketed) `tcUrl` come from `RtmpTarget`,
        // which builds tcUrl through the `url` crate — the hand-rolled
        // `format!("rtmp://{host}:{port}/{app}")` produced
        // `rtmp://::1:1935/live` for an IPv6 address (defect 8). The `app`/
        // `stream_key` come from the config, not the URL path.
        let target = RtmpTarget::from_parts(url, &config.app, &config.stream_key)
            .map_err(|e| RtmpPushError::Connect(e.into()))?;

        // Every IO the adapter performs is bounded (SP6.1, defect 4):
        // connect/handshake and each write by `config.timeouts` (audit run 7, W17).
        let mut client =
            rtmp_runtime::io::AsyncRtmpClient::connect(rtmp_runtime::io::RtmpClientConfig::new(
                target,
                crate::client_defaults::rtmp_client_session_config(),
                config.timeouts,
            ))
            .await
            .map_err(|e| RtmpPushError::Connect(e.into()))?;
        client
            .publish()
            .await
            .map_err(|e| RtmpPushError::Connect(e.into()))?;

        Ok(Self {
            client: Some(client),
            muxer: None,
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
            .map_err(RtmpPushError::Io)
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
            .map_err(RtmpPushError::Io)
    }

    /// FLV's mainstream is AVC video + AAC audio only (issue #942) — see
    /// `transmux::flv_track_kind`.
    fn supports_codec(&self, config: &CodecConfig) -> bool {
        flv_track_kind(config).is_some()
    }

    /// Send `onMetaData` plus the AVC/AAC sequence headers (`avcC`/ASC) once,
    /// before any frame data (issue #934) — a decoder cannot initialise
    /// without them. Tracks this transport cannot carry over RTMP (anything
    /// but AVC/AAC — see `transmux::flv_track_kind`) are excluded here.
    ///
    /// This is also where the connection's [`RtmpMuxStage`] is created and
    /// given its tracks: the stage frames every later message, so its chunk
    /// stream state (and the FLV tag order) continues across batches.
    async fn setup(&mut self, tracks: &[TrackSpec]) -> Result<(), Self::Error> {
        let flv_tracks: Vec<TrackSpec> = tracks
            .iter()
            .filter(|t| flv_track_kind(&t.config).is_some())
            .cloned()
            .collect();
        if flv_tracks.is_empty() {
            return Err(RtmpPushError::Protocol(RtmpProtocolError::NoCarriableTrack));
        }
        // The publish client's own chunk streams carry the connection's
        // opening messages: `@setDataFrame`/`onMetaData` and the AVC/AAC
        // sequence headers, in the order `rtmp_runtime::flv::publish_open`
        // plans them (the RTMP publisher's own sequence, RTMP 1.0 §7.1). The
        // muxer then writes only the frame messages, on its own chunk streams,
        // so one writer never inherits another's chunk-header state.
        let plan = publish_open(
            &transmux::publish_tracks(&flv_tracks)
                .map_err(|e| RtmpPushError::Protocol(RtmpProtocolError::Flv(e)))?,
        )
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

        let mut muxer = RtmpMuxStage::with_chunk_size(
            publish_chunk_size(),
            crate::client_defaults::RTMP_CHUNK_LIMITS,
        )
        .frames_only();
        let mut interleave = InterleaveStage::new(PUSH_INTERLEAVE_LIMITS, InterleaveOrder::Arrival);
        for spec in &flv_tracks {
            muxer
                .feed(
                    MuxInput::Track(Box::new(spec.clone())),
                    StageTimestamp::ZERO,
                )
                .map_err(|e| RtmpPushError::Protocol(RtmpProtocolError::Mux(e)))?;
            interleave
                .feed(
                    MuxInput::Track(Box::new(spec.clone())),
                    StageTimestamp::ZERO,
                )
                .map_err(|e| RtmpPushError::Protocol(RtmpProtocolError::Interleave(e)))?;
        }
        while interleave.poll().is_some() {}
        self.muxer = Some(RtmpPushMux {
            interleave,
            stage: muxer,
        });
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
}

/// Why an RTMP push failed at the protocol/encoding layer.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum RtmpProtocolError {
    /// No track of the batch can be published over RTMP (not AVC/AAC).
    #[error("no AVC video or AAC audio track to publish over RTMP")]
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
}

/// `test-seams` hook: build the `tcUrl` through [`RtmpTarget::from_parts`] —
/// the real path the connect uses (production takes `app`/`stream_key` from
/// config and only the host/port from the URL) — so the test exercises the
/// same constructor. The `app` is the URL's first path segment and the stream
/// key the rest.
#[cfg(feature = "test-seams")]
#[doc(hidden)]
pub fn tc_url_for_test(url: &str) -> Result<String, String> {
    let parsed = url::Url::parse(url).map_err(|e| e.to_string())?;
    let mut segs = parsed
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()))
        .into_iter()
        .flatten();
    let app = segs.next().unwrap_or("").to_string();
    let stream_key = segs.collect::<Vec<_>>().join("/");
    RtmpTarget::from_parts(url, &app, &stream_key)
        .map(|t| t.tc_url().to_owned())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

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

        let cfg = RtmpTransportConfig {
            app: "live".to_string(),
            stream_key: "test".to_string(),
            timeouts: crate::source::default_timeouts()
                .with_connect(std::time::Duration::from_millis(200))
                .with_handshake(std::time::Duration::from_millis(200)),
        };
        let url = format!("rtmp://{addr}/live/test");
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
    fn supports_codec_matches_flv_track_kind() {
        let transport = RtmpTransport {
            client: None,
            muxer: None,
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
            muxer: None,
        };
        let shown = format!("{transport:?}");
        assert!(shown.contains("RtmpTransport"), "{shown}");
        assert!(shown.contains("connected: false"), "{shown}");
    }
}
