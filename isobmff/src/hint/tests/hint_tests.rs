use super::*;
    use alloc::vec;

    fn plain_box(box_type: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + BOX_HEADER_MIN_SIZE) as u32)
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(box_type);
        out.extend_from_slice(body);
        out
    }

    fn written<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
        let mut out = vec![0u8; value.serialized_len()];
        value.serialize_into(&mut out).unwrap();
        out
    }

    #[test]
    fn hint_statistics_boxes_keep_bytes_after_their_fields() {
        let mut body = [0u8; 12];
        body[1] = 2;
        let bytes = plain_box(b"trpy", &body);
        assert_eq!(written(&TrpyBox::parse(&bytes).unwrap()), bytes);
        let bytes = plain_box(b"nump", &body);
        assert_eq!(written(&NumpBox::parse(&bytes).unwrap()), bytes);
        let bytes = plain_box(b"tpyl", &body);
        assert_eq!(written(&TpylBox::parse(&bytes).unwrap()), bytes);
        let bytes = plain_box(b"dmed", &body);
        assert_eq!(written(&DmedBox::parse(&bytes).unwrap()), bytes);
        let bytes = plain_box(b"dimm", &body);
        assert_eq!(written(&DimmBox::parse(&bytes).unwrap()), bytes);
        let bytes = plain_box(b"totl", &body);
        assert_eq!(written(&TotlBox::parse(&bytes).unwrap()), bytes);
        let bytes = plain_box(b"pmax", &body);
        assert_eq!(written(&PmaxBox::parse(&bytes).unwrap()), bytes);
        let bytes = plain_box(b"maxr", &body);
        assert_eq!(written(&MaxrBox::parse(&bytes).unwrap()), bytes);
    }

    #[test]
    fn payt_keeps_bytes_after_its_string() {
        let body = [0, 0, 0, 7, 3, b'L', b'1', b'6', 0xAA, 0xBB];
        let bytes = plain_box(b"payt", &body);
        let parsed = PaytBox::parse(&bytes).unwrap();
        assert_eq!(parsed.rtpmap_string(), b"L16");
        assert_eq!(written(&parsed), bytes);
    }

    #[test]
    fn every_statistics_box_family_reports_its_trailing_bytes() {
        let body = [0, 0, 0, 0, 0, 0, 0, 9, 0xAA, 0xBB, 0xCC, 0xDD];
        assert_eq!(
            TrpyBox::parse(&plain_box(b"trpy", &body))
                .unwrap()
                .trailing(),
            [0xAA, 0xBB, 0xCC, 0xDD]
        );
        let totl = TotlBox::parse(&plain_box(b"totl", &body)).unwrap();
        assert_eq!(totl.bytes_sent(), 0);
        assert_eq!(totl.trailing(), [0, 0, 0, 9, 0xAA, 0xBB, 0xCC, 0xDD]);
        assert_eq!(
            TminBox::parse(&plain_box(b"tmin", &body))
                .unwrap()
                .trailing(),
            [0, 0, 0, 9, 0xAA, 0xBB, 0xCC, 0xDD]
        );
    }
