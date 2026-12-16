use core::num::NonZeroU32;
use core::time::Duration;

use srt_runtime::caller::{CallerHandshake, CallerHandshakeState};
use srt_runtime::handshake_sm::HandshakeOutput;
use srt_runtime::link::{CallerParams, Link, LinkCadence, LinkSetup, LinkTimers};
use srt_runtime::listener::{ListenerHandshake, ListenerHandshakeState};
use srt_runtime::packet::{
    ControlPacket, DataPacket, EncryptionKeyField, PacketPosition, SocketId, SrtTimestamp,
};
use srt_runtime::{HandshakeConfig, arq};

pub const PEER_ID: u32 = 0x2222_2222;
pub const FLOW_WINDOW: u32 = 8192;

pub fn config() -> HandshakeConfig {
    HandshakeConfig::for_profile(broadcast_core::Profile::Headend)
        .with_latency(Duration::from_millis(120))
        .with_mtu(1500)
        .with_max_flow_window_size(FLOW_WINDOW)
        .with_retransmit_after(Duration::from_micros(83_333))
        .with_max_retries(12)
}

pub fn connect() -> srt_runtime::handshake_sm::NegotiatedParams {
    let mut caller = CallerHandshake::new(
        0x1111_1111,
        config(),
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    let mut listener = ListenerHandshake::new(PEER_ID, 0xC0FF_EE42, config());
    let mut next = caller.start().expect("caller induction");
    for _ in 0..10 {
        let packet = ControlPacket::parse(&next).expect("caller packet");
        let bytes = listener
            .feed(&packet)
            .expect("listener feed")
            .into_iter()
            .find_map(|out| match out {
                HandshakeOutput::Send(bytes) => Some(bytes),
                _ => None,
            });
        let Some(bytes) = bytes else { break };
        let packet = ControlPacket::parse(&bytes).expect("listener packet");
        let bytes = caller
            .feed(&packet)
            .expect("caller feed")
            .into_iter()
            .find_map(|out| match out {
                HandshakeOutput::Send(bytes) => Some(bytes),
                _ => None,
            });
        let Some(bytes) = bytes else { break };
        next = bytes;
    }
    assert_eq!(caller.state(), CallerHandshakeState::Connected);
    assert_eq!(listener.state(), ListenerHandshakeState::Connected);
    caller.negotiated().expect("negotiated params").clone()
}

pub fn link(params: srt_runtime::handshake_sm::NegotiatedParams) -> Link {
    let setup = LinkSetup::new(params, 0, 0);
    let timers = LinkTimers {
        cadence: LinkCadence {
            handshake_retransmit: Duration::from_millis(250),
            keepalive: Duration::from_secs(1),
            km_resend: Duration::from_millis(500),
            kmreq_min_interval: Duration::from_millis(100),
        },
        handshake_timeout: Duration::from_secs(10),
        read_idle: Duration::from_secs(5),
    };
    let caller = CallerParams::new(
        config(),
        0x1111_1111,
        0,
        timers,
        arq::ArqBounds::for_profile(broadcast_core::Profile::Headend),
        vec![7; 32],
        NonZeroU32::new(1000).expect("nonzero drift window"),
    );
    Link::new(
        broadcast_core::stage::Instant::from_micros(0),
        &setup,
        &caller,
    )
}

pub fn datagram(seq_number: u32) -> Vec<u8> {
    let packet = DataPacket {
        seq_number,
        position: PacketPosition::Solo,
        in_order: true,
        key_flag: EncryptionKeyField::NotEncrypted,
        retransmitted: false,
        message_number: 0,
        timestamp: SrtTimestamp::ZERO,
        dest_socket_id: SocketId::from_wire(PEER_ID),
        data: &[1, 2, 3, 4],
    };
    let mut bytes = vec![0u8; packet.serialized_len()];
    let written = packet.serialize_into(&mut bytes).expect("data packet");
    bytes.truncate(written);
    bytes
}
