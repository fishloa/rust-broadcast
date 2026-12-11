//! A RIST Main Profile tunnel (VSF TR-06-2:2024) between two in-memory
//! endpoints: the client's startup keep-alives bring the server up, one RTP
//! datagram crosses in Reduced Overhead Mode, and a Disconnect closes both.

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rist_runtime::tunnel::MacAddress;
use rist_runtime::tunnel::endpoint::{Role, Tunnel, TunnelConfig, TunnelEvent, TunnelTimings};

fn carry(from: &mut Tunnel, to: &mut Tunnel, now: Instant) -> Result<(), rist_runtime::Error> {
    while let Some(datagram) = from.poll() {
        to.on_datagram(&datagram, now)?;
    }
    Ok(())
}

fn main() -> Result<(), rist_runtime::Error> {
    let timings = TunnelTimings::for_profile(Profile::Server);
    let mut client = Tunnel::new(TunnelConfig::new(
        Role::Client,
        MacAddress::new([0x02, 0, 0, 0, 0, 0x01]),
        timings,
    ))?;
    let mut server = Tunnel::new(TunnelConfig::new(
        Role::Server,
        MacAddress::new([0x02, 0, 0, 0, 0, 0x02]),
        timings,
    ))?;

    client.start(Instant::from_millis(0))?;
    carry(&mut client, &mut server, Instant::from_millis(1))?;
    carry(&mut server, &mut client, Instant::from_millis(2))?;
    println!("client {}, server {}", client.state(), server.state());

    let rtp = [0x80, 0x21, 0x00, 0x01, 0, 0, 0, 0, 0x12, 0x34, 0x56, 0x78];
    client.send_datagram(32769, 1968, &rtp)?;
    carry(&mut client, &mut server, Instant::from_millis(3))?;
    while let Some(event) = server.next_event() {
        if let TunnelEvent::Datagram {
            destination_port,
            payload,
            ..
        } = event
        {
            println!(
                "server received {} bytes for port {destination_port}",
                payload.len()
            );
        }
    }

    client.disconnect()?;
    carry(&mut client, &mut server, Instant::from_millis(4))?;
    carry(&mut server, &mut client, Instant::from_millis(5))?;
    println!("client {}, server {}", client.state(), server.state());
    Ok(())
}
