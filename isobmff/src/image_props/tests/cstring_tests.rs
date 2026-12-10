use super::*;

    #[test]
    fn split_cstrings_reads_exactly_the_declared_strings() {
        assert_eq!(
            split_cstrings(b"one\0two\0", 2, "strings").unwrap(),
            vec![b"one".to_vec(), b"two".to_vec()]
        );
        assert_eq!(split_cstrings(b"\0", 1, "strings").unwrap(), vec![alloc::vec::Vec::<u8>::new()]);
    }

    #[test]
    fn split_cstrings_rejects_bad_counts_and_missing_terminators() {
        assert!(split_cstrings(b"one\0two\0", 1, "strings").is_err());
        assert!(split_cstrings(b"one\0two\0", 3, "strings").is_err());
        assert!(split_cstrings(b"one\0two", 2, "strings").is_err());
    }
