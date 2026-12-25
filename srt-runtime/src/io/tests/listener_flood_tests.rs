use super::adapter_tests::{induction_bytes, listener_conclusion, test_core};
use super::*;

fn spoofed_source(i: u32) -> std::net::SocketAddr {
    let [_, b, c, d] = i.to_be_bytes();
    std::net::SocketAddr::from(([127, b, c, d.max(1)], 9))
}

async fn answer_flood(core: &mut ListenerCore, sources: u32) {
    for i in 0..sources {
        let src = spoofed_source(i);
        let _ = core.handle_datagram(src, &induction_bytes(i));
        let _ = core.flush_for_peer(src).await;
    }
}

fn answer_flood_unsent(core: &mut ListenerCore, sources: u32) {
    for i in 0..sources {
        let src = spoofed_source(i);
        let _ = core.handle_datagram(src, &induction_bytes(i));
        drop(core.take_queued(&src));
    }
}

#[tokio::test]
async fn induction_flood_leaves_no_per_source_queue_behind() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    answer_flood(&mut core, 2_000).await;
    assert_eq!(
        core.outbound_queue.len(),
        0,
        "queues kept for spoofed sources"
    );
    assert_eq!(core.pending.len(), 0);
    assert_eq!(core.recent_accepts.len(), 0);
}

#[tokio::test]
async fn handshakes_complete_during_and_after_a_million_source_flood() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let honest = std::net::SocketAddr::from(([203, 0, 113, 9], 4000));
    let conclusion = listener_conclusion(&mut core, honest, 7);
    answer_flood_unsent(&mut core, 500_000);
    core.handle_datagram(honest, &conclusion)
        .expect("a handshake begun before the flood still completes");
    assert!(core.pending.contains_key(&honest));
    answer_flood_unsent(&mut core, 500_000);
    assert_eq!(
        core.outbound_queue.len(),
        1,
        "only the honest caller's reply remains"
    );
    let fresh = std::net::SocketAddr::from(([203, 0, 113, 10], 4001));
    let conclusion = listener_conclusion(&mut core, fresh, 8);
    core.handle_datagram(fresh, &conclusion)
        .expect("a handshake begun after the flood completes");
    assert!(core.pending.contains_key(&fresh));
}

fn encrypted(passphrase: &[u8]) -> HandshakeConfig {
    HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        .with_encryption_field(EncryptionField::Aes256)
        .with_crypto(Some(crate::test_support::test_crypto(passphrase)))
}

/// A CONCLUSION `src` may send, its Salt drawn from `nonce`.
fn key_request(
    core: &mut ListenerCore,
    src: std::net::SocketAddr,
    passphrase: &[u8],
    nonce: u16,
) -> Vec<u8> {
    let mut id = [0u8; 16];
    id[..2].copy_from_slice(&nonce.to_be_bytes());
    let mut caller = CallerHandshake::new(
        9,
        encrypted(passphrase),
        crate::handshake_sm::ConnectionNonce::new(id),
    );
    let induction = caller.start().expect("induction");
    core.handle_datagram(src, &induction).expect("answered");
    let answer = core.take_queued(&src).pop_back().expect("an answer");
    caller
        .feed_bytes(&answer)
        .expect("caller feed")
        .into_iter()
        .find_map(|output| match output {
            HandshakeOutput::Send(bytes) => Some(bytes),
            _ => None,
        })
        .expect("a CONCLUSION")
}

fn connects(core: &mut ListenerCore, src: std::net::SocketAddr, nonce: u16) -> bool {
    let request = key_request(core, src, b"right-passphrase", nonce);
    core.handle_datagram(src, &request).is_ok() && core.pending.contains_key(&src)
}

/// #5187: the same wrong key request costs one derivation however often it is
/// sent, and whatever other callers ask for in between.
#[tokio::test(start_paused = true)]
async fn a_replayed_key_request_is_derived_once() {
    let mut core = test_core(encrypted(b"right-passphrase")).await;
    let flood = std::net::SocketAddr::from(([203, 0, 113, 9], 4000));
    let wrong = key_request(&mut core, flood, b"wrong-passphrase", 0);
    for i in 1..=20u16 {
        for _ in 0..50 {
            assert!(core.handle_datagram(flood, &wrong).is_err());
            assert_eq!(core.take_queued(&flood).len(), 1, "a refusal, each time");
        }
        assert!(connects(
            &mut core,
            std::net::SocketAddr::from(([203, 0, 113, 10], 4000 + i)),
            i
        ));
        tokio::time::advance(crate::test_support::DEFAULT_KEY_FAILURE_WINDOW).await;
    }
    assert_eq!(core.kek_cache.derivations(), 1 + 20);
}

/// #5187: a socket that asks with a new Salt each time gets one derivation a
/// window, and a caller behind the same address still connects.
#[tokio::test(start_paused = true)]
async fn a_socket_with_a_wrong_passphrase_gets_one_derivation_a_window() {
    let mut core = test_core(encrypted(b"right-passphrase")).await;
    let flood = std::net::SocketAddr::from(([203, 0, 113, 9], 4000));
    for window in 1..=3u16 {
        for i in 0..100 {
            let wrong = key_request(&mut core, flood, b"wrong-passphrase", window * 1000 + i);
            let _ = core.handle_datagram(flood, &wrong);
        }
        let honest = std::net::SocketAddr::from(([203, 0, 113, 9], 5000 + window));
        assert!(connects(&mut core, honest, window));
        assert_eq!(core.kek_cache.derivations(), 2 * u64::from(window));
        tokio::time::advance(crate::test_support::DEFAULT_KEY_FAILURE_WINDOW).await;
    }
    assert_eq!(core.key_requests_refused.load(Ordering::Relaxed), 3 * 99);
}

/// #5187: one address with many sockets stays inside its limit and takes
/// nothing from another; its own next window is open again.
#[tokio::test(start_paused = true)]
async fn an_address_with_a_wrong_passphrase_stays_inside_its_limit() {
    let mut core = test_core(encrypted(b"right-passphrase")).await;
    let limit = crate::test_support::DEFAULT_KEY_FAILURES_PER_PEER;
    for port in 0..200u16 {
        let flood = std::net::SocketAddr::from(([203, 0, 113, 9], 4000 + port));
        let wrong = key_request(&mut core, flood, b"wrong-passphrase", port);
        let _ = core.handle_datagram(flood, &wrong);
    }
    assert_eq!(core.kek_cache.derivations(), limit as u64);
    let other = std::net::SocketAddr::from(([203, 0, 113, 10], 4000));
    assert!(connects(&mut core, other, 1000));
    let same = std::net::SocketAddr::from(([203, 0, 113, 9], 6000));
    assert!(!connects(&mut core, same, 1001));
    tokio::time::advance(crate::test_support::DEFAULT_KEY_FAILURE_WINDOW).await;
    assert!(connects(&mut core, same, 1001));
}
