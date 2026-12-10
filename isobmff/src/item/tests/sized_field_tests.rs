use super::*;

    #[test]
    fn checked_width_accepts_only_the_wire_widths() {
        assert_eq!(checked_width(0, "size").unwrap(), 0);
        assert_eq!(checked_width(4, "size").unwrap(), 4);
        assert_eq!(checked_width(8, "size").unwrap(), 8);
        assert!(checked_width(3, "size").is_err());
        assert!(checked_width(9, "size").is_err());
    }

    #[test]
    fn read_sized_accepts_only_the_declared_widths() {
        let mut cursor = 0;
        assert_eq!(read_sized(&[0, 0, 0, 7], &mut cursor, 4, "size").unwrap(), 7);
        assert_eq!(cursor, 4);
        let mut cursor = 0;
        assert_eq!(
            read_sized(&[0, 0, 0, 0, 0, 0, 0, 9], &mut cursor, 8, "size").unwrap(),
            9
        );
        assert_eq!(cursor, 8);
        assert!(read_sized(&[0, 0, 0], &mut 0, 3, "size").is_err());
    }

    #[test]
    fn write_sized_preserves_the_declared_width_and_rejects_overflow() {
        let mut buf = [0xFF; 8];
        let mut cursor = 0;
        write_sized(&mut buf, &mut cursor, 4, 7, "size").unwrap();
        assert_eq!(buf, [0, 0, 0, 7, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(cursor, 4);
        assert!(write_sized(&mut buf, &mut cursor, 0, 1, "size").is_err());
        assert!(write_sized(&mut buf, &mut cursor, 4, 0x1_0000_0000, "size").is_err());
        assert_eq!(cursor, 4);
    }
