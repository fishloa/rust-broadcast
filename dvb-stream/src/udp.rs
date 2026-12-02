//! UDP/multicast input: the socket is built by
//! [`broadcast_net::udp_bind::bind_udp`] (the workspace's one applier of
//! [`broadcast_net::net::UdpOptions`]), and `tokio_util::udp::UdpFramed` +
//! [`TsDecoder::datagram`] frames the datagrams.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_core::Stream;
use tokio_util::udp::UdpFramed;

use crate::ResyncStats;
use crate::ts_codec::TsDecoder;

/// `UdpFramed` yields `(packet, source)`; the streams only want the packet.
pub(crate) struct UdpPackets(UdpFramed<TsDecoder, tokio::net::UdpSocket>);

impl UdpPackets {
    pub(crate) fn new(socket: tokio::net::UdpSocket) -> Self {
        Self(UdpFramed::new(socket, TsDecoder::datagram()))
    }

    pub(crate) fn resync_stats(&self) -> ResyncStats {
        self.0.codec().resync_stats()
    }
}

impl Stream for UdpPackets {
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.0)
            .poll_next(cx)
            .map(|o| o.map(|r| r.map(|(pkt, _src)| pkt)))
    }
}
