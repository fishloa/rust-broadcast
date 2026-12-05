use test_fixtures as fx;
use ts_remux::{InputId, Selection};

use crate::support::*;

const CBR: u64 = 38_000_000;

fn two_inputs() -> Vec<(InputId, ts_remux::InputConfig, Vec<u8>)> {
    vec![
        (
            InputId::new(0),
            input(Selection::All),
            fx::read("ts/france-tnt-pcr.ts"),
        ),
        (
            InputId::new(1),
            input(Selection::All),
            fx::read("ts/gulli-opengop.ts"),
        ),
    ]
}

#[test]
fn the_output_does_not_depend_on_how_the_inputs_are_chunked_or_interleaved() {
    let reference = run_free(config(CBR), two_inputs());
    assert!(!reference.bytes.is_empty());
    for seed in [1_u64, 7, 99, 12345, 0xdead_beef] {
        let run = run_free_random(config(CBR), two_inputs(), seed);
        if let Some(i) = packets(&run.bytes)
            .zip(packets(&reference.bytes))
            .position(|(a, b)| a != b)
        {
            let a = packets(&run.bytes).nth(i).expect("a");
            let b = packets(&reference.bytes).nth(i).expect("b");
            println!("DIFF at {i}: {:02x?} vs {:02x?}", &a[..16], &b[..16]);
        }
        assert_eq!(
            fnv(&run.bytes),
            fnv(&reference.bytes),
            "seed {seed}: {} against {} packets",
            run.bytes.len() / 188,
            reference.bytes.len() / 188
        );
    }
}

#[test]
fn no_packet_is_lost_duplicated_or_reordered_within_a_pid() {
    let inputs = two_inputs();
    let run = run_free(config(CBR), two_inputs());
    for (id, _, bytes) in &inputs {
        assert_es_identity(bytes, &run, *id);
    }
    let input_total: usize = inputs
        .iter()
        .map(|(_, _, b)| {
            packets(b)
                .filter(|p| {
                    let pid = u16::from_be_bytes([p[1] & 0x1F, p[2]]);
                    pid != 0x1FFF && pid > 0x1F
                })
                .count()
        })
        .sum();
    let output_es: usize = packets(&run.bytes)
        .filter(|p| {
            let pid = u16::from_be_bytes([p[1] & 0x1F, p[2]]);
            pid > 0x1F && pid != 0x1FFF
        })
        .count();
    assert!(
        output_es >= input_total - input_total / 50,
        "{output_es} of {input_total}"
    );
}

#[test]
fn output_length_is_whole_packets_and_nulls_pad_to_the_slot_count() {
    let run = run_free(config(CBR), two_inputs());
    assert_eq!(run.bytes.len() % 188, 0);
    let nulls = packets(&run.bytes)
        .filter(|p| u16::from_be_bytes([p[1] & 0x1F, p[2]]) == 0x1FFF)
        .count();
    assert!(nulls > 0, "a 38 Mb/s output of two small inputs is padded");
}
