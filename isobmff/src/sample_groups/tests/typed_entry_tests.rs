use super::*;


    #[test]
    fn u16_at_reads_big_endian_or_reports_a_short_body() {
        assert_eq!(u16_at(&[0x12, 0x34], 0), Some(0x1234));
        assert_eq!(u16_at(&[0, 0x12, 0x34], 1), Some(0x1234));
        assert_eq!(u16_at(&[0x12], 0), None);
    }

    #[test]
    fn typed_entry_reads_fixed_layouts_at_their_declared_widths() {
        assert_eq!(
            typed_entry(GROUPING_TYPE_ROLL, &[0xFF, 0xFE]),
            Some(SgpdEntry::Roll { roll_distance: -2 })
        );
        assert_eq!(
            typed_entry(GROUPING_TYPE_EQIV, &[0xFF, 0xFF, 0x01, 0x00]),
            Some(SgpdEntry::Eqiv {
                time_offset: -1,
                timescale_multiplier: 256,
            })
        );
        assert_eq!(
            typed_entry(GROUPING_TYPE_AEBR, &[0x01, 0x02]),
            Some(SgpdEntry::Aebr {
                exposure_step: 1,
                exposure_numerator: 2,
            })
        );
        assert_eq!(typed_entry(GROUPING_TYPE_ROLL, &[0]), None);
    }
