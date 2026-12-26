//! #5186: the write-stall rule over real sockets. Every timeout is scaled down
//! from the 30 s default, and each body with it, so the ratio of body length to
//! `idle_write_timeout` is that of the case named in the test.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::Path;
use axum::routing::{get, post};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::origin::limit::BudgetLimitLayer;
use crate::origin::{ServeOptions, serve_hyper_util_with};

const IDLE: Duration = Duration::from_millis(500);
/// Socket buffer sizes in place of a small and a large platform default.
const SMALL: u32 = 8 * 1024;
const LARGE: u32 = 1024 * 1024;
/// A receive buffer whose progress reports scale with [`IDLE`]. A receiver
/// reopens its window a quarter of its buffer at a time (macOS), 1 MB with the
/// platform's own 4 MB. At 30 kB/s and 30 s the sender's 5 s window probes
/// report progress in between, but no probe comes within [`IDLE`].
const PHONE: u32 = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Http {
    One,
    Two,
}

struct Origin {
    addr: SocketAddr,
    token: CancellationToken,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Origin {
    async fn stop(self) {
        self.token.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.server).await;
    }
}

fn options() -> ServeOptions {
    let mut opts = ServeOptions::new(Duration::from_secs(20), Duration::from_millis(10));
    opts.idle_write = IDLE;
    opts.h2_idle = Duration::from_secs(20);
    opts
}

/// `/bytes/{n}` answers `n` bytes in ONE frame of a stream, as the origin sends
/// a finished segment;
/// `/late/{ms}` answers after a wait, as a blocking reload and a WHIP or WHEP
/// offer do; `/parts/{ms}` sends two parts that far apart, as a segment in
/// progress does.
fn app(permits: usize) -> Router {
    async fn late(Path(ms): Path<u64>) -> &'static str {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        "late"
    }
    Router::new()
        .route(
            "/bytes/{n}",
            get(|Path(n): Path<usize>| async move {
                let segment = Ok::<_, std::io::Error>(Bytes::from(vec![0xAA_u8; n]));
                let body = Body::from_stream(futures_util::stream::iter([segment]));
                ([("content-length", n.to_string())], body)
            }),
        )
        .route("/late/{ms}", get(late))
        .route("/late/{ms}", post(late))
        .route(
            "/parts/{ms}",
            get(|Path(ms): Path<u64>| async move {
                Body::from_stream(futures_util::stream::unfold(0u8, move |i| async move {
                    match i {
                        0 => {}
                        1 => tokio::time::sleep(Duration::from_millis(ms)).await,
                        _ => return None,
                    }
                    Some((Ok::<_, std::io::Error>(Bytes::from_static(b"part")), i + 1))
                }))
            }),
        )
        .layer(BudgetLimitLayer::new(
            permits,
            permits,
            Duration::from_millis(20),
        ))
}

async fn serve(opts: ServeOptions, permits: usize, send_buffer: u32) -> Origin {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let token = CancellationToken::new();
    let server = tokio::spawn(serve_hyper_util_with(
        listener,
        app(permits),
        token.clone(),
        opts,
        move |l: Arc<TcpListener>| {
            Box::pin(async move {
                let (stream, peer) = l.accept().await?;
                socket2::SockRef::from(&stream).set_send_buffer_size(send_buffer as usize)?;
                Ok((stream, peer))
            })
        },
    ));
    Origin {
        addr,
        token,
        server,
    }
}

async fn connect(addr: SocketAddr, recv_buffer: u32) -> TcpStream {
    let socket = TcpSocket::new_v4().expect("socket");
    socket.set_recv_buffer_size(recv_buffer).expect("rcvbuf");
    socket.connect(addr).await.expect("connect")
}

type Sender = Box<
    dyn FnMut(
            hyper::Request<Body>,
        ) -> std::pin::Pin<
            Box<dyn Future<Output = hyper::Result<hyper::Response<hyper::body::Incoming>>> + Send>,
        > + Send,
>;

