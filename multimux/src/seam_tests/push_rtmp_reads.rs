//! Issue #5227 item 2: the RTMP push reads its connection. A scripted RTMP
//! server on loopback pings, asks for acknowledgements, reports errors and
//! closes; the push must answer, notice and reconnect.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::config::PushFormat;
use crate::push::{PushTransport, RtmpPushError, RtmpTransport, RtmpTransportConfig, drive_push};
use crate::support::shared_it::nz;
use broadcast_net::backoff::ReconnectPolicy;
use media_plane::trunk::{RetentionClass, Trunk};
use rtmp_runtime::amf0::{Amf0Value, Command};
use rtmp_runtime::chunk::{ChunkAssembler, ChunkWriter, Message};
use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use rtmp_runtime::message::{MessageTypeId, ProtocolControl, UserControl};
use rtmp_runtime::server::{ServerEvent, ServerSession};
use rtmp_runtime::target::RtmpTarget;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

const GUARD: Duration = Duration::from_secs(20);
const HANDSHAKE_PREFIX: usize = 1 + 2 * rtmp_runtime::handshake::HANDSHAKE_PACKET_LEN;
const PING_VALUE: u32 = 0xA5B6_C7D8;
const COMMAND_CSID: u32 = 3;
const MEDIA_CSID: u32 = 6;
const MEDIA_STREAM: u32 = 1;
const READ_SLICE: Duration = Duration::from_millis(10);
const VIDEO_MESSAGE: [u8; 6] = [0x17, 0x01, 0, 0, 0, 0xAA];

#[derive(Clone, Copy, Default)]
pub(super) struct Script {
    ping_every: Option<Duration>,
    drop_unanswered_after: Option<Duration>,
    window_ack: Option<u32>,
    window_ack_flood: usize,
    error_after: Option<Duration>,
    error_on_first_connection_only: bool,
    close_after: Option<Duration>,
    chunk_size: Option<u32>,
    answer_every_read_with: usize,
}

#[cfg(all(feature = "tls", feature = "whip", feature = "whep"))]
impl Script {
    pub(super) fn pinging(every: Duration) -> Self {
        Self {
            ping_every: Some(every),
            ..Self::default()
        }
    }
}

#[derive(Default)]
pub(super) struct Stats {
    connections: AtomicUsize,
    pings: AtomicUsize,
    pub(super) pongs: AtomicUsize,
    acks: AtomicUsize,
    dropped_silent: AtomicUsize,
    answered_bytes: AtomicUsize,
    pub(super) media_bytes: AtomicUsize,
    flooded: AtomicBool,
}

fn message(csid: u32, ty: MessageTypeId, stream: u32, payload: Vec<u8>) -> Message {
    Message {
        chunk_stream_id: ChunkStreamId::new(csid),
        timestamp: Timestamp::ZERO,
        message_type_id: ty,
        message_stream_id: MessageStreamId::new(stream),
        payload,
    }
}

fn status_error(code: &str, description: &str) -> Message {
    let command = Command {
        name: "onStatus".to_owned(),
        transaction_id: 0.0,
        arguments: vec![
            Amf0Value::Null,
            Amf0Value::Object(vec![
                ("level".to_owned(), Amf0Value::String("error".to_owned())),
                ("code".to_owned(), Amf0Value::String(code.to_owned())),
                (
                    "description".to_owned(),
                    Amf0Value::String(description.to_owned()),
                ),
            ]),
        ],
    };
    message(
        COMMAND_CSID,
        MessageTypeId::CommandAmf0,
        MEDIA_STREAM,
        command.to_body().expect("status body"),
    )
}

struct Tap {
    assembler: ChunkAssembler,
    skipped: usize,
}

impl Tap {
    fn new() -> Self {
        Self {
            assembler: ChunkAssembler::new(rtmp_runtime::chunk::ChunkLimits::for_profile(
                broadcast_core::Profile::Server,
            )),
            skipped: 0,
        }
    }

    fn feed(&mut self, stats: &Stats, mut bytes: &[u8]) {
        if self.skipped < HANDSHAKE_PREFIX {
            let skip = (HANDSHAKE_PREFIX - self.skipped).min(bytes.len());
            self.skipped += skip;
            bytes = &bytes[skip..];
        }
        self.assembler.feed(bytes);
        while let Ok(Some(msg)) = self.assembler.next_message() {
            match ProtocolControl::from_message(&msg) {
                Ok(Some(ProtocolControl::SetChunkSize(size))) => {
                    self.assembler.adopt_peer_chunk_size(size).expect("size");
                }
                Ok(Some(ProtocolControl::Acknowledgement(_))) => {
                    stats.acks.fetch_add(1, Ordering::SeqCst);
                }
                _ => {}
            }
            if msg.message_type_id == MessageTypeId::UserControl
                && msg.payload.len() == 6
                && msg.payload[..2] == [0, 7]
                && msg.payload[2..] == PING_VALUE.to_be_bytes()
            {
                stats.pongs.fetch_add(1, Ordering::SeqCst);
            }
            if matches!(
                msg.message_type_id,
                MessageTypeId::Audio | MessageTypeId::Video
            ) {
                stats
                    .media_bytes
                    .fetch_add(msg.payload.len(), Ordering::SeqCst);
            }
        }
    }
}

