#![cfg(feature = "std")]

use broadcast_core::stage::Instant;
use compliance_probe::trunk_bridge::TrunkBridge;
use compliance_probe::{PcrLimits, Probe};
use media_plane::{ByteTap, TapPoint};
use test_alloc::ThreadCapped;

#[global_allocator]
static ALLOC: ThreadCapped<{ usize::MAX }> = ThreadCapped::new();

fn chunk(junk: bool) -> bytes::Bytes {
    let mut bytes = Vec::new();
    for _ in 0..6 {
        let mut packet = [0xFFu8; 188];
        packet[..4].copy_from_slice(&[0x47, 0x1F, 0xFF, 0x10]);
        bytes.extend_from_slice(&packet);
    }
    if junk {
        bytes.push(0);
    }
    bytes::Bytes::from(bytes)
}

fn growth(cycles: usize, junk: bool) -> usize {
    let mut probe = Probe::new(
        core::num::NonZeroUsize::new(1024).unwrap(),
        PcrLimits::for_profile(broadcast_core::Profile::Headend),
    );
    let mut bridge = TrunkBridge::default();
    let mut tap = ByteTap::new(TapPoint::Wire, 64).unwrap();
    let payload = chunk(junk);
    let mut base = 0;
    for index in 0..cycles + 1_000 {
        if index == 1_000 {
            base = ThreadCapped::<{ usize::MAX }>::live();
        }
        tap.record(payload.clone(), Instant::from_millis(index as u64));
        probe.drain_byte_tap(&mut bridge, &mut tap, Instant::ZERO);
    }
    ThreadCapped::<{ usize::MAX }>::live().saturating_sub(base)
}

#[test]
fn trunk_bridge_does_not_retain_resync_losses() {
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