/// One client connection, over which requests are sent in turn.
async fn client(http: Http, addr: SocketAddr) -> Sender {
    let io = TokioIo::new(connect(addr, SMALL).await);
    match http {
        Http::One => {
            let (mut tx, conn) = hyper::client::conn::http1::handshake(io)
                .await
                .expect("h1 handshake");
            tokio::spawn(conn);
            Box::new(move |req| Box::pin(tx.send_request(req)))
        }
        Http::Two => {
            let (mut tx, conn) = hyper::client::conn::http2::Builder::new(TokioExecutor::new())
                .handshake(io)
                .await
                .expect("h2 handshake");
            tokio::spawn(conn);
            Box::new(move |req| Box::pin(tx.send_request(req)))
        }
    }
}

fn request(method: &str, path: &str) -> hyper::Request<Body> {
    hyper::Request::builder()
        .method(method)
        .uri(format!("http://origin{path}"))
        .header("host", "origin")
        .body(Body::empty())
        .expect("request")
}

/// Read the whole body, taking no more than `rate` bytes a second.
async fn read_at(body: hyper::body::Incoming, rate: Option<f64>) -> Result<usize, String> {
    let mut body = Body::new(body).into_data_stream();
    let start = Instant::now();
    let mut got = 0usize;
    while let Some(chunk) = futures_util::StreamExt::next(&mut body).await {
        got += chunk.map_err(|e| format!("cut after {got} B: {e}"))?.len();
        if let Some(rate) = rate {
            tokio::time::sleep_until(start + Duration::from_secs_f64(got as f64 / rate)).await;
        }
    }
    Ok(got)
}

/// A reader that keeps reading gets the whole segment however long that takes:
/// 2 MB at 30 kB/s is 2.2 times the default timeout, 40 MB at 1 MB/s 1.3 times.
#[tokio::test]
async fn a_steady_slow_reader_gets_the_whole_segment() {
    for http in [Http::One, Http::Two] {
        for (size, timeouts) in [(2_000_000usize, 2.2), (8_000_000, 1.4)] {
            let origin = serve(options(), 4, SMALL).await;
            let mut send = client(http, origin.addr).await;
            let resp = send(request("GET", &format!("/bytes/{size}")))
                .await
                .expect("response");
            let rate = size as f64 / (IDLE.as_secs_f64() * timeouts);
            assert_eq!(
                read_at(resp.into_body(), Some(rate)).await,
                Ok(size),
                "{http:?}, {size} B at {rate} B/s"
            );
            origin.stop().await;
        }
    }
}

