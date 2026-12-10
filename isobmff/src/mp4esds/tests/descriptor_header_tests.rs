use super::*;


    #[test]
    fn descriptor_header_reports_the_recorded_varint_width() {
        assert_eq!(descriptor_header(&[TAG_DECODER_CONFIG, 0x81, 0x00]), Ok((2, 3)));
        assert_eq!(
            descriptor_header(&[TAG_SL_CONFIG, 0x80, 0x80, 0x80, 0x00]),
            Ok((4, 5))
        );
    }

    #[test]
    fn descriptor_body_rejects_a_tag_other_than_the_one_expected() {
        let bytes = [TAG_DECODER_CONFIG, 3, 1, 2, 3];
        assert_eq!(descriptor_body(&bytes, TAG_DECODER_CONFIG).unwrap(), &[1, 2, 3]);
        assert!(descriptor_body(&bytes, TAG_SL_CONFIG).is_err());
    }

    #[test]
    fn descriptor_body_and_width_keeps_the_varint_width_with_the_body() {
        let bytes = [TAG_DECODER_CONFIG, 0x80, 0x01, 7];
        assert_eq!(
            descriptor_body_and_width(&bytes, TAG_DECODER_CONFIG).unwrap(),
            (&[7][..], 2)
        );
    }
