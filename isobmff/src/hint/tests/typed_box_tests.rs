use super::*;

#[test]
fn the_hint_box_parser_reads_the_declared_type_once() {
        let mut bytes = alloc::vec![0, 0, 0, 8];
        bytes.extend_from_slice(&HNTI);
        let item = typed_box(&bytes, &HNTI, "expected hnti").unwrap();
        assert_eq!(item.four_cc(), HNTI);
        assert!(item.payload().is_empty());
        assert!(typed_box(&bytes, &RTP, "expected rtp").is_err());
        assert!(typed_box(&bytes[..6], &HNTI, "expected hnti").is_err());
    }