/// A phone that loses its signal: a fast start grows the kernel's send buffer,
/// then the reader falls to 30 kB/s of the default timeout. The send buffer is
/// the platform's own. Longest time without progress: 0.17 s on macOS, 0.22 s
/// on Linux, and 0.80 s on Linux without `report_progress_early`.
#[tokio::test]
async fn a_reader_that_turns_slow_after_a_fast_start_is_not_cut() {
    const SIZE: usize = 12_000_000;
    const FAST: usize = 6_000_000;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let token = CancellationToken::new();
    let server = tokio::spawn(serve_hyper_util_with(
        listener,
        app(1),
        token.clone(),
        options(),
        crate::origin::default_accept_source(),
    ));
    let mut c = connect(addr, PHONE).await;
    c.write_all(format!("GET /bytes/{SIZE} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
        .await
        .expect("request");
    let rate = 900_000.0 / IDLE.as_secs_f64();
    let mut buf = vec![0u8; 16 * 1024];
    let mut got = 0;
    let mut slow_since = None;
    while got < SIZE {
        let n = c.read(&mut buf).await.expect("read");
        assert!(n > 0, "cut after {got} B");
        got += n;
        if got >= FAST {
            let since = *slow_since.get_or_insert_with(Instant::now);
            let due = Duration::from_secs_f64((got - FAST) as f64 / rate);
            tokio::time::sleep_until(since + due).await;
        }
    }
    token.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

/// Several slow downloads share one HTTP/2 connection and all complete.
#[tokio::test]
async fn slow_streams_of_one_h2_connection_all_complete() {
    const STREAMS: usize = 6;
    const SIZE: usize = 500_000;
    let origin = serve(options(), STREAMS, SMALL).await;
    let mut send = client(Http::Two, origin.addr).await;
    let mut reads = Vec::new();
    for _ in 0..STREAMS {
        let resp = send(request("GET", &format!("/bytes/{SIZE}")))
            .await
            .expect("response");
        let rate = SIZE as f64 / (IDLE.as_secs_f64() * 2.0);
        reads.push(tokio::spawn(read_at(resp.into_body(), Some(rate))));
    }
    for read in reads {
        assert_eq!(read.await.expect("read"), Ok(SIZE));
    }
    origin.stop().await;
}

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).expect("length").to_be_bytes();
    let mut out = vec![len[1], len[2], len[3], kind, flags];
    out.extend_from_slice(&stream.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// A hand-written HTTP/2 client opening: preface, SETTINGS with this initial
/// stream window, and one GET for each path.
fn h2_opening(window: u32, paths: &[&str]) -> Vec<u8> {
    let mut out = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    let mut settings = 4u16.to_be_bytes().to_vec();
    settings.extend_from_slice(&window.to_be_bytes());
    out.extend_from_slice(&frame(4, 0, 0, &settings));
    let connection_window = 0x3FFF_0000u32.to_be_bytes();
    out.extend_from_slice(&frame(8, 0, 0, &connection_window));
    for (i, path) in paths.iter().enumerate() {
        let mut block = Vec::new();
        for (name, value) in [
            (":method", "GET"),
            (":scheme", "http"),
            (":path", path),
            (":authority", "origin"),
        ] {
            block.push(0);
            block.push(u8::try_from(name.len()).expect("name"));
            block.extend_from_slice(name.as_bytes());
            block.push(u8::try_from(value.len()).expect("value"));
            block.extend_from_slice(value.as_bytes());
        }
        let stream = u32::try_from(2 * i + 1).expect("stream");
        out.extend_from_slice(&frame(1, 5, stream, &block));
    }
    out
}

/// Whether a new client gets an answer, which takes a connection slot and a
/// request permit.
async fn is_served(addr: SocketAddr) -> bool {
    let mut c = connect(addr, SMALL).await;
    let _ = c
        .write_all(b"GET /late/0 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await;
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(1), c.read_to_end(&mut answer)).await;
    answer.starts_with(b"HTTP/1.1 200")
}

/// How long until a new client is served, or `None` within 10 timeouts.
async fn served_after(addr: SocketAddr) -> Option<Duration> {
    let start = Instant::now();
    while start.elapsed() < IDLE * 10 {
        if is_served(addr).await {
            return Some(start.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    None
}

/// Clients that read nothing hold every slot and every permit, and lose them
/// within the timeout whatever the size of the body and the socket buffers. A
/// body the kernel takes whole leaves nothing to write: that connection is an
/// idle one and ends by the idle bounds, set here to the same time.
#[tokio::test]
async fn a_client_that_reads_nothing_frees_its_slot() {
    const HELD: usize = 4;
    let mut runs = Vec::new();
    for http in [Http::One, Http::Two] {
        for buffer in [SMALL, LARGE] {
            for size in [
                1_000usize, 50_000, 150_000, 400_000, 600_000, 1_200_000, 10_000_000,
            ] {
                runs.push(tokio::spawn(async move {
                    let mut opts = options();
                    opts.header_read = IDLE;
                    opts.h2_idle = IDLE;
                    opts.max_connections = HELD;
                    let origin = serve(opts, HELD, buffer).await;
                    let path = format!("/bytes/{size}");
                    let opening = match http {
                        Http::One => format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").into_bytes(),
                        Http::Two => h2_opening(0x7FFF_FFFF, &[&path]),
                    };
                    let mut held = Vec::new();
                    for _ in 0..HELD {
                        let mut c = connect(origin.addr, buffer).await;
                        c.write_all(&opening).await.expect("request");
                        held.push(c);
                    }
                    let case = format!("{http:?}, {size} B, socket buffers {buffer} B");
                    let freed = served_after(origin.addr).await;
                    assert!(freed.is_some(), "{case}: every slot is still held");
                    assert!(
                        freed.is_some_and(|t| t > IDLE / 2),
                        "{case}: the clients never held the slots ({freed:?})"
                    );
                    origin.stop().await;
                }));
            }
        }
    }
    for run in runs {
        run.await.expect("run");
    }
}

/// A client that takes a byte at a time makes progress for ever; the minimum
/// rate ends it.
#[tokio::test]
async fn a_client_that_reads_one_byte_at_a_time_is_closed() {
    for http in [Http::One, Http::Two] {
        let mut opts = options();
        opts.max_connections = 1;
        let origin = serve(opts, 1, SMALL).await;
        let mut c = connect(origin.addr, SMALL).await;
        let path = "/bytes/2000000";
        let opening = match http {
            Http::One => format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").into_bytes(),
            Http::Two => h2_opening(0x7FFF_FFFF, &[path]),
        };
        c.write_all(&opening).await.expect("request");
        let taken = Arc::new(AtomicUsize::new(0));
        let reader = tokio::spawn({
            let taken = Arc::clone(&taken);
            async move {
                let mut byte = [0u8; 1];
                while matches!(c.read(&mut byte).await, Ok(n) if n > 0) {
                    taken.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        });
        let freed = served_after(origin.addr).await;
        assert!(freed.is_some(), "{http:?}: the slot is still held");
        assert!(
            taken.load(Ordering::Relaxed) > 10,
            "{http:?}: the client was reading"
        );
        reader.abort();
        origin.stop().await;
    }
}

/// #4953 for one stream: the client acknowledges everything at the TCP level
/// but opens a window of one byte, so nothing blocks at the socket, also not
/// for the last piece of a body already handed over.
#[tokio::test]
async fn an_h2_stream_with_a_shut_window_ends_its_connection() {
    for path in ["/bytes/100", "/bytes/2000000"] {
        let origin = serve(options(), 4, LARGE).await;
        let mut c = connect(origin.addr, LARGE).await;
        c.write_all(&h2_opening(1, &[path])).await.expect("request");
        let start = Instant::now();
        let mut sink = vec![0u8; 4096];
        let closed = tokio::time::timeout(IDLE * 10, async {
            while matches!(c.read(&mut sink).await, Ok(n) if n > 0) {}
        })
        .await;
        assert!(closed.is_ok(), "{path}: the stream is still held");
        assert!(start.elapsed() >= IDLE, "{path}: closed too early");
        origin.stop().await;
    }
}

/// One stream takes everything while another keeps its window shut: the
/// socket is never blocked, and the shut stream still ends the connection.
#[tokio::test]
async fn a_shut_h2_stream_is_found_while_the_connection_writes_for_another() {
    let origin = serve(options(), 4, LARGE).await;
    let mut c = connect(origin.addr, LARGE).await;
    c.write_all(&h2_opening(1000, &["/bytes/500000", "/bytes/50000000"]))
        .await
        .expect("request");
    let (mut read, mut write) = c.split();
    let mut sink = vec![0u8; 64 * 1024];
    let mut got = 0usize;
    let mut open_window = tokio::time::interval(Duration::from_millis(10));
    let closed = tokio::time::timeout(IDLE * 10, async {
        loop {
            tokio::select! {
                n = read.read(&mut sink) => match n {
                    Ok(n) if n > 0 => got += n,
                    _ => return,
                },
                _ = open_window.tick() => {
                    let more = 10_000u32.to_be_bytes();
                    if write.write_all(&frame(8, 0, 3, &more)).await.is_err() {
                        return;
                    }
                }
            }
        }
    })
    .await;
    assert!(
        closed.is_ok(),
        "the shut stream is still held after {got} B"
    );
    assert!(
        got > 100_000,
        "the other stream was being served, got {got} B"
    );
    origin.stop().await;
}

/// Where the origin has nothing to write the rule does not run: a connection
/// kept alive between requests, a blocking reload, a WHIP or WHEP offer waiting
/// for its answer, and a segment in progress waiting for its next part.
#[tokio::test]
async fn a_connection_with_nothing_to_write_is_not_closed() {
    let wait = (IDLE * 3).as_millis();
    for http in [Http::One, Http::Two] {
        let origin = serve(options(), 4, SMALL).await;
        let mut send = client(http, origin.addr).await;
        let cases = [
            ("GET", "/bytes/100000".to_string(), 100_000),
            ("GET", format!("/late/{wait}"), 4),
            ("POST", format!("/late/{wait}"), 4),
            ("GET", format!("/parts/{wait}"), 8),
        ];
        for (method, path, size) in cases {
            let resp = send(request(method, &path))
                .await
                .unwrap_or_else(|e| panic!("{http:?} {method} {path}: {e}"));
            assert_eq!(
                read_at(resp.into_body(), None).await,
                Ok(size),
                "{http:?} {method} {path}"
            );
            if size == 100_000 {
                tokio::time::sleep(IDLE * 3).await;
            }
        }
        origin.stop().await;
    }
}

/// A flood of refused connections is one line for each reason at once and one
/// summary for each interval, whose counts add up to every refusal.
#[tokio::test]
async fn refused_connections_are_logged_once_and_then_counted() {
    const REFUSED: usize = 40;
    for (reason, max_connections, max_per_ip) in [
        ("per-IP connection cap reached", 100, 1),
        ("\"connection cap reached", 1, 100),
    ] {
        let (log, _guard) = crate::source::damage_log_tests::capture();
        let mut opts = options();
        opts.max_connections = max_connections;
        opts.max_per_ip = max_per_ip;
        opts.refusal_log_interval = Duration::from_millis(200);
        let origin = serve(opts, 4, SMALL).await;
        let mut held = connect(origin.addr, SMALL).await;
        held.write_all(b"GET /late/0 HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .expect("request");
        let mut byte = [0u8; 1];
        held.read_exact(&mut byte)
            .await
            .expect("the held client is served");
        for _ in 0..REFUSED {
            let mut c = connect(origin.addr, SMALL).await;
            assert!(!matches!(c.read(&mut byte).await, Ok(n) if n > 0));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let lines: Vec<String> = log
            .all_lines()
            .into_iter()
            .filter(|l| l.contains(reason))
            .collect();
        let counted: usize = lines
            .iter()
            .filter_map(|l| {
                l.split("count=")
                    .nth(1)?
                    .split(' ')
                    .next()?
                    .parse::<usize>()
                    .ok()
            })
            .sum();
        assert!(lines[0].contains("127.0.0.1"), "{lines:?}");
        assert_eq!(1 + counted, REFUSED, "{lines:?}");
        assert!(lines.len() < REFUSED / 2, "{lines:?}");
        origin.stop().await;
    }
}

/// The connection cap counts an IPv6 /64 as one peer, and each IPv4 client of a
/// dual-stack listener (an IPv4-mapped address) as its own.
#[tokio::test]
async fn the_connection_cap_groups_ipv6_by_prefix_and_not_mapped_ipv4() {
    const DIALLED: usize = 6;
    for (network, admitted) in [("2001:db8:1:2::", 2), ("::ffff:198.51.100.", DIALLED)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let token = CancellationToken::new();
        let seen = Arc::new(AtomicUsize::new(0));
        let mut opts = options();
        opts.max_per_ip = 2;
        let server = tokio::spawn(serve_hyper_util_with(
            listener,
            app(DIALLED),
            token.clone(),
            opts,
            move |l: Arc<TcpListener>| {
                let seen = Arc::clone(&seen);
                Box::pin(async move {
                    let (stream, _) = l.accept().await?;
                    let host = seen.fetch_add(1, Ordering::Relaxed) + 1;
                    let ip: std::net::Ipv6Addr = format!("{network}{host}").parse().expect("ip");
                    Ok((stream, SocketAddr::new(ip.into(), 1)))
                })
            },
        ));
        let mut open = Vec::new();
        let mut served = 0;
        for _ in 0..DIALLED {
            let mut c = connect(addr, SMALL).await;
            let _ = c
                .write_all(b"GET /late/0 HTTP/1.1\r\nHost: x\r\n\r\n")
                .await;
            let mut head = [0u8; 12];
            if c.read_exact(&mut head).await.is_ok() && head.ends_with(b"200") {
                served += 1;
                open.push(c);
            }
        }
        assert_eq!(served, admitted, "addresses in {network}");
        token.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    }
}
