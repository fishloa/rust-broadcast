use test_fixtures as fx;

use crate::support::*;
use ts_remux::{InputId, Selection};

const CBR: u64 = 38_000_000;
const PCR_LIMIT_TICKS: u64 = 2_700_000;

#[test]
fn one_spts_becomes_a_cbr_stream_with_exact_pcr() {
    let bytes = fx::read("ts/gulli-opengop.ts");
    let run = run_free(
        config(CBR),
        vec![(InputId::new(0), input(Selection::All), bytes.clone())],
    );
    assert_es_identity(&bytes, &run, InputId::new(0));
    assert_clean(&run.bytes, CBR);
    let pcr = check_pcr(&run.bytes, CBR);
    assert_eq!(pcr.per_pid.keys().copied().collect::<Vec<_>>(), vec![0x100]);
    let si = read_si(&run.bytes);
    assert_eq!(si.tsid, 0x42);
    assert_eq!(si.pat, vec![(1, 0x1000)]);
    assert_eq!(si.sdt_services, vec![1]);
    assert!(pcr.max_interval_ticks > 0);
}

#[test]
fn two_spts_with_every_id_in_common_become_one_mpts() {
    let a = fx::read("ts/gulli-opengop.ts");
    let b = fx::read("ts/h264-aac-40s.ts");
    let run = run_free(
        config(CBR),
        vec![
            (InputId::new(0), input(Selection::All), a.clone()),
            (InputId::new(1), input(Selection::All), b.clone()),
        ],
    );
    assert_clean(&run.bytes, CBR);
    check_pcr(&run.bytes, CBR);
    assert_es_identity(&a, &run, InputId::new(0));
    assert_es_identity(&b, &run, InputId::new(1));
    let m0 = mapped(&run, InputId::new(0));
    let m1 = mapped(&run, InputId::new(1));
    assert_eq!(m0.get(&0x100), Some(&0x100));
    assert_ne!(
        m1.get(&0x100),
        Some(&0x100),
        "the second input's PID collided and moved"
    );
    let si = read_si(&run.bytes);
    assert_eq!(si.pat.len(), 2);
    let programmes: std::collections::BTreeSet<u16> = si.pat.iter().map(|(n, _)| *n).collect();
    assert_eq!(programmes.len(), 2);
    let pmt_pids: std::collections::BTreeSet<u16> = si.pat.iter().map(|(_, p)| *p).collect();
    assert_eq!(pmt_pids.len(), 2, "two programmes, two PMT PIDs");
    assert_eq!(si.sdt_services.len(), 2);
    let all_es: Vec<u16> = si
        .pmts
        .values()
        .flat_map(|(_, es)| es.iter().map(|(_, p)| *p))
        .collect();
    let unique: std::collections::BTreeSet<_> = all_es.iter().collect();
    assert_eq!(
        all_es.len(),
        unique.len(),
        "no ES PID is shared between the two programmes"
    );
    let seen = pids(&run.bytes);
    for p in all_es.iter().chain(pmt_pids.iter()) {
        assert!(seen.contains(p), "PID {p:#x} named but absent");
    }
}

#[test]
fn an_mpts_is_cut_to_a_subset_with_five_pcr_pids_restamped() {
    let bytes = fx::read("ts/france-tnt-pcr.ts");
    let all = run_free(
        config(CBR),
        vec![(InputId::new(0), input(Selection::All), bytes.clone())],
    );
    assert_es_identity(&bytes, &all, InputId::new(0));
    assert_clean(&all.bytes, CBR);
    let pcr = check_pcr(&all.bytes, CBR);
    assert_eq!(pcr.per_pid.len(), 5);
    assert!(pcr.max_interval_ticks <= PCR_LIMIT_TICKS * 4);
    let subset = run_free(
        config(CBR),
        vec![(
            InputId::new(0),
            input(Selection::Programmes(vec![1537, 1545])),
            bytes.clone(),
        )],
    );
    assert_es_identity(&bytes, &subset, InputId::new(0));
    assert_clean(&subset.bytes, CBR);
    let si = read_si(&subset.bytes);
    let mut services = si.pat.iter().map(|(n, _)| *n).collect::<Vec<_>>();
    services.sort_unstable();
    assert_eq!(services, vec![1537, 1545]);
    assert_eq!(
        si.sdt_services.len(),
        si.pat.len().min(si.sdt_services.len())
    );
    assert_eq!(check_pcr(&subset.bytes, CBR).per_pid.len(), 2);
    assert!(subset.bytes.len() < all.bytes.len());
}
