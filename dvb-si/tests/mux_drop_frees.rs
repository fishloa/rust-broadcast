//! A scheduled section is freed with its `SiMux`: the mux used to leak each
//! registered section's payload (found as a LeakSanitizer report by the
//! `ts_remux` fuzz target).

use std::num::NonZeroUsize;

use dvb_si::mux::{SiMux, SiMuxLimits};
use test_alloc::ThreadCounting;

#[global_allocator]
static A: ThreadCounting = ThreadCounting::new();

#[test]
fn dropping_a_mux_frees_every_scheduled_section() {
    let ((), snap) = ThreadCounting::measure(|| {
        let pat = test_fixtures::psi::long_section(0x00, 1, 0, 0, &[0x01, 0x02, 0x03, 0x04]);
        let nit = test_fixtures::psi::long_section(0x40, 1, 0, 0, &[0x01, 0x02, 0x03]);
        let mut mux = SiMux::new(
            SiMuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_rejected(NonZeroUsize::MIN),
        );
        mux.upsert_pat(pat).expect("scheduled section");
        mux.upsert_nit(nit).expect("scheduled section");
        assert!(!mux.poll(broadcast_core::stage::Instant::ZERO).is_empty());
    });
    assert_eq!(
        snap.allocs, snap.deallocs,
        "{} allocations, {} frees",
        snap.allocs, snap.deallocs
    );
}
