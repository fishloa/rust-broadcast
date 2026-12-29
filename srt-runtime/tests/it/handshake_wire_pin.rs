//! Every handshake packet each role puts on the wire, byte for byte, so a
//! refactor of how the packets are assembled cannot change what is sent.

use core::time::Duration;

use srt_runtime::HandshakeConfig;
use srt_runtime::caller::CallerHandshake;
use srt_runtime::handshake_sm::{ConnectionNonce, HandshakeOutput};
use srt_runtime::listener::ListenerHandshake;
use srt_runtime::packet::{ControlPacket, EncryptionField};
use srt_runtime::rendezvous::RendezvousHandshake;

const NONCE: [u8; 16] = [0x4E; 16];
const LISTENER_COOKIE: u32 = 0xC0FF_EE42;
const ROUNDS: usize = 4;
const CALLER_LISTENER_WIRE: [(&str, &str); 5] = [
    (
        "caller induction",
        "8000000000000000000003e800000000000000040000000212345678000005dc0000200000000001aaaa00010000000000000000000000000000000000000001",
    ),
    (
        "listener induction",
        "8000000000000000000007d0aaaa00010000000500044a1712345678000005dc0000200000000001bbbb0002c0ffee4200000000000000000000000000000002",
    ),
    (
        "caller conclusion",
        "8000000000000000000003e800000000000000050004000512345678000005dc00002000ffffffffaaaa0001c0ffee420000000000000000000000000000000100010003010500000000003f00780078000500026576696c6e69702f",
    ),
    (
        "listener conclusion",
        "8000000000000000000007d0aaaa0001000000050004000112345678000005dc00002000ffffffffbbbb0002000000000000000000000000000000000000000200020003010500000000003f00780078",
    ),
    (
        "listener rejection",
        "800000000000000000000bb8aaaa0001000000050000000000000000000005dc00002000000003ecbbbb00030000000000000000000000000000000000000003",
    ),
];

const RENDEZVOUS_WIRE: [(&str, &str); 10] = [
    (
        "wave a",
        "800000000000000000000fa000000000000000050004000012345678000005dc000020000000000011111111aaaa000200000000000000000000000000000004",
    ),
    (
        "wave b",
        "80000000000000000000138800000000000000050004000012345678000005dc0000200000000000222222221111000100000000000000000000000000000005",
    ),
    (
        "round 0 a",
        "800000000000000000000fa022222222000000050004000012345678000005dc00002000ffffffff11111111aaaa000200000000000000000000000000000004",
    ),
    (
        "round 0 b",
        "80000000000000000000138811111111000000050004000512345678000005dc00002000ffffffff22222222111100010000000000000000000000000000000500010003010500000000003f00780078000500026576696c6e69702f",
    ),
    (
        "round 1 a",
        "800000000000000000000fa022222222000000050004000112345678000005dc00002000ffffffff11111111aaaa00020000000000000000000000000000000400020003010500000000003f00780078",
    ),
    (
        "round 1 b",
        "80000000000000000000138811111111000000050004000512345678000005dc00002000ffffffff22222222111100010000000000000000000000000000000500010003010500000000003f00780078000500026576696c6e69702f",
    ),
    (
        "round 2 a",
        "800000000000000000000fa022222222000000050004000112345678000005dc00002000ffffffff11111111aaaa00020000000000000000000000000000000400020003010500000000003f00780078",
    ),
    (
        "round 2 b",
        "80000000000000000000138811111111000000050000000012345678000005dc00002000fffffffe222222221111000100000000000000000000000000000005",
    ),
    (
        "round 3 a",
        "800000000000000000000fa022222222000000050000000012345678000005dc00002000fffffffe11111111aaaa000200000000000000000000000000000004",
    ),
    (
        "round 3 b",
        "80000000000000000000138811111111000000050000000012345678000005dc00002000fffffffe222222221111000100000000000000000000000000000005",
    ),
];

const OTHER_COOKIE: u32 = 0x0BAD_C00C;

fn config(local_ip_tail: u32) -> HandshakeConfig {
    crate::handshake_config()
        .with_initial_seq_number(0x1234_5678)
        .with_encryption_field(EncryptionField::Aes256)
        .with_local_ip([0, 0, 0, local_ip_tail])
        .with_stream_id(Some("live/pin".into()))
}

