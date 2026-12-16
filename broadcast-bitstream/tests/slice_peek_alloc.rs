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

use broadcast_bitstream::slice_header::{AvcParamSets, AvcPicture};
use test_fixtures::bits::BitWriter;

fn nal(ref_idc: u8, kind: u8, rbsp: Vec<u8>) -> Vec<u8> {
    let mut out = vec![(ref_idc << 5) | kind];
    out.extend_from_slice(&rbsp);
    out
}

fn sps_nal() -> Vec<u8> {
    let mut writer = BitWriter::new();
    writer.u(8, 77).u(8, 0).u(8, 30);
    writer.ue(0).ue(0).ue(2).ue(1);
    writer.u(1, 0).ue(3).ue(1).u(1, 1).u(1, 1).u(1, 0).u(1, 0);
    nal(3, 7, writer.trailing())
}

fn pps_nal() -> Vec<u8> {
    let mut writer = BitWriter::new();
    writer.ue(0).ue(0).u(1, 0).u(1, 0).ue(0).ue(0).ue(0);
    writer.u(1, 1).u(2, 1).se(0).se(0).se(0);
    writer.u(1, 1).u(1, 0).u(1, 0);
    nal(3, 8, writer.trailing())
}

fn slice_nal() -> Vec<u8> {
    let mut writer = BitWriter::new();
    writer.ue(0).ue(7).ue(0).u(4, 0).u(1, 0).u(6, 0);
    writer.u(1, 0).ue(1);
    writer.u(8, 0xA5).u(8, 0x5A);
    nal(2, 1, writer.trailing())
}

/// Review round 2 (#4949): the fourth slice-header site (the full prefix
/// walk in `parse_slice`/`classify_slice`) must not allocate per AU either.
#[test]
fn cached_slice_parses_do_not_allocate_per_access_unit() {
    let mut sets = AvcParamSets::new();
    sets.observe_nal(&sps_nal());
    sets.observe_nal(&pps_nal());
    let slice = slice_nal();
    let mut au = PREFIX.to_vec();
    au.extend_from_slice(&slice);
    let (_, snapshot) = ThreadCounting::measure(|| {
        for _ in 0..ACCESS_UNITS {
            assert!(sets.parse_slice(&slice).is_some());
            assert_eq!(sets.classify_au(&au), AvcPicture::Frame);
        }
    });
    assert!(
        snapshot.allocs <= PEEK_ALLOC_BUDGET,
        "{} allocations for {ACCESS_UNITS} cached slice parses; the header must stay inline",
        snapshot.allocs
    );
}
