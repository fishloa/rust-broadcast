use core::num::NonZeroU32;
use core::time::Duration;

use srt_runtime::caller::{CallerHandshake, CallerHandshakeState};
use srt_runtime::handshake_sm::{HandshakeOutput, NegotiatedParams};
use srt_runtime::link::{CallerParams, Link, LinkCadence, LinkSetup, LinkTimers};
use srt_runtime::listener::{ListenerHandshake, ListenerHandshakeState};
use srt_runtime::packet::ControlPacket;
use srt_runtime::{HandshakeConfig, arq};

pub const HEADER_LEN: usize = 6;
pub const RECORD_HEADER_LEN: usize = 2;
const LEN_MASK: u8 = 0x3f;
const STEP_MASK: u8 = 0x0f;
const SEND_BIT: u8 = 0x80;
const MICROS_PER_MS: u64 = 1000;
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
        .with_initial_seq_number(u32::from(header[5]))
}

fn connected(header: &[u8; HEADER_LEN]) -> Option<NegotiatedParams> {
    let config = config(header);
    let mut caller = CallerHandshake::new(
        SOCKET_ID,
        config.clone(),
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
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
        let next_bytes = caller
            .feed(&packet)
            .ok()?
            .into_iter()
            .find_map(|out| match out {
                HandshakeOutput::Send(bytes) => Some(bytes),
                _ => None,
            });
        match next_bytes {
            Some(bytes) => next = bytes,
            None => break,
        }
    }
    if caller.state() != CallerHandshakeState::Connected
        || listener.state() != ListenerHandshakeState::Connected
    {
        return None;
    }
    caller.negotiated().cloned()
}

/// One fuzz input: a config header, then length/step/datagram records for the
/// established link. The fuzz target and the crate seed test drive this exact
/// function (#4944).
#[must_use]
pub fn drive(data: &[u8]) -> Option<Link> {
    if data.len() < HEADER_LEN {
        return None;
    }
    let header: [u8; HEADER_LEN] = data[..HEADER_LEN].try_into().expect("header length");
    let params = connected(&header)?;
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
    let mut now_us = 0u64;
    let mut cursor = &data[HEADER_LEN..];
    while cursor.len() >= RECORD_HEADER_LEN {
        let (record, rest) = cursor.split_at(RECORD_HEADER_LEN);
        let len = usize::from(record[0] & LEN_MASK);
        let Some((datagram, rest)) = rest.split_at_checked(len) else {
            break;
        };
        cursor = rest;
        let step_us = u64::from(record[1] & STEP_MASK) * MICROS_PER_MS;
        let target_us = now_us.saturating_add(step_us);
        let now = broadcast_core::stage::Instant::from_micros(now_us);
        if let Some(deadline) = link.next_deadline(now) {
            let deadline_us = deadline.as_micros();
            if deadline_us >= now_us && deadline_us <= target_us {
                let _ = link.poll_io(deadline, &mut sent);
            }
        }
        let now = broadcast_core::stage::Instant::from_micros(target_us);
        if record[0] & SEND_BIT != 0 {
            link.send(datagram, now);
        }
        let _ = link.on_datagram(datagram, now);
        let _ = link.poll_io(now, &mut sent);
        sent.clear();
        now_us = target_us;
    }
    Some(link)
}
