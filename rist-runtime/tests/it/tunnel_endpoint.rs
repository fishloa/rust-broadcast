//! The sans-IO tunnel endpoint against itself: keep-alive schedule and
//! startup burst (TR-06-2:2024 §5.6.2), timeout, disconnect (§5.6.5),
//! discard rules (§5.1), PSK (§7) with nonce rotation and announcement.

use core::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_core::{Parse, Serialize};
use rist_runtime::Error;
use rist_runtime::tunnel::endpoint::{
    DiscardReason, Role, Tunnel, TunnelConfig, TunnelEvent, TunnelState, TunnelTimings,
};
use rist_runtime::tunnel::{
    Capabilities, GreHeader, GrePacket, MacAddress, ProtocolType, RistVersion, TunnelPayload,
    TunnelSeq, VsfPacket,
};

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn config(role: Role) -> TunnelConfig {
    TunnelConfig::new(
        role,
        MacAddress::new([2, 0, 0, 0, 0, role as u8]),
        TunnelTimings::tr06_2(),
    )
}

fn drain(t: &mut Tunnel) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| t.poll()).collect()
}

fn events(t: &mut Tunnel) -> Vec<TunnelEvent> {
    std::iter::from_fn(|| t.next_event()).collect()
}

fn deliver(from: &mut Tunnel, to: &mut Tunnel, now: Instant) {
    for d in drain(from) {
        to.on_datagram(&d, now).unwrap();
    }
}

fn pair() -> (Tunnel, Tunnel) {
    let mut client = Tunnel::new(config(Role::Client)).unwrap();
    let mut server = Tunnel::new(config(Role::Server)).unwrap();
    client.start(at(0)).unwrap();
    server.start(at(0)).unwrap();
    assert_eq!(server.state(), TunnelState::Idle);
    deliver(&mut client, &mut server, at(1));
    deliver(&mut server, &mut client, at(2));
    (client, server)
}

#[test]
fn the_client_bursts_and_the_server_answers() {
    let mut client = Tunnel::new(config(Role::Client)).unwrap();
    client.start(at(0)).unwrap();
    assert_eq!(client.state(), TunnelState::Connecting);
    let burst = drain(&mut client);
    assert_eq!(burst.len(), 3);
    for (i, d) in burst.iter().enumerate() {
        let p = GrePacket::parse(d).unwrap();
        assert_eq!(p.header.sequence, Some(TunnelSeq::new(i as u32)));
        assert_eq!(p.header.rist_version, RistVersion::Tr2022);
        let payload = TunnelPayload::parse_for(p.header.protocol_type, p.body).unwrap();
        assert!(payload.keep_alive().unwrap().capabilities.reduced_overhead);
    }
    let mut server = Tunnel::new(config(Role::Server)).unwrap();
    assert!(server.next_deadline().is_none());
    for d in &burst {
        server.on_datagram(d, at(5)).unwrap();
    }
    assert_eq!(server.state(), TunnelState::Up);
    let ev = events(&mut server);
    assert_eq!(ev[0], TunnelEvent::Up);
    assert_eq!(
        ev.iter()
            .filter(|e| matches!(e, TunnelEvent::KeepAlive { .. }))
            .count(),
        3
    );
    let reply = drain(&mut server);
    assert_eq!(reply.len(), 1);
    client.on_datagram(&reply[0], at(6)).unwrap();
    assert_eq!(client.state(), TunnelState::Up);
    assert_eq!(events(&mut client)[0], TunnelEvent::Up);
}

#[test]
fn keep_alives_follow_the_interval_and_silence_times_out() {
    let (mut client, mut server) = pair();
    events(&mut client);
    assert_eq!(client.next_deadline(), Some(at(1000)));
    client.on_deadline(at(999)).unwrap();
    assert!(drain(&mut client).is_empty());
    client.on_deadline(at(1000)).unwrap();
    assert_eq!(drain(&mut client).len(), 1);
    assert_eq!(client.next_deadline(), Some(at(2000)));
    client.on_deadline(at(62_002)).unwrap();
    assert_eq!(client.state(), TunnelState::TimedOut);
    assert_eq!(events(&mut client), [TunnelEvent::TimedOut]);
    assert!(client.next_deadline().is_none());
    client.on_deadline(at(70_000)).unwrap();
    assert!(drain(&mut client).is_empty());
    assert!(client.send_datagram(1, 2, &[]).is_err());
    server.send_datagram(1, 2, &[]).unwrap();
    client
        .on_datagram(&drain(&mut server)[0], at(70_001))
        .unwrap();
    assert!(
        events(&mut client).is_empty(),
        "a timed-out tunnel ignores traffic"
    );
}

