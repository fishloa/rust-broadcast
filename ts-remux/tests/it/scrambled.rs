use std::collections::BTreeSet;

use mpeg_ts::pid::Pid;
use test_fixtures as fx;
use ts_remux::{InputId, Selection};

use crate::support::*;

const CBR: u64 = 38_000_000;
const PRE_RESOLVE: usize = 60_000;
const HOTBIRD: &str = "ts/hotbird-mhp-video-head-6-mb.ts";

fn ca_pids_of_pmts(bytes: &[u8]) -> BTreeSet<u16> {
    use broadcast_core::Parse;
    use dvb_si::demux::{SiDemux, SiDemuxConfig};
    use dvb_si::descriptors::any::DescriptorLoop;
    use dvb_si::descriptors::ca::{self, CaDescriptor};
    use dvb_si::tables::pmt::PmtSection;
    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend).with_gate_capacity(nz(4096)),
    );
    let mut found = BTreeSet::new();
    for pkt in packets(bytes) {
        for ev in demux.feed(pkt) {
            if ev.table_id() != 0x02 {
                continue;
            }
            let pmt = PmtSection::parse(ev.bytes().as_ref()).expect("pmt");
            let mut loops = vec![pmt.program_info.raw()];
            loops.extend(pmt.streams.iter().map(|s| s.es_info.raw()));
            for raw in loops {
                for (tag, body) in DescriptorLoop::new(raw).raw_tags() {
                    if tag == ca::TAG {
                        found.insert(CaDescriptor::from_body(body).expect("ca").ca_pid.value());
                    }
                }
            }
        }
    }
    found
}

#[test]
fn scrambled_programmes_keep_their_payload_and_scrambling_bits_with_ecm_and_emm_remapped() {
    let Some(path) = fx::require(HOTBIRD, "ts-remux scrambled") else {
        return;
    };
    let hotbird = std::fs::read(path).expect("capture");
    let gulli = fx::read("ts/gulli-opengop.ts");
    let mut first = input(Selection::Programmes(vec![1, 3]));
    first.pid_overrides = vec![
        (Pid::from_const(2601), Pid::from_const(0x0400)),
        (Pid::from_const(5421), Pid::from_const(0x0401)),
        (Pid::from_const(2600), Pid::from_const(0x0402)),
    ];
    let mut cfg = config(CBR);
    cfg.limits.max_queued_packets_per_input = nz(PRE_RESOLVE);
    cfg.limits.pre_resolve_packets = PRE_RESOLVE;
    let run = run_free(
        cfg,
        vec![
            (InputId::new(0), first, hotbird.clone()),
            (InputId::new(1), input(Selection::All), gulli),
        ],
    );
    assert_clean_except(&run.bytes, CBR, &["Continuity_count_error"]);
    check_pcr(&run.bytes, CBR);
    assert_es_identity(&hotbird, &run, InputId::new(0));
    let cc_in = cc_by_pid(&hotbird);
    let cc_out = cc_by_pid(&run.bytes);
    for (from, to) in mapped(&run, InputId::new(0)) {
        if let Some(seq) = cc_in.get(&from) {
            assert_eq!(
                Some(seq),
                cc_out.get(&to),
                "the capture's own CC structure is kept on {from:#x}"
            );
        }
    }
    let map = mapped(&run, InputId::new(0));
    assert_eq!(map.get(&2601), Some(&0x0400));
    assert_eq!(map.get(&2600), Some(&0x0402));
    let seen = pids(&run.bytes);
    for ecm in [0x0400, 0x0401, 0x0402] {
        assert!(seen.contains(&ecm), "no packets on remapped PID {ecm:#x}");
    }
    let scrambled = scrambling_by_pid(&run.bytes);
    assert!(
        scrambled.values().any(|bits| bits.iter().any(|b| *b != 0)),
        "the capture carries scrambled packets and they stay scrambled"
    );
    let ca = ca_pids_of_pmts(&run.bytes);
    assert!(
        ca.contains(&0x0400) && ca.contains(&0x0401),
        "PMT CA descriptors follow the remap: {ca:x?}"
    );
    assert!(!ca.contains(&2601), "the old ECM PID is gone from the PMTs");
    let si = read_si(&run.bytes);
    assert!(
        si.cat_pids.contains(&0x0402),
        "CAT EMM PID remapped: {:x?}",
        si.cat_pids
    );
}
