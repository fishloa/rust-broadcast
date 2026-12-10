//! A CAT that changes bytes without a version bump must not be ignored.

use broadcast_core::traits::Serialize;
use dvb_si::descriptors::DescriptorLoop;
use dvb_si::descriptors::ca::CaDescriptor;
use dvb_si::tables::cat::CatSection;
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::pid::Pid;
use test_fixtures as fx;
use ts_remux::{InputId, Selection};

use crate::support::{config, input, read_si, run_free};

fn cat_packets(ca_pid: u16) -> Vec<[u8; 188]> {
    let descriptor = CaDescriptor::new(0x0B00, Pid::from_const(ca_pid), &[])
        .try_to_bytes()
        .expect("CA descriptor");
    let section = CatSection::new(0, true, 0, 0, DescriptorLoop::new(&descriptor))
        .try_to_bytes()
        .expect("CAT serializes");
    SectionPacketiser::new(Pid::from_const(1))
        .packetise(&[&section])
        .into_iter()
        .map(|packet| {
            let mut bytes = [0u8; 188];
            bytes.copy_from_slice(&packet);
            bytes
        })
        .collect()
}

#[test]
fn cat_content_change_without_version_bump_is_accepted() {
    let mut stream = fx::read("ts/gulli-opengop.ts");
    for packet in cat_packets(0x1F10) {
        stream.extend_from_slice(&packet);
    }
    for packet in cat_packets(0x1F11) {
        stream.extend_from_slice(&packet);
    }

    let run = run_free(
        config(38_000_000),
        vec![(InputId::new(0), input(Selection::All), stream)],
    );
    let cat_pids = read_si(&run.bytes).cat_pids;
    assert!(
        cat_pids.contains(&0x1F11),
        "the changed CA_PID must appear in the output CAT: {cat_pids:?}"
    );
    assert!(
        !cat_pids.contains(&0x1F10),
        "the superseded CA_PID must not remain: {cat_pids:?}"
    );
}
