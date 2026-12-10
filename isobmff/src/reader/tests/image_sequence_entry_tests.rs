    use super::find_entry_child;
    use broadcast_core::{Parse, Serialize};

    #[test]
    fn every_clause_7_sample_entry_child_is_found() {
        let constraints = crate::image_sequence::CodingConstraintsBox::new(true, true, 2);
        let auxiliary = crate::image_sequence::AuxiliaryTypeInfoBox::new(b"urn:example:aux");
        let mut entry = alloc::vec![0u8; crate::sample_entries::VisualSampleEntryFields::serialized_len()
            + crate::box_types::BOX_HEADER_MIN_SIZE];
        entry.extend_from_slice(&constraints.try_to_bytes().expect("ccst"));
        entry.extend_from_slice(&auxiliary.try_to_bytes().expect("auxi"));
        let ccst = find_entry_child(&entry, &crate::image_sequence::CCST).expect("ccst");
        assert_eq!(
            crate::image_sequence::CodingConstraintsBox::parse(&ccst).expect("parse"),
            constraints
        );
        let auxi = find_entry_child(&entry, &crate::image_sequence::AUXI).expect("auxi");
        assert_eq!(
            crate::image_sequence::AuxiliaryTypeInfoBox::parse(&auxi).expect("parse"),
            auxiliary
        );
        assert!(find_entry_child(&entry, b"ispe").is_none());
    }
