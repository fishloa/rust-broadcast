//! MIAF and V3C identifier codes: the brands real files carry, and the
//! registry-listed code sets. Evidence table:
//! `private/specs-verified/de-facto/isobmff/miaf-v3c-identifiers.md`.

use broadcast_core::Serialize;
use isobmff::registered::{Brand, RestrictedSchemeType, TrackReferenceType};
use isobmff::segments::FileTypeBox;

use crate::mp4ra_fixtures::one;

const MIAF_REGISTERED: [&[u8; 4]; 10] = [
    b"miaf", b"MiPr", b"MiAn", b"MiBu", b"MiAC", b"MiCm", b"MiHA", b"MiHB", b"MiHE", b"MiAB",
];
const MIAF_DRAFT_ONLY: [&[u8; 4]; 4] = [b"MiHD", b"MiHR", b"MiHH", b"MiHX"];
const V3C_CODES: [[u8; 4]; 11] = [
    *b"v3nt", *b"v3ct", *b"v3va", *b"v3vg", *b"v3vo", *b"vvvc", *b"eply", *b"swpc", *b"v3c1",
    *b"v3cg", *b"v3cC",
];

#[test]
fn the_registered_miaf_brands_are_typed_and_the_draft_only_ones_are_not() {
    for code in MIAF_REGISTERED {
        let brand = Brand::from_fourcc(*code);
        assert!(!matches!(brand, Brand::Other(_)), "{code:?}");
        assert_eq!(brand.fourcc(), *code);
        assert_eq!(brand.name().as_bytes(), code);
    }
    for code in MIAF_DRAFT_ONLY {
        assert!(
            matches!(Brand::from_fourcc(*code), Brand::Other(c) if c == *code),
            "{code:?} is draft-only and round-trips as Other"
        );
    }
}

#[test]
fn the_v3c_identifier_codes_are_named_and_the_untyped_ones_round_trip() {
    for code in [b"v3nt"] {
        assert!(!matches!(Brand::from_fourcc(*code), Brand::Other(_)));
    }
    for code in [b"v3ct", b"v3va", b"v3vg", b"v3vo"] {
        let t = TrackReferenceType::from_fourcc(*code);
        assert_eq!(t.fourcc(), *code);
        assert!(!matches!(t, TrackReferenceType::Other(_)));
    }
    assert_eq!(
        RestrictedSchemeType::from_fourcc(*b"vvvc"),
        RestrictedSchemeType::Vvvc
    );
    for code in [b"v3c1", b"v3cg", b"v3cC"] {
        let mut t = [0u8; 4];
        t.copy_from_slice(code);
        assert!(V3C_CODES.contains(&t));
        assert!(matches!(
            isobmff::item::EntityGroupType::from_fourcc(t),
            isobmff::item::EntityGroupType::Other(_)
        ));
    }
}

#[test]
fn the_real_apple_files_carry_the_miaf_brands_we_type() {
    // Bento4 `mp4dump fixtures/heif/sips.heic`: compatible_brand = mif1, MiPr, miaf, MiHB, heic
    let raw = one("heif/sips.heic", b"ftyp");
    let ftyp = FileTypeBox::parse_box(&raw).expect("ftyp");
    assert_eq!(
        ftyp.compatible_brand_types(),
        vec![
            Brand::Other(*b"mif1"),
            Brand::MiPr,
            Brand::Miaf,
            Brand::MiHB,
            Brand::Other(*b"heic"),
        ]
    );
    assert_eq!(ftyp.try_to_bytes().expect("ftyp bytes"), raw);

    // `mp4dump fixtures/avif/sips.avif`: compatible_brand = MiPr, avif, miaf, mif1
    let raw = one("avif/sips.avif", b"ftyp");
    let ftyp = FileTypeBox::parse_box(&raw).expect("ftyp");
    let brands = ftyp.compatible_brand_types();
    assert_eq!(brands[0], Brand::MiPr);
    assert_eq!(brands[2], Brand::Miaf);

    // `mp4dump fixtures/heif/plain.heic`: compatible_brand = mif1, heic, miaf
    let raw = one("heif/plain.heic", b"ftyp");
    let ftyp = FileTypeBox::parse_box(&raw).expect("ftyp");
    assert_eq!(ftyp.compatible_brand_types()[2], Brand::Miaf);

    // `mp4dump fixtures/avif/plain.avif`: compatible_brand = avif, mif1, miaf, MA1A
    let raw = one("avif/plain.avif", b"ftyp");
    let ftyp = FileTypeBox::parse_box(&raw).expect("ftyp");
    assert_eq!(ftyp.compatible_brand_types()[2], Brand::Miaf);
}

#[test]
fn mp4box_and_mp4dump_agree_on_the_miaf_brands_in_the_real_files() {
    if !test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX")
        || !test_fixtures::process::require_tool_lenient("mp4dump", "--help", "REQUIRE_MP4DUMP")
    {
        return;
    }
    let scratch = test_fixtures::scratch::scratch_dir("isobmff-miaf");
    let data = test_fixtures::read("heif/sips.heic");
    let file = scratch.path().join("sips.heic");
    std::fs::write(&file, &data).expect("write");
    let xml = file.with_extension("xml");
    let mut cmd = std::process::Command::new(test_fixtures::process::tool("MP4Box"));
    cmd.arg("-diso").arg("-out").arg(&xml).arg(&file);
    let out = test_fixtures::process::output_bounded(&mut cmd, std::time::Duration::from_secs(60))
        .expect("MP4Box");
    assert!(out.status.success());
    let diso = std::fs::read_to_string(&xml).expect("diso");
    let _ = std::fs::remove_file(&xml);
    for brand in ["MiPr", "miaf", "MiHB"] {
        assert!(
            diso.contains(&format!("AlternateBrand=\"{brand}\"")),
            "MP4Box dump lacks {brand}: {diso}"
        );
    }
    let mut dump = std::process::Command::new(test_fixtures::process::tool("mp4dump"));
    dump.arg("--verbosity").arg("1").arg(&file);
    let out =
        test_fixtures::process::output_bounded(&mut dump, std::time::Duration::from_secs(60))
            .expect("mp4dump");
    let text = String::from_utf8_lossy(&out.stdout);
    for brand in ["MiPr", "miaf", "MiHB"] {
        assert!(
            text.contains(&format!("compatible_brand = {brand}")),
            "mp4dump output lacks {brand}: {text}"
        );
    }
}
