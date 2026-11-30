//! The caller's `max_prefix` ends the read-more loop: a 10-byte ID3 header declaring 256 MiB must
//! not make a loop read 256 MiB.

use container_probe::{DEFAULT_BUDGET, Probe, probe_with_budget, probe_within};

const MAX_PREFIX: usize = 1 << 20;

fn id3_declaring_256_mib() -> Vec<u8> {
    let mut header = b"ID3\x04\x00\x00".to_vec();
    header.extend([0x7F, 0x7F, 0x7F, 0x7F]);
    header.extend(core::iter::repeat_n(0x20, 4096));
    header
}

#[test]
fn a_need_past_max_prefix_is_unknown_not_insufficient() {
    let header = id3_declaring_256_mib();
    let Probe::Insufficient { need_at_least, .. } = probe_with_budget(&header, DEFAULT_BUDGET)
    else {
        panic!("an ID3 header with nothing after it is a read-more");
    };
    assert!(need_at_least > MAX_PREFIX, "{need_at_least}");
    assert_eq!(
        probe_within(&header, DEFAULT_BUDGET, MAX_PREFIX),
        Probe::Unknown
    );
}

#[test]
fn a_need_within_max_prefix_stays_insufficient() {
    let header = id3_declaring_256_mib();
    assert!(matches!(
        probe_within(&header, DEFAULT_BUDGET, usize::MAX),
        Probe::Insufficient { .. }
    ));
}
