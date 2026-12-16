use core::time::Duration;
use media_doctor::{WatchLimits, WatchState};
use test_alloc::ThreadCapped;

#[global_allocator]
static ALLOC: ThreadCapped<{ usize::MAX }> = ThreadCapped::new();

fn null_packet() -> [u8; 188] {
    let mut packet = [0xFFu8; 188];
    packet[..4].copy_from_slice(&[0x47, 0x1F, 0xFF, 0x10]);
    packet
}

fn datagram(junk: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    for _ in 0..6 {
        bytes.extend_from_slice(&null_packet());
    }
    if junk {
        bytes.push(0);
    }
    bytes
}

fn growth(cycles: usize, junk: bool) -> usize {
    let mut watch = WatchState::new(WatchLimits::for_profile(broadcast_core::Profile::Headend));
    let payload = datagram(junk);
    for index in 0..1_000 {
        watch.feed_datagram(&payload, Duration::from_millis(index as u64));
    }
    let base = ThreadCapped::<{ usize::MAX }>::live();
    for index in 0..cycles {
        watch.feed_datagram(&payload, Duration::from_millis(1_000 + index as u64));
    }
    ThreadCapped::<{ usize::MAX }>::live().saturating_sub(base)
}

#[test]
fn watch_state_does_not_retain_resync_losses() {
    let cycles = 20_000;
    let clean = growth(cycles, false);
    let lossy = growth(cycles, true);
    assert_eq!(
        clean, 0,
        "clean input retained {clean} bytes over {cycles} chunks"
    );
    assert!(
        lossy < 1 << 16,
        "clean growth {clean} bytes, lossy growth {lossy} bytes over {cycles} chunks"
    );
}