#[test]
fn datagrams_cross_the_tunnel_with_their_ports() {
    let (mut client, mut server) = pair();
    events(&mut server);
    client.send_datagram(32769, 1968, b"rtp").unwrap();
    deliver(&mut client, &mut server, at(10));
    assert_eq!(
        events(&mut server),
        [TunnelEvent::Datagram {
            source_port: 32769,
            destination_port: 1968,
            payload: b"rtp".to_vec()
        }]
    );
}

#[test]
fn a_disconnect_is_acknowledged_and_closes_both_ends() {
    let (mut client, mut server) = pair();
    events(&mut client);
    events(&mut server);
    client.disconnect().unwrap();
    assert_eq!(client.state(), TunnelState::Disconnecting);
    client.on_deadline(at(1000)).unwrap();
    let sent = drain(&mut client);
    assert_eq!(sent.len(), 2);
    for d in &sent {
        let p = GrePacket::parse(d).unwrap();
        let payload = TunnelPayload::parse_for(p.header.protocol_type, p.body).unwrap();
        assert!(payload.keep_alive().unwrap().capabilities.disconnect);
    }
    server.on_datagram(&sent[0], at(1001)).unwrap();
    assert_eq!(server.state(), TunnelState::Closed);
    assert!(events(&mut server).contains(&TunnelEvent::Disconnected));
    let acks = drain(&mut server);
    assert_eq!(acks.len(), 3);
    client.on_datagram(&acks[0], at(1002)).unwrap();
    assert_eq!(client.state(), TunnelState::Closed);
    assert!(events(&mut client).contains(&TunnelEvent::Disconnected));
    assert!(drain(&mut client).is_empty());
    client.disconnect().unwrap();
    assert!(drain(&mut client).is_empty());
}

fn wire(header: GreHeader, payload: &[u8]) -> Vec<u8> {
    let mut w = header.try_to_bytes().unwrap();
    w.extend_from_slice(payload);
    w
}

#[test]
fn unusable_packets_are_discarded_but_keep_the_tunnel_alive() {
    let (_, mut server) = pair();
    events(&mut server);
    let vsf = GreHeader::new(ProtocolType::Vsf, RistVersion::CURRENT);
    let cases = [
        (
            wire(
                GreHeader::new(ProtocolType::Eapol, RistVersion::CURRENT),
                &[1, 0, 0, 0],
            ),
            ProtocolType::Eapol,
            DiscardReason::Unsupported,
        ),
        (
            wire(vsf, &[0, 0, 0x80, 0x02, 0, 0]),
            ProtocolType::Vsf,
            DiscardReason::Unsupported,
        ),
        (
            wire(vsf, &[0, 0, 0x80]),
            ProtocolType::Vsf,
            DiscardReason::Malformed,
        ),
        (
            {
                let mut b = wire(vsf, &[0, 0, 0x80, 0, 1, 2, 3, 4, 5, 6, 0, 0]);
                b[1] |= 0x38;
                b
            },
            ProtocolType::Vsf,
            DiscardReason::UnknownVersion,
        ),
        (
            wire(
                vsf.with_sequence(TunnelSeq::new(1))
                    .with_nonce(rist_runtime::tunnel::Nonce::new(5), Default::default()),
                &[9; 8],
            ),
            ProtocolType::Vsf,
            DiscardReason::Encrypted,
        ),
    ];
    for (i, (bytes, protocol_type, reason)) in cases.into_iter().enumerate() {
        server.on_datagram(&bytes, at(30_000 + i as u64)).unwrap();
        assert_eq!(
            events(&mut server),
            [TunnelEvent::Discarded {
                protocol_type,
                reason
            }],
            "case {i}"
        );
    }
    server.on_deadline(at(60_002)).unwrap();
    assert_eq!(
        server.state(),
        TunnelState::Up,
        "discarded traffic still counts"
    );
    server
        .on_datagram(
            &wire(
                GreHeader::new(ProtocolType::Ipv4, RistVersion::CURRENT),
                &[0x45],
            ),
            at(60_003),
        )
        .unwrap();
    assert_eq!(events(&mut server), [TunnelEvent::FullDatagram(vec![0x45])]);
    assert!(matches!(
        server.on_datagram(&[0], at(60_004)),
        Err(Error::BufferTooShort(_))
    ));
}

