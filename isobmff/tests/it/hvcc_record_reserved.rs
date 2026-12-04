//! `HEVCDecoderConfigurationRecord`'s own `Parse`/`Serialize` carry the five
//! reserved runs (#4788): a real `hvcC` record round-trips byte for byte, and
//! so does the same record with those runs written zero.

use broadcast_core::{Parse, Serialize};
use isobmff::HEVCDecoderConfigurationRecord;
use isobmff::box_types::BoxIter;

/// Body offsets of the five reserved runs and the bits each run covers.
const RESERVED_RUNS: [(usize, u8); 5] =
    [(13, 0xF0), (15, 0xFC), (16, 0xFC), (17, 0xF8), (18, 0xF8)];

fn hvcc_body(file: &[u8]) -> Vec<u8> {
    fn walk(data: &[u8]) -> Option<Vec<u8>> {
        for item in BoxIter::new(data) {
            let item = item.ok()?;
            match &item.four_cc() {
                b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
                    if let Some(found) = walk(item.body) {
                        return Some(found);
                    }
                }
                b"stsd" => {
                    for entry in BoxIter::new(item.body.get(8..)?) {
                        let entry = entry.ok()?;
                        for child in BoxIter::new(entry.body.get(78..)?) {
                            let child = child.ok()?;
                            if &child.four_cc() == b"hvcC" {
                                return Some(child.body.to_vec());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }
    walk(file).expect("an hvcC")
}

fn round_trip(body: &[u8]) -> Vec<u8> {
    let record = HEVCDecoderConfigurationRecord::parse(body).expect("record parses");
    let mut out = vec![0u8; record.serialized_len()];
    let n = record.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

#[test]
fn a_real_record_round_trips_with_its_reserved_runs_as_written() {
    let body = hvcc_body(&test_fixtures::read("mp4/cenc-interop/src-hevc.mp4"));
    assert_eq!(round_trip(&body), body);
    let record = HEVCDecoderConfigurationRecord::parse(&body).expect("record");
    assert!(record.reserved.is_conformant());

    let mut zeroed = body.clone();
    for (at, run) in RESERVED_RUNS {
        zeroed[at] &= !run;
    }
    assert_eq!(round_trip(&zeroed), zeroed);
    let record = HEVCDecoderConfigurationRecord::parse(&zeroed).expect("record");
    assert!(!record.reserved.is_conformant());
}
