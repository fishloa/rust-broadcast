//! Allocation bound for the repeated H.264 slice-header peeks a demuxer makes
//! while classifying every access unit.

use broadcast_bitstream::nal::{NalCodec, access_unit_is_rap, avc_slice_pps_id};
use test_alloc::ThreadCounting;

#[global_allocator]
static ALLOC: ThreadCounting = ThreadCounting::new();

const IDR_NAL: [u8; 4] = [0x65, 0x88, 0x84, 0x00];
const PREFIX: [u8; 4] = [0, 0, 0, 1];
const ACCESS_UNITS: usize = 128;
const PEEK_ALLOC_BUDGET: usize = 16;

#[test]
fn slice_header_peeks_do_not_allocate_per_access_unit() {
    let mut au = PREFIX.to_vec();
    au.extend_from_slice(&IDR_NAL);
    let (_, snapshot) = ThreadCounting::measure(|| {
        for _ in 0..ACCESS_UNITS {
            assert_eq!(avc_slice_pps_id(&IDR_NAL), Some(0));
            assert!(access_unit_is_rap(NalCodec::Avc, &au, false));
        }
    });
    assert!(
        snapshot.allocs <= PEEK_ALLOC_BUDGET,
        "{} allocations for {ACCESS_UNITS} slice-header peeks; the RBSP prefixes fit on the stack",
        snapshot.allocs
    );
}
