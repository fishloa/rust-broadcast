//! Receive SI sections over UDP with `UdpSectionStream`, using a loopback
//! sender so the example needs no network or multicast group.
//!
//! Run with: `cargo run -p dvb-stream --example udp_loopback`

use std::io::Read;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_net::net::UdpOptions;
use dvb_stream::UdpSectionStream;
use futures_util::StreamExt;

const TS_PACKET: usize = 188;
const PACKETS_PER_DATAGRAM: usize = 7;
const PACKETS_SENT: usize = 700;
const IDLE: Duration = Duration::from_millis(500);

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut burst = vec![0u8; PACKETS_SENT * TS_PACKET];
    std::fs::File::open(test_fixtures::path("ts/m6-single.ts"))?.read_exact(&mut burst)?;

    let loopback: SocketAddr = "127.0.0.1:0".parse()?;
    let receiver = broadcast_net::udp_bind::bind_udp(loopback, &UdpOptions::new())?;
    let target = receiver.local_addr()?;
    let mut stream = UdpSectionStream::from_socket(
        tokio::net::UdpSocket::from_std(receiver)?,
        dvb_si::demux::SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
            .with_gate_capacity(NonZeroUsize::MAX),
    );

    let sender = tokio::net::UdpSocket::bind(loopback).await?;
    for datagram in burst.chunks(PACKETS_PER_DATAGRAM * TS_PACKET) {
        sender.send_to(datagram, target).await?;
    }

    let mut sections = 0u32;
    while let Ok(Some(_event)) = tokio::time::timeout(IDLE, stream.next()).await {
        sections += 1;
    }

    println!("section events: {sections}");
    println!("demux : {:?}", stream.stats());
    println!("resync: {:?}", stream.resync_stats());
    Ok(())
}
