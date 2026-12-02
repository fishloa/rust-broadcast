//! The archives of one route: naming, listing and sequence floors.

use dvr_runtime::ArchiveContainer;
use dvr_runtime::fs::{FamilyError, family, family_seq_floors};
use dvr_runtime::layout::{MAX_ROUTE_NAME_LEN, ProgramArchive};
use media_plane::ids::SegmentSeq;

use crate::support::{scratch, write_archive};

#[test]
fn program_archive_names_round_trip_and_reject_lookalikes() {
    assert_eq!(
        ProgramArchive::Default
            .dir_name("cam")
            .expect("default")
            .as_str(),
        "cam"
    );
    assert_eq!(
        ProgramArchive::Program(1538)
            .dir_name("cam")
            .expect("program")
            .as_str(),
        "cam@1538"
    );
    assert_eq!(
        ProgramArchive::from_dir_name("cam", "cam@1538"),
        Some(ProgramArchive::Program(1538))
    );
    assert_eq!(
        ProgramArchive::from_dir_name("cam", "CAM@1538"),
        Some(ProgramArchive::Program(1538))
    );
    for other in [
        "cam",
        "cam@",
        "cam@0",
        "cam@01538",
        "cam@x",
        "cama@1",
        "cam@1@2",
        "cam@65536",
        "cam@+1",
    ] {
        assert_eq!(ProgramArchive::from_dir_name("cam", other), None, "{other}");
    }
    assert_eq!(MAX_ROUTE_NAME_LEN, 249);
}

#[test]
fn an_unsafe_route_name_cannot_name_a_family() {
    let root = scratch("family-unsafe");
    for name in ["", "..", "a/b", "a\0b"] {
        let result = family_seq_floors(&root, name, ArchiveContainer::Fmp4, crate::support::CACHE);
        assert!(matches!(result, Err(FamilyError::Name(_))), "{name:?}");
    }
}

#[test]
fn an_unlistable_archive_root_is_an_error_not_zero_floors() {
    let root = scratch("family-unlistable");
    let file = root.join("not-a-directory");
    std::fs::write(&file, b"not a directory").expect("file");
    let result = family_seq_floors(&file, "cam", ArchiveContainer::Fmp4, crate::support::CACHE);
    assert!(
        matches!(result, Err(FamilyError::List { .. })),
        "{result:?}"
    );
    let listing = family(&file, "cam");
    assert!(matches!(listing, Err(FamilyError::List { .. })));
}

#[test]
fn an_unreadable_program_archive_is_an_error_not_a_zero_floor() {
    let root = scratch("family-unreadable");
    std::fs::write(root.join("cam"), b"not a directory").expect("file");
    let result = family_seq_floors(&root, "cam", ArchiveContainer::Fmp4, crate::support::CACHE);
    assert!(
        matches!(result, Err(FamilyError::Read { ref archive, .. }) if archive == "cam"),
        "{result:?}"
    );
}

#[test]
fn a_missing_root_is_an_empty_family_with_an_empty_default() {
    let root = scratch("family-missing");
    let missing = root.join("absent");
    assert_eq!(family(&missing, "cam").expect("family"), Vec::new());
    let floors = family_seq_floors(
        &missing,
        "cam",
        ArchiveContainer::Fmp4,
        crate::support::CACHE,
    )
    .expect("floors");
    assert_eq!(floors.len(), 1);
    assert_eq!(
        floors.get(&ProgramArchive::Default).map(|f| f.floor),
        Some(None)
    );
}

#[test]
fn floors_cover_the_default_and_every_program_archive_of_the_route_only() {
    let root = scratch("family-floors");
    write_archive(&root, "cam", ArchiveContainer::Fmp4, 5, 3);
    write_archive(&root, "cam@1538", ArchiveContainer::Fmp4, 10, 2);
    write_archive(&root, "cam@7", ArchiveContainer::Fmp4, 100, 2);
    write_archive(&root, "other", ArchiveContainer::Fmp4, 900, 2);
    write_archive(&root, "other@7", ArchiveContainer::Fmp4, 900, 2);
    std::fs::create_dir(root.join("cam@01538")).expect("lookalike");

    assert_eq!(
        family(&root, "cam").expect("family"),
        [ProgramArchive::Program(7), ProgramArchive::Program(1538)]
    );
    let floors = family_seq_floors(&root, "cam", ArchiveContainer::Fmp4, crate::support::CACHE)
        .expect("floors");
    let expected = [
        (ProgramArchive::Default, Some(SegmentSeq::new(7))),
        (ProgramArchive::Program(7), Some(SegmentSeq::new(101))),
        (ProgramArchive::Program(1538), Some(SegmentSeq::new(11))),
    ];
    assert_eq!(
        floors
            .into_iter()
            .map(|(archive, floor)| (archive, floor.floor))
            .collect::<Vec<_>>(),
        expected
    );
}

#[test]
fn a_program_archive_is_found_under_a_case_variant_route_spelling() {
    let root = scratch("family-case");
    write_archive(&root, "CAM@5", ArchiveContainer::Fmp4, 3, 1);
    let floors = family_seq_floors(&root, "cam", ArchiveContainer::Fmp4, crate::support::CACHE)
        .expect("floors");
    assert!(floors.contains_key(&ProgramArchive::Program(5)));
}
