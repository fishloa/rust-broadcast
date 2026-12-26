use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};

use dvb_stream::SectionStream;
use futures_util::{FutureExt, StreamExt};
use tokio::io::{AsyncRead, ReadBuf};

const NULL_PACKET_HEADER: [u8; 4] = [0x47, 0x1F, 0xFF, 0x10];
const PACKET_LEN: usize = 188;
const PACKETS: usize = 100_000;

struct NullPackets {
    left: usize,
    served: Arc<AtomicUsize>,
}

impl AsyncRead for NullPackets {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        while self.left > 0 && buf.remaining() >= PACKET_LEN {
            let mut packet = [0xFF; PACKET_LEN];
            packet[..NULL_PACKET_HEADER.len()].copy_from_slice(&NULL_PACKET_HEADER);
            buf.put_slice(&packet);
            self.left -= 1;
            self.served.fetch_add(1, Ordering::Relaxed);
        }
        Poll::Ready(Ok(()))
    }
}

fn stream(served: &Arc<AtomicUsize>) -> SectionStream<NullPackets> {
    SectionStream::new(
        NullPackets {
            left: PACKETS,
            served: Arc::clone(served),
        },
        dvb_si::demux::SiDemuxConfig::for_profile(broadcast_core::Profile::Server),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn a_source_that_is_always_ready_does_not_hold_the_task() {
    let served = Arc::new(AtomicUsize::new(0));
    let mut s = stream(&served);
    assert!(
        s.next().now_or_never().is_none(),
        "the first poll must yield, not drain the source"
    );
    assert!(served.load(Ordering::Relaxed) < PACKETS);
    assert!(s.next().await.is_none());
    assert_eq!(served.load(Ordering::Relaxed), PACKETS);
}
