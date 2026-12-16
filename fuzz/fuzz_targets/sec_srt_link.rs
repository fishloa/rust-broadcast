#![no_main]

use core::num::NonZeroU32;
use core::time::Duration;

use libfuzzer_sys::fuzz_target;
use srt_runtime::caller::{CallerHandshake, CallerHandshakeState};
use srt_runtime::handshake_sm::{HandshakeOutput, NegotiatedParams};
use srt_runtime::link::{CallerParams, Link, LinkCadence, LinkSetup, LinkTimers};
use srt_runtime::listener::{ListenerHandshake, ListenerHandshakeState};
use srt_runtime::packet::ControlPacket;
use srt_runtime::{HandshakeConfig, SrtPacket, arq};

const HEADER_LEN: usize = 6;
const DRIFT_WINDOW: NonZeroU32 = match NonZeroU32::new(1000) {
    Some(value) => value,
    None => NonZeroU32::MIN,
};
const SOCKET_ID: u32 = 0x1111_1111;
const PEER_SOCKET_ID: u32 = 0x2222_2222;
const SYN_COOKIE: u32 = 0xC0FF_EE42;

fn config(header: &[u8; HEADER_LEN]) -> HandshakeConfig {
    HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        .with_latency(Duration::from_millis(u64::from(header[0])))
        .with_mtu(u32::from(header[1]).saturating_add(1))
        .with_max_flow_window_size(u32::from(header[2]).saturating_add(1))
        .with_retransmit_after(Duration::from_millis(u64::from(header[3])))
        .with_max_retries(u32::from(header[4]))
        .with_initial_seq_number(u32::from_le_bytes([header[5], 0, 0, 0]))
}

fn connected(header: &[u8; HEADER_LEN]) -> Option<NegotiatedParams> {
    let config = config(header);
    let mut caller = CallerHandshake::new(SOCKET_ID, config.clone());
    let mut listener = ListenerHandshake::new(PEER_SOCKET_ID, SYN_COOKIE, config);
    let mut next = caller.start().ok()?;
    for _ in 0..10 {
        let packet = ControlPacket::parse(&next).ok()?;
        let reply = listener
            .feed(&packet)
            .ok()?
            .into_iter()
            .find_map(|out| match out {
                HandshakeOutput::Send(bytes) => Some(bytes),
                _ => None,
            })?;
        let packet = ControlPacket::parse(&reply).ok()?;
        match caller.feed(&packet).ok()? {
            outputs => {
                let send = outputs.into_iter().find_map(|out| match out {
                    HandshakeOutput::Send(bytes) => Some(bytes),
                    _ => None,
                });
                match send {
                    Some(bytes) => next = bytes,
                    None => break,
                }
            }
        }
    }
    if caller.state() != CallerHandshakeState::Connected
        || listener.state() != ListenerHandshakeState::Connected
    {
        return None;
    }
    caller.negotiated().cloned()
}

fuzz_target!(|data: &[u8]| {
    if data.len() < HEADER_LEN {
        return;
    }
    let header: [u8; HEADER_LEN] = data[..HEADER_LEN].try_into().expect("header length");
    let Some(params) = connected(&header) else {
        return;
    };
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
        config(&header),
        SOCKET_ID,
        u32::from(header[5]),
        timers,
        arq::ArqBounds::for_profile(broadcast_core::Profile::Server),
        vec![7; 32],
        DRIFT_WINDOW,
    );
    let setup = LinkSetup::new(params, u32::from(header[5]), 0);
    let mut link = Link::new(
        broadcast_core::stage::Instant::from_micros(0),
        &setup,
        &caller,
    );
    let mut sent = Vec::new();
    for chunk in data[HEADER_LEN..].chunks(37) {
        let now = broadcast_core::stage::Instant::from_micros(u64::from(header[0]) * 1000);
        let _ = link.on_datagram(chunk, now);
        if SrtPacket::parse(chunk).is_ok() {
            let deadline = link
                .next_deadline(now)
                .unwrap_or(broadcast_core::stage::Instant::from_micros(1_000_000));
            let _ = link.poll_io(deadline, &mut sent);
            sent.clear();
        }
    }
});
