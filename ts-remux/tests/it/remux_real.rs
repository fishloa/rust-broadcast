use test_fixtures as fx;

use crate::support::*;
use ts_remux::{InputId, Selection};

#[test]
fn a_single_spts_remuxes_to_a_cbr_stream() {
    let bytes = fx::read("ts/gulli-opengop.ts");
    let run = run_free(
        config(38_000_000),
        vec![(InputId(0), input(Selection::All), bytes.clone())],
    );
    println!(
        "packets {} damage {:?} events {:?}",
        run.bytes.len() / 188,
        run.damage,
        run.events
    );
    println!("pids {:x?}", pids(&run.bytes));
    let si = read_si(&run.bytes);
    println!(
        "pat {:x?} pmts {:x?} sdt {:x?}",
        si.pat, si.pmts, si.sdt_services
    );
    let counts = conformance(&run.bytes, 38_000_000);
    println!("conformance {counts:?}");
    let ip = pcrs(&bytes);
    let op = pcrs(&run.bytes);
    for w in ip.windows(2).take(8) {
        println!(
            "in  idx {} d_idx {} d_pcr {}",
            w[1].0,
            w[1].0 - w[0].0,
            w[1].2 - w[0].2
        );
    }
    for w in op.windows(2).take(16) {
        println!(
            "out idx {} d_idx {} d_pcr {} ({} expected)",
            w[1].0,
            w[1].0 - w[0].0,
            w[1].2 as i64 - w[0].2 as i64,
            (w[1].0 - w[0].0) as u64 * 1504 * 27_000_000 / 38_000_000
        );
    }
    let a = payloads_by_pid(&bytes);
    let b = payloads_by_pid(&run.bytes);
    for pid in [0x100u16, 0x101] {
        assert_eq!(fnv(&a[&pid]), fnv(&b[&pid]), "pid {pid:x}");
    }
}