fn sent(outputs: Vec<HandshakeOutput>) -> Vec<u8> {
    outputs
        .into_iter()
        .find_map(|o| match o {
            HandshakeOutput::Send(bytes) => Some(bytes),
            _ => None,
        })
        .expect("a Send output")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn feed_caller(c: &mut CallerHandshake, bytes: &[u8]) -> Vec<u8> {
    sent(
        c.feed(&ControlPacket::parse(bytes).expect("parse"))
            .expect("caller feed"),
    )
}

fn feed_listener(l: &mut ListenerHandshake, bytes: &[u8]) -> Vec<u8> {
    sent(
        l.feed(&ControlPacket::parse(bytes).expect("parse"))
            .expect("listener feed"),
    )
}

fn caller_listener_transcript() -> Vec<(&'static str, Vec<u8>)> {
    let mut caller = CallerHandshake::new(0xAAAA_0001, config(1), ConnectionNonce::new(NONCE));
    let mut listener = ListenerHandshake::new(0xBBBB_0002, LISTENER_COOKIE, config(2));
    let mut other = ListenerHandshake::new(0xBBBB_0003, OTHER_COOKIE, config(3));
    caller.set_elapsed(Duration::from_micros(1_000));
    listener.set_elapsed(Duration::from_micros(2_000));
    other.set_elapsed(Duration::from_micros(3_000));

    let caller_induction = caller.start().expect("start");
    let listener_induction = feed_listener(&mut listener, &caller_induction);
    let caller_conclusion = feed_caller(&mut caller, &listener_induction);
    let listener_conclusion = feed_listener(&mut listener, &caller_conclusion);
    feed_listener(&mut other, &caller_induction);
    let rejection = feed_listener(&mut other, &caller_conclusion);

    vec![
        ("caller induction", caller_induction),
        ("listener induction", listener_induction),
        ("caller conclusion", caller_conclusion),
        ("listener conclusion", listener_conclusion),
        ("listener rejection", rejection),
    ]
}

fn rendezvous_transcript() -> Vec<(String, Vec<u8>)> {
    let mut a = RendezvousHandshake::new(
        0x1111_1111,
        0xAAAA_0002,
        config(4),
        ConnectionNonce::new(NONCE),
    );
    let mut b = RendezvousHandshake::new(
        0x2222_2222,
        0x1111_0001,
        config(5),
        ConnectionNonce::new(NONCE),
    );
    a.set_elapsed(Duration::from_micros(4_000));
    b.set_elapsed(Duration::from_micros(5_000));

    let mut log = Vec::new();
    let mut to_b = vec![a.start().expect("a start")];
    let mut to_a = vec![b.start().expect("b start")];
    log.push(("wave a".to_owned(), to_b[0].clone()));
    log.push(("wave b".to_owned(), to_a[0].clone()));
    for round in 0..ROUNDS {
        let mut next_to_a = Vec::new();
        let mut next_to_b = Vec::new();
        for bytes in to_a.drain(..) {
            for out in a
                .feed(&ControlPacket::parse(&bytes).expect("parse"))
                .expect("a feed")
            {
                if let HandshakeOutput::Send(sent) = out {
                    log.push((format!("round {round} a"), sent.clone()));
                    next_to_b.push(sent);
                }
            }
        }
        for bytes in to_b.drain(..) {
            for out in b
                .feed(&ControlPacket::parse(&bytes).expect("parse"))
                .expect("b feed")
            {
                if let HandshakeOutput::Send(sent) = out {
                    log.push((format!("round {round} b"), sent.clone()));
                    next_to_a.push(sent);
                }
            }
        }
        to_a = next_to_a;
        to_b = next_to_b;
    }
    log
}

fn named_hex<N: AsRef<str>>(transcript: Vec<(N, Vec<u8>)>) -> Vec<(String, String)> {
    transcript
        .into_iter()
        .map(|(name, bytes)| (name.as_ref().to_owned(), hex(&bytes)))
        .collect()
}

fn expected(table: &[(&str, &str)]) -> Vec<(String, String)> {
    table
        .iter()
        .map(|(name, hex)| ((*name).to_owned(), (*hex).to_owned()))
        .collect()
}

#[test]
fn caller_and_listener_packets_are_pinned() {
    assert_eq!(
        named_hex(caller_listener_transcript()),
        expected(&CALLER_LISTENER_WIRE)
    );
}

#[test]
fn rendezvous_packets_are_pinned() {
    assert_eq!(
        named_hex(rendezvous_transcript()),
        expected(&RENDEZVOUS_WIRE)
    );
}
