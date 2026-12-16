use core::num::NonZeroU32;
use core::time::Duration;

use srt_runtime::caller::{CallerHandshake, CallerHandshakeState};
use srt_runtime::handshake_sm::HandshakeOutput;
use srt_runtime::link::DeliveredItem;
use srt_runtime::link::{CallerParams, Link, LinkSetup, LinkTimers};
use srt_runtime::listener::{ListenerHandshake, ListenerHandshakeState};
use srt_runtime::packet::{
    ControlPacket, DataPacket, EncryptionKeyField, PacketPosition, SocketId, SrtTimestamp,
};
use srt_runtime::{HandshakeConfig, SrtPacket};

const PEER_ID: u32 = 0x2222_2222;
const FLOW_WINDOW: u32 = 8192;

fn negotiated_config() -> HandshakeConfig {
    crate::handshake_config().with_latency(Duration::from_millis(120))
}

fn connect() -> srt_runtime::handshake_sm::NegotiatedParams {
    let mut caller = CallerHandshake::new(0x1111_1111, negotiated_config());
    let mut listener = ListenerHandshake::new(0x2222_2222, 0xC0FF_EE42, negotiated_config());
    let mut next = caller.start().expect("caller induction");
    for _ in 0..10 {
        let packet = ControlPacket::parse(&next).expect("caller packet");
        let listener_out = listener.feed(&packet).expect("listener feed");
        let bytes = listener_out.into_iter().find_map(|out| match out {
            HandshakeOutput::Send(bytes) => Some(bytes),
            _ => None,
        });
        let Some(bytes) = bytes else { break };
        let packet = ControlPacket::parse(&bytes).expect("listener packet");
        let caller_out = caller.feed(&packet).expect("caller feed");
        let bytes = caller_out.into_iter().find_map(|out| match out {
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

fn link(params: srt_runtime::handshake_sm::NegotiatedParams) -> Link {
    let setup = LinkSetup::new(params, 0, 0);
    let timers = LinkTimers {
        cadence: srt_runtime::link::LinkCadence {
            handshake_retransmit: Duration::from_millis(250),
            keepalive: Duration::from_secs(1),
            km_resend: Duration::from_millis(500),
            kmreq_min_interval: Duration::from_millis(100),
        },
        handshake_timeout: Duration::from_secs(10),
        read_idle: Duration::from_secs(5),
    };
    let caller = CallerParams::new(
        negotiated_config(),
        0x1111_1111,
        0,
        timers,
        crate::ARQ_BOUNDS,
        vec![7; 32],
        NonZeroU32::new(1000).expect("nonzero drift window"),
    );
    Link::new(
        broadcast_core::stage::Instant::from_micros(0),
        &setup,
        &caller,
    )
}

#[test]
fn link_fuzz_entry_reaches_arq_after_handshake() {
    let mut link = link(connect());
    let mut sent = Vec::new();
    let _ = link.poll_io(broadcast_core::stage::Instant::from_micros(0), &mut sent);
    assert_eq!(link.counts().unparseable, 0);

    let junk = [0xffu8; 2];
    assert!(SrtPacket::parse(&junk).is_err());
    let _ = link.on_datagram(&junk, broadcast_core::stage::Instant::from_micros(1000));
    assert_eq!(link.counts().unparseable, 1);
    let _ = link.poll_io(
        broadcast_core::stage::Instant::from_micros(1_100_000),
        &mut sent,
    );
    assert!(!sent.is_empty(), "link must answer keepalive after idle");

    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    assert!(
        std::path::Path::new(root)
            .join("fuzz/fuzz_targets/sec_srt_link.rs")
            .is_file(),
        "SRT link fuzz target must exist"
    );
}

fn datagram(seq_number: u32) -> Vec<u8> {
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

#[test]
fn wrapped_sequence_gap_is_bounded_through_the_link() {
    let mut link = link(connect());
    for seq_number in [1 << 30, 4, 1 << 30, 4, 0] {
        let delivered = link.on_datagram(
            &datagram(seq_number),
            broadcast_core::stage::Instant::from_micros(1000),
        );
        assert!(
            !delivered
                .items()
                .iter()
                .any(|item| matches!(item, DeliveredItem::Refused(_))),
            "hostile sequence must never force an unbounded loss list"
        );
    }
    assert!(
        link.counts().lost <= u64::from(FLOW_WINDOW),
        "loss list must stay inside the flow window"
    );
}

#[test]
fn link_fuzz_entry_accepts_arbitrary_datagrams() {
    let mut link = link(connect());
    let mut sent = Vec::new();
    let bytes: Vec<u8> = (0..512).map(|index| (index * 17) as u8).collect();
    for piece in bytes.chunks(37) {
        let now = broadcast_core::stage::Instant::from_micros(1000);
        let _ = link.on_datagram(piece, now);
        let _ = link.poll_io(now, &mut sent);
    }
}