#[test]
fn a_legacy_keep_alive_is_read_and_the_json_kept() {
    let (_, mut server) = pair();
    events(&mut server);
    let mut caps = Capabilities::default();
    caps.json = true;
    let body = rist_runtime::tunnel::KeepAlive {
        mac: MacAddress::new([9; 6]),
        capabilities: caps,
        json: r#"{"routing":false}"#,
    }
    .try_to_bytes()
    .unwrap();
    let header = GreHeader::new(ProtocolType::LegacyKeepAlive, RistVersion::Tr2021);
    server.on_datagram(&wire(header, &body), at(5)).unwrap();
    assert_eq!(
        events(&mut server),
        [TunnelEvent::KeepAlive {
            mac: MacAddress::new([9; 6]),
            capabilities: caps,
            json: r#"{"routing":false}"#.into()
        }]
    );
}

#[test]
fn timings_outside_5_6_2_are_refused() {
    let bad = [
        TunnelTimings::tr06_2().with_keep_alive_interval(Duration::from_millis(999)),
        TunnelTimings::tr06_2().with_keep_alive_interval(Duration::from_secs(11)),
        TunnelTimings::tr06_2().with_startup_burst(2),
        TunnelTimings::tr06_2().with_startup_burst(11),
    ];
    for t in bad {
        let c = TunnelConfig::new(Role::Client, MacAddress::new([0; 6]), t);
        assert!(Tunnel::new(c).is_err(), "{t:?}");
    }
    let ok = TunnelTimings::tr06_2()
        .with_keep_alive_interval(Duration::from_secs(10))
        .with_timeout(Duration::from_secs(5))
        .with_startup_burst(10);
    let mut t = Tunnel::new(TunnelConfig::new(Role::Client, MacAddress::new([0; 6]), ok)).unwrap();
    t.start(at(0)).unwrap();
    assert_eq!(drain(&mut t).len(), 10);
    assert_eq!(t.next_deadline(), Some(at(5000)));
    assert_eq!(
        labels(),
        ["client", "server", "up", "timed out", "malformed"]
    );
}

fn labels() -> Vec<String> {
    vec![
        Role::Client.to_string(),
        Role::Server.to_string(),
        TunnelState::Up.to_string(),
        TunnelState::TimedOut.to_string(),
        DiscardReason::Malformed.to_string(),
    ]
}

#[test]
fn capabilities_and_initial_sequence_are_the_callers() {
    let mut caps = Capabilities::default();
    caps.bonding = true;
    let c = config(Role::Client)
        .with_capabilities(caps)
        .with_initial_sequence(TunnelSeq::new(u32::MAX));
    let mut t = Tunnel::new(c).unwrap();
    t.start(at(0)).unwrap();
    let sent = drain(&mut t);
    let seqs: Vec<u32> = sent
        .iter()
        .map(|d| GrePacket::parse(d).unwrap().header.sequence.unwrap().get())
        .collect();
    assert_eq!(seqs, [u32::MAX, 0, 1], "a clear tunnel wraps freely");
    let p = GrePacket::parse(&sent[0]).unwrap();
    let ka = TunnelPayload::parse_for(p.header.protocol_type, p.body).unwrap();
    assert!(ka.keep_alive().unwrap().capabilities.bonding);
}

#[test]
fn an_announced_nonce_is_sent_in_the_clear() {
    let (mut client, mut server) = pair();
    events(&mut server);
    client
        .announce_nonce(rist_runtime::tunnel::Nonce::new(77))
        .unwrap();
    let sent = drain(&mut client);
    let p = GrePacket::parse(&sent[0]).unwrap();
    assert_eq!(p.header.sequence, None);
    assert_eq!(p.header.nonce, None);
    assert!(matches!(
        TunnelPayload::parse_for(p.header.protocol_type, p.body).unwrap(),
        TunnelPayload::Vsf(VsfPacket::FutureNonce(_))
    ));
    server.on_datagram(&sent[0], at(9)).unwrap();
    assert_eq!(
        events(&mut server),
        [TunnelEvent::FutureNonce(rist_runtime::tunnel::Nonce::new(
            77
        ))]
    );
    let mut idle = Tunnel::new(config(Role::Server)).unwrap();
    assert!(
        idle.announce_nonce(rist_runtime::tunnel::Nonce::new(1))
            .is_err()
    );
}