fn spawn_peer(listener: TcpListener, script: Script, stats: Arc<Stats>) {
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let index = stats.connections.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(serve_connection(sock, script, Arc::clone(&stats), index));
        }
    });
}

pub(super) async fn serve_connection(
    mut sock: impl AsyncRead + AsyncWrite + Unpin,
    script: Script,
    stats: Arc<Stats>,
    index: usize,
) {
    let mut session = ServerSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
        broadcast_core::Profile::Server,
    ));
    let mut tap = Tap::new();
    let mut writer = ChunkWriter::new();
    writer.set_chunk_size(
        rtmp_runtime::ChunkSize::new(
            rtmp_runtime::server::RtmpServerConfig::for_profile(broadcast_core::Profile::Server)
                .chunk_size,
        )
        .expect("chunk size"),
    );
    let mut buf = vec![0u8; 65536];
    let mut published_at: Option<Instant> = None;
    let mut next_ping = Instant::now();
    let mut unanswered: Option<Instant> = None;
    let mut sent_pings = 0usize;
    let mut sent_error = false;
    let mut sent_window = false;
    loop {
        if let Some(started) = published_at {
            let now = Instant::now();
            if let Some(every) = script.ping_every
                && now >= next_ping
            {
                next_ping = now + every;
                let ping = UserControl::PingRequest(PING_VALUE)
                    .to_message()
                    .expect("ping");
                if sock
                    .write_all(&writer.write(&ping).expect("frame"))
                    .await
                    .is_err()
                {
                    return;
                }
                sent_pings += 1;
                stats.pings.fetch_add(1, Ordering::SeqCst);
                unanswered.get_or_insert(now);
            }
            if script
                .drop_unanswered_after
                .is_some_and(|limit| unanswered.is_some_and(|t| t.elapsed() > limit))
            {
                stats.dropped_silent.fetch_add(1, Ordering::SeqCst);
                return;
            }
            if script.close_after.is_some_and(|d| started.elapsed() >= d) {
                return;
            }
            if let Some(after) = script.error_after
                && !sent_error
                && started.elapsed() >= after
                && (!script.error_on_first_connection_only || index == 0)
            {
                sent_error = true;
                let status = status_error(
                    "NetStream.Publish.BadName",
                    &format!("stream key SECRETKEY in use \u{1b}[31m{}", "x".repeat(1000)),
                );
                if sock
                    .write_all(&writer.write(&status).expect("frame"))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
        if let (Some(started), Some(window)) = (published_at, script.window_ack)
            && !sent_window
            && started.elapsed() >= Duration::from_millis(200)
        {
            sent_window = true;
            let mut opening = Vec::new();
            opening.extend(
                writer
                    .write(&ProtocolControl::WindowAckSize(window).to_message())
                    .expect("frame"),
            );
            let pad = message(
                MEDIA_CSID,
                MessageTypeId::Audio,
                MEDIA_STREAM,
                vec![0xAF; script.window_ack_flood],
            );
            opening.extend(writer.write(&pad).expect("frame"));
            stats.flooded.store(true, Ordering::SeqCst);
            if sock.write_all(&opening).await.is_err() {
                return;
            }
        }
        let n = match tokio::time::timeout(READ_SLICE, sock.read(&mut buf)).await {
            Err(_) => continue,
            Ok(Ok(n)) if n > 0 => n,
            _ => return,
        };
        tap.feed(&stats, &buf[..n]);
        if sent_pings > 0 && stats.pongs.load(Ordering::SeqCst) > 0 {
            unanswered = None;
        }
        if unanswered.is_some()
            && stats.pongs.load(Ordering::SeqCst) >= sent_pings
            && sent_pings > 0
        {
            unanswered = None;
        }
        let Ok((out, events)) = session.handle_data(&buf[..n]) else {
            return;
        };
        if !out.is_empty() && sock.write_all(&out).await.is_err() {
            return;
        }
        if script.answer_every_read_with > 0 && published_at.is_some() {
            let blob = message(
                MEDIA_CSID,
                MessageTypeId::Audio,
                MEDIA_STREAM,
                vec![0xAF; script.answer_every_read_with],
            );
            let framed = writer.write(&blob).expect("frame");
            if sock.write_all(&framed).await.is_err() {
                return;
            }
            stats
                .answered_bytes
                .fetch_add(framed.len(), Ordering::SeqCst);
        }
        if published_at.is_none()
            && events
                .iter()
                .any(|e| matches!(e, ServerEvent::Publish { .. }))
        {
            published_at = Some(Instant::now());
            next_ping = Instant::now() + script.ping_every.unwrap_or_default();
            let mut opening = Vec::new();
            if let Some(size) = script.chunk_size {
                let size = rtmp_runtime::ChunkSize::new(size).expect("chunk size");
                opening.extend(
                    writer
                        .write(&ProtocolControl::SetChunkSize(size).to_message())
                        .expect("frame"),
                );
                writer.set_chunk_size(size);
            }
            if !opening.is_empty() && sock.write_all(&opening).await.is_err() {
                return;
            }
        }
    }
}

async fn bind() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!(
        "rtmp://{}/live/SECRETKEY",
        listener.local_addr().expect("addr")
    );
    (listener, url)
}

