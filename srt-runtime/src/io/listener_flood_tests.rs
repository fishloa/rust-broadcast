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