#[cfg(feature = "psk")]
mod psk {
    use super::*;
    use rist_runtime::tunnel::endpoint::PskConfig;
    use rist_runtime::tunnel::psk::Passphrase;
    use rist_runtime::tunnel::{Nonce, PskKeyLength};

    fn psk_config(role: Role, nonce: u32) -> TunnelConfig {
        config(role).with_psk(
            PskConfig::new(
                Passphrase::new(b"shared"),
                Nonce::new(nonce),
                PskKeyLength::Aes256,
            )
            .unwrap(),
        )
    }

    #[test]
    fn a_psk_tunnel_encrypts_both_ways() {
        let mut client = Tunnel::new(psk_config(Role::Client, 0x11)).unwrap();
        let mut server = Tunnel::new(psk_config(Role::Server, 0x22)).unwrap();
        client.start(at(0)).unwrap();
        let burst = drain(&mut client);
        let h = GrePacket::parse(&burst[0]).unwrap().header;
        assert_eq!(h.nonce, Some(Nonce::new(0x11)));
        assert_eq!(h.key_length, PskKeyLength::Aes256);
        for d in &burst {
            server.on_datagram(d, at(1)).unwrap();
        }
        assert!(
            events(&mut server)
                .iter()
                .any(|e| matches!(e, TunnelEvent::KeepAlive { .. }))
        );
        server.send_datagram(1969, 32768, b"rtcp").unwrap();
        deliver(&mut server, &mut client, at(2));
        assert!(events(&mut client).contains(&TunnelEvent::Datagram {
            source_port: 1969,
            destination_port: 32768,
            payload: b"rtcp".to_vec()
        }));
    }

    #[test]
    fn psk_rules_discard_clear_and_wrongly_keyed_packets() {
        let mut server = Tunnel::new(psk_config(Role::Server, 0x22)).unwrap();
        let clear = Tunnel::new(config(Role::Client));
        let mut clear = clear.unwrap();
        clear.start(at(0)).unwrap();
        server.on_datagram(&drain(&mut clear)[0], at(1)).unwrap();
        assert!(events(&mut server).contains(&TunnelEvent::Discarded {
            protocol_type: ProtocolType::Vsf,
            reason: DiscardReason::NotEncrypted
        }));
        let insecure = wire(
            GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2020)
                .with_sequence(TunnelSeq::new(0))
                .with_nonce(Nonce::new(3), PskKeyLength::Aes128),
            &[0; 12],
        );
        server.on_datagram(&insecure, at(2)).unwrap();
        assert_eq!(
            events(&mut server),
            [TunnelEvent::Discarded {
                protocol_type: ProtocolType::Vsf,
                reason: DiscardReason::Malformed
            }]
        );
        let mut client = Tunnel::new(psk_config(Role::Client, 0x11)).unwrap();
        client.start(at(0)).unwrap();
        client.announce_nonce(Nonce::new(0x33)).unwrap();
        let announced = drain(&mut client).pop().unwrap();
        server.on_datagram(&announced, at(3)).unwrap();
        assert_eq!(
            events(&mut server),
            [TunnelEvent::FutureNonce(Nonce::new(0x33))]
        );
    }

    #[test]
    fn the_sequence_may_not_wrap_under_one_nonce() {
        let c = psk_config(Role::Client, 0x11).with_initial_sequence(TunnelSeq::new(u32::MAX - 1));
        let mut t = Tunnel::new(c).unwrap();
        t.start(at(0)).unwrap_err();
        assert_eq!(drain(&mut t).len(), 2);
        assert!(matches!(
            t.send_datagram(1, 2, &[]),
            Err(Error::InvalidField(_))
        ));
        assert!(t.rekey(Nonce::new(0)).is_err());
        t.rekey(Nonce::new(0x44)).unwrap();
        t.send_datagram(1, 2, &[]).unwrap();
        let sent = drain(&mut t);
        let p = GrePacket::parse(&sent[0]).unwrap();
        assert_eq!(p.header.sequence, Some(TunnelSeq::new(0)));
        assert_eq!(p.header.nonce, Some(Nonce::new(0x44)));
        let mut plain = Tunnel::new(config(Role::Client)).unwrap();
        assert!(plain.rekey(Nonce::new(5)).is_err());
        assert!(
            PskConfig::new(Passphrase::new(b"x"), Nonce::new(0), PskKeyLength::Aes128).is_err()
        );
    }
}