fn config(url: &str, write: Duration) -> RtmpTransportConfig {
    RtmpTransportConfig::new(
        RtmpTarget::parse(url).expect("target"),
        crate::source::default_timeouts().with_write(write),
    )
}

async fn connect(url: &str, write: Duration) -> RtmpTransport {
    tokio::time::timeout(GUARD, RtmpTransport::connect(url, &config(url, write)))
        .await
        .expect("connect must not hang")
        .expect("connect")
}

const PING_EVERY: Duration = Duration::from_millis(80);
/// Answers a test waits for: a client that answers only once, or late in a batch, is not enough.
const ANSWERS: usize = 10;

fn ping_counts(stats: &Stats) -> String {
    format!(
        "{} pings, {} answers",
        stats.pings.load(Ordering::SeqCst),
        stats.pongs.load(Ordering::SeqCst)
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ping_is_answered_while_media_is_sent() {
    let (listener, url) = bind().await;
    let stats = Arc::new(Stats::default());
    spawn_peer(
        listener,
        Script {
            ping_every: Some(PING_EVERY),
            ..Script::default()
        },
        Arc::clone(&stats),
    );
    let mut transport = connect(&url, Duration::from_secs(5)).await;
    let answered = tokio::time::timeout(GUARD, async {
        while stats.pongs.load(Ordering::SeqCst) < ANSWERS {
            transport.send(&VIDEO_MESSAGE).await.expect("send");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(answered.is_ok(), "{}", ping_counts(&stats));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ping_is_answered_while_the_source_is_silent_and_a_strict_server_keeps_one_connection() {
    let (listener, url) = bind().await;
    let stats = Arc::new(Stats::default());
    spawn_peer(
        listener,
        Script {
            ping_every: Some(PING_EVERY),
            drop_unanswered_after: Some(Duration::from_millis(300)),
            ..Script::default()
        },
        Arc::clone(&stats),
    );
    let mut transport = connect(&url, Duration::from_secs(5)).await;
    let answered = async {
        while stats.pongs.load(Ordering::SeqCst) < ANSWERS {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        ended = transport.service() => panic!("a healthy connection ended: {ended:?}"),
        answered = tokio::time::timeout(GUARD, answered) => {
            assert!(answered.is_ok(), "{}", ping_counts(&stats));
        }
    }
    assert_eq!(stats.dropped_silent.load(Ordering::SeqCst), 0);
    assert_eq!(stats.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_status_ends_an_idle_connection_at_once_with_the_servers_code() {
    let (listener, url) = bind().await;
    spawn_peer(
        listener,
        Script {
            error_after: Some(Duration::from_millis(100)),
            ..Script::default()
        },
        Arc::new(Stats::default()),
    );
    let mut transport = connect(&url, Duration::from_secs(5)).await;
    let started = Instant::now();
    let error = tokio::time::timeout(Duration::from_secs(2), transport.service())
        .await
        .expect("the error status must end the idle connection");
    assert!(started.elapsed() < Duration::from_secs(1));
    let RtmpPushError::Server { code, description } = &error else {
        panic!("not the server's status: {error:?}");
    };
    assert_eq!(code, "NetStream.Publish.BadName");
    assert!(!description.contains("SECRETKEY"), "{description}");
    assert!(
        !description.chars().any(char::is_control),
        "{description:?}"
    );
    assert!(description.chars().count() <= 200, "{}", description.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_status_fails_a_send_in_progress() {
    let (listener, url) = bind().await;
    spawn_peer(
        listener,
        Script {
            error_after: Some(Duration::from_millis(100)),
            ..Script::default()
        },
        Arc::new(Stats::default()),
    );
    let mut transport = connect(&url, Duration::from_secs(5)).await;
    let started = Instant::now();
    let error = loop {
        match transport.send(&VIDEO_MESSAGE).await {
            Ok(()) => tokio::time::sleep(Duration::from_millis(5)).await,
            Err(error) => break error,
        }
        assert!(started.elapsed() < Duration::from_secs(2), "never noticed");
    };
    assert!(
        matches!(&error, RtmpPushError::Server { code, .. } if code == "NetStream.Publish.BadName"),
        "{error:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_by_the_server_ends_an_idle_connection_at_once() {
    let (listener, url) = bind().await;
    spawn_peer(
        listener,
        Script {
            close_after: Some(Duration::from_millis(100)),
            ..Script::default()
        },
        Arc::new(Stats::default()),
    );
    let mut transport = connect(&url, Duration::from_secs(5)).await;
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(2), transport.service())
        .await
        .expect("the close must end the idle connection");
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_server_expecting_an_acknowledgement_gets_it_and_chunk_size_changes_are_taken() {
    const WINDOW: u32 = 4096;
    const FLOOD: usize = 20_000;
    let (listener, url) = bind().await;
    let stats = Arc::new(Stats::default());
    spawn_peer(
        listener,
        Script {
            window_ack: Some(WINDOW),
            window_ack_flood: FLOOD,
            chunk_size: Some(512),
            ..Script::default()
        },
        Arc::clone(&stats),
    );
    let mut transport = connect(&url, Duration::from_secs(5)).await;
    let ended = tokio::time::timeout(Duration::from_millis(1000), transport.service()).await;
    assert!(ended.is_err(), "a healthy connection ended: {ended:?}");
    assert!(stats.acks.load(Ordering::SeqCst) >= 1, "no acknowledgement");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_answers_every_read_with_much_data_does_not_stop_a_sender() {
    const MESSAGE: usize = 64 * 1024;
    const MESSAGES: usize = 200;
    let (listener, url) = bind().await;
    let stats = Arc::new(Stats::default());
    spawn_peer(
        listener,
        Script {
            answer_every_read_with: MESSAGE,
            ..Script::default()
        },
        Arc::clone(&stats),
    );
    let mut transport = connect(&url, Duration::from_secs(3)).await;
    let video = vec![0x17; MESSAGE];
    let sent = tokio::time::timeout(Duration::from_secs(15), async {
        for _ in 0..MESSAGES {
            transport.send(&video).await?;
        }
        Ok::<(), RtmpPushError>(())
    })
    .await
    .expect("both directions full must not hang");
    sent.expect("both directions full must not fail the send");
    assert!(stats.answered_bytes.load(Ordering::SeqCst) > MESSAGES * MESSAGE / 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_silent_server_does_not_stop_the_other_direction() {
    let (listener, url) = bind().await;
    let stats = Arc::new(Stats::default());
    spawn_peer(listener, Script::default(), Arc::clone(&stats));
    let mut transport = connect(&url, Duration::from_secs(3)).await;
    for _ in 0..50 {
        transport.send(&VIDEO_MESSAGE).await.expect("send");
    }
    let ended = tokio::time::timeout(Duration::from_millis(400), transport.service()).await;
    assert!(ended.is_err(), "silence ended the connection: {ended:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_push_reconnects_after_the_server_reports_an_error() {
    let media = test_harness::collect::media_from_flv(&test_fixtures::read("flv/av.flv"))
        .expect("demux av.flv fixture");
    let trunk: Arc<Trunk> = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(256))
            .with_sparse_capacity(nz(64))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(64))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.writer().expect("writer");
    writer.set_tracks(media.tracks.iter().map(|t| t.spec.clone()).collect());

    let (listener, url) = bind().await;
    let stats = Arc::new(Stats::default());
    spawn_peer(
        listener,
        Script {
            error_after: Some(Duration::from_millis(150)),
            error_on_first_connection_only: true,
            ..Script::default()
        },
        Arc::clone(&stats),
    );
    let cancel = CancellationToken::new();
    let push = tokio::spawn(drive_push::<RtmpTransport>(
        trunk,
        url.clone(),
        config(&url, Duration::from_secs(5)),
        PushFormat::Ts,
        ReconnectPolicy::doubling(
            Duration::from_millis(50),
            Duration::from_millis(200),
            broadcast_net::backoff::RetryLimit::Forever,
        ),
        cancel.clone(),
    ));
    let publisher = tokio::spawn(async move {
        loop {
            for track in &media.tracks {
                for sample in track.samples.iter().take(10) {
                    writer.publish(track.spec.track_id, RetentionClass::Timed, sample.clone());
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let started = Instant::now();
    while stats.connections.load(Ordering::SeqCst) < 2 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "no reconnect after the error status: {} connection(s)",
            stats.connections.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    publisher.abort();
    cancel.cancel();
    let _ = tokio::time::timeout(GUARD, push).await;
}
