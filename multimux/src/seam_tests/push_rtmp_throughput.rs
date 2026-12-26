//! Send throughput of the RTMP push against a draining peer (run with `--ignored --nocapture` in a release build).

use std::time::{Duration, Instant};

use crate::push::{PushTransport, RtmpTransport, RtmpTransportConfig};
use rtmp_runtime::server::{ServerEvent, ServerSession};
use rtmp_runtime::target::RtmpTarget;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const MESSAGE: usize = 16 * 1024;
const MESSAGES: usize = 40_000;
const ROUNDS: usize = 5;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn send_throughput() {
    let mut rates = Vec::new();
    for _ in 0..ROUNDS {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("rtmp://{}/live/key", listener.local_addr().expect("addr"));
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut session =
                ServerSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
                    broadcast_core::Profile::Server,
                ));
            let mut buf = vec![0u8; 1 << 20];
            let mut published = false;
            loop {
                let Ok(n) = sock.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                if !published {
                    let (out, events) = session.handle_data(&buf[..n]).expect("decode");
                    if !out.is_empty() {
                        sock.write_all(&out).await.expect("reply");
                    }
                    published = events
                        .iter()
                        .any(|e| matches!(e, ServerEvent::Publish { .. }));
                }
            }
        });
        let cfg = RtmpTransportConfig::new(
            RtmpTarget::parse(&url).expect("target"),
            crate::source::default_timeouts().with_write(Duration::from_secs(10)),
        );
        let mut transport = RtmpTransport::connect(&url, &cfg).await.expect("connect");
        let video = vec![0x17u8; MESSAGE];
        let started = Instant::now();
        for _ in 0..MESSAGES {
            transport.send(&video).await.expect("send");
        }
        let secs = started.elapsed().as_secs_f64();
        rates.push((MESSAGE * MESSAGES) as f64 / secs / 1e6);
    }
    rates.sort_by(f64::total_cmp);
    eprintln!(
        "RTMP SEND MB/s sorted: {rates:.1?} median {:.1}",
        rates[ROUNDS / 2]
    );
}
