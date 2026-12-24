//! MP4RA registration coverage: every code in the 30 tables behind mp4ra.org,
//! partitioned against what this crate types.
//!
//! The CSVs are read through [`test_fixtures::spec_string`], so the suite skips
//! loudly without the private checkout and hard-fails when it is present but an
//! entry is missing. The partition lives in [`isobmff::coverage::mp4ra`]; this
//! module proves each typed row and checks the partition is exact.
//!
//! A typed row proves itself: a structured code parses a minimal (or real)
//! instance through the crate's parser, an enumerated identifier maps through
//! its typed enum and back. Moving a code into a typed table without a working
//! parse fails here; leaving it in two lists fails; a README count that drifts
//! fails.

use std::collections::BTreeSet;

use broadcast_core::ParseWith;
use broadcast_core::{Parse, Serialize};
use isobmff::coverage::TYPED_BOXES;
use isobmff::coverage::mp4ra::{
    self, NotApplicable, TYPED_NOT_REGISTERED, Table, TypedKind, TypedRow,
};
use test_fixtures as fixtures;

/// Where the MP4RA tables live in the private checkout.
const MP4RA_DIR: &str = "mpeg/isobmff/mp4ra";
/// Who the fixture loader should name in its skip message.
const WHO: &str = "isobmff MP4RA coverage";

/// The four-CC a code names, space-padded to four bytes.
fn fourcc(code: &str) -> [u8; 4] {
    let mut out = [b' '; 4];
    for (slot, byte) in out.iter_mut().zip(code.bytes()) {
        *slot = byte;
    }
    out
}

fn boxed(code: &str, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    let size = u32::try_from(8 + body.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(&fourcc(code));
    out.extend_from_slice(body);
    out
}

fn full(version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.push(version);
    out.extend_from_slice(&flags.to_be_bytes()[1..]);
    out.extend_from_slice(body);
    out
}

/// The distinct codes of one CSV, trailing spaces trimmed.
fn csv_codes(name: &str) -> Option<BTreeSet<String>> {
    let entry = format!("{MP4RA_DIR}/{name}.csv");
    let text = fixtures::spec_string(&entry, WHO)?;
    let mut out = BTreeSet::new();
    let mut lines = text.lines();
    let header = lines.next().unwrap_or_default();
    if !header.starts_with("code") {
        return Some(out);
    }
    for line in lines {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            continue;
        }
        let code = line
            .split(',')
            .next()
            .unwrap_or_default()
            .replace("$20", " ");
        out.insert(code.trim_end().to_string());
    }
    Some(out)
}

fn table(name: &str) -> &'static Table {
    mp4ra::TABLES
        .iter()
        .find(|t| t.csv == name)
        .unwrap_or_else(|| panic!("no table {name}"))
}

/// The typed codes a table claims: its typed kinds' rows, filtered to its CSV.
fn typed_in(table: &Table, csv: &BTreeSet<String>) -> BTreeSet<String> {
    let mut rows = BTreeSet::new();
    for kind in table.typed {
        for row in kind.rows() {
            if csv.contains(row.code) {
                rows.insert(row.code.to_string());
            }
        }
    }
    rows
}

fn pinned(codes: &[&'static str]) -> BTreeSet<String> {
    codes.iter().map(|c| (*c).to_string()).collect()
}

fn na_codes(items: &[NotApplicable]) -> BTreeSet<String> {
    items.iter().map(|i| i.code.to_string()).collect()
}

pub fn registry_tables() -> Option<Vec<(String, BTreeSet<String>)>> {
    let mut out = Vec::new();
    for table in mp4ra::TABLES {
        out.push((table.csv.to_string(), csv_codes(table.csv)?));
    }
    Some(out)
}

#[test]
fn every_table_partitions_its_codes_exactly_once() {
    let Some(loaded) = registry_tables() else {
        eprintln!("SKIP isobmff MP4RA coverage: private checkout absent");
        return;
    };
    let mut problems = Vec::new();
    for (name, csv) in &loaded {
        let table = table(name);
        if csv.len() != table.rows {
            problems.push(format!(
                "{name}: CSV has {} distinct codes, table pins {}",
                csv.len(),
                table.rows
            ));
        }
        let typed = typed_in(table, csv);
        let held = pinned(table.untyped_held);
        let unheld = pinned(table.untyped_unheld);
        let na = na_codes(table.not_applicable);

        for (left_name, left) in [
            ("typed", &typed),
            ("untyped_held", &held),
            ("untyped_unheld", &unheld),
            ("not_applicable", &na),
        ] {
            for other in left.difference(csv) {
                problems.push(format!(
                    "{name}: {left_name} code {other:?} is not in the CSV"
                ));
            }
        }
        let groups = [
            ("typed", &typed),
            ("untyped_held", &held),
            ("untyped_unheld", &unheld),
            ("not_applicable", &na),
        ];
        for (index, (left_name, left)) in groups.iter().enumerate() {
            for (right_name, right) in groups.iter().skip(index + 1) {
                for both in left.intersection(right) {
                    problems.push(format!(
                        "{name}: {both:?} is in both {left_name} and {right_name}"
                    ));
                }
            }
        }
        let union: BTreeSet<&String> = groups.iter().flat_map(|(_, set)| set.iter()).collect();
        for missing in csv.iter().filter(|c| !union.contains(c)) {
            problems.push(format!("{name}: {missing:?} is in no list"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn every_typed_code_is_registered_or_explained() {
    let Some(loaded) = registry_tables() else {
        eprintln!("SKIP isobmff MP4RA coverage: private checkout absent");
        return;
    };
    let all: BTreeSet<String> = loaded.into_iter().flat_map(|(_, codes)| codes).collect();
    let mut unexplained = Vec::new();
    let mut explained = BTreeSet::new();
    for kind in [
        TypedKind::Box,
        TypedKind::QtAtom,
        TypedKind::UdtaAtom,
        TypedKind::SampleEntry,
        TypedKind::SampleEntryBox,
        TypedKind::ItemProperty,
        TypedKind::ItemType,
        TypedKind::Reference,
        TypedKind::EntityGroup,
        TypedKind::SampleGroup,
        TypedKind::TrackGroup,
        TypedKind::TrackReference,
        TypedKind::TrackSelection,
        TypedKind::KeyNamespace,
        TypedKind::Scheme,
        TypedKind::AuxInfoType,
        TypedKind::ColourType,
        TypedKind::DataReference,
        TypedKind::Brand,
        TypedKind::Handler,
    ] {
        for row in kind.rows() {
            if all.contains(row.code) {
                continue;
            }
            let key = (format!("{kind:?}"), row.code.to_string());
            if TYPED_NOT_REGISTERED
                .iter()
                .any(|r| format!("{:?}", r.kind) == key.0 && r.code == row.code)
            {
                explained.insert(key);
            } else {
                unexplained.push(format!("{:?} {}", kind, row.code));
            }
        }
    }
    assert!(
        unexplained.is_empty(),
        "typed codes no MP4RA table lists and no reason explains: {unexplained:?}"
    );
    for entry in TYPED_NOT_REGISTERED {
        let key = (format!("{:?}", entry.kind), entry.code.to_string());
        assert!(
            explained.contains(&key),
            "stale TYPED_NOT_REGISTERED entry {:?} {}",
            entry.kind,
            entry.code
        );
        assert!(!entry.reason.is_empty(), "{} has no reason", entry.code);
    }
}

// ---------------------------------------------------------------------------
// Proofs
// ---------------------------------------------------------------------------

fn check_code(what: &str, code: &str, expected: &str) -> std::result::Result<(), String> {
    if code.trim_end() == expected {
        Ok(())
    } else {
        Err(format!("{what}: {code:?} != {expected:?}"))
    }
}

fn prove_enum(kind: TypedKind, code: &str) -> std::result::Result<(), String> {
    use isobmff::image_brands::ImageBrand;
    use isobmff::item::{EntityGroupType, ItemType, ReferenceType};
    use isobmff::registered::{
        Brand, HandlerType, KeyNamespace, RestrictedSchemeType, SampleGroupType, TrackGroupType,
        TrackReferenceType, TrackSelectionType,
    };
    use isobmff::visual_ext::ColourType;
    let bytes = fourcc(code);
    match kind {
        TypedKind::Brand => {
            let image = ImageBrand::from_fourcc(bytes);
            if !matches!(image, ImageBrand::Other(_)) {
                check_code(
                    "ImageBrand::fourcc",
                    &String::from_utf8_lossy(&image.fourcc()),
                    code,
                )?;
                return check_code("ImageBrand::name", image.name(), code);
            }
            let brand = Brand::from_fourcc(bytes);
            if matches!(brand, Brand::Other(_)) {
                return Err(format!("Brand::from_fourcc({code:?}) is Other"));
            }
            check_code(
                "Brand::fourcc",
                &String::from_utf8_lossy(&brand.fourcc()),
                code,
            )?;
            check_code("Brand::name", brand.name(), code)
        }
        TypedKind::Handler => {
            let value = HandlerType::from_fourcc(bytes);
            if matches!(value, HandlerType::Other(_)) {
                return Err(format!("HandlerType::from_fourcc({code:?}) is Other"));
            }
            check_code(
                "HandlerType::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )?;
            check_code("HandlerType::name", value.name(), code)
        }
        TypedKind::SampleGroup => {
            let value = SampleGroupType::from_fourcc(bytes);
            if matches!(value, SampleGroupType::Other(_)) {
                return Err(format!("SampleGroupType::from_fourcc({code:?}) is Other"));
            }
            check_code(
                "SampleGroupType::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )?;
            check_code("SampleGroupType::name", value.name(), code)
        }
        TypedKind::TrackGroup => {
            let value = TrackGroupType::from_fourcc(bytes);
            if matches!(value, TrackGroupType::Other(_)) {
                return Err(format!("TrackGroupType::from_fourcc({code:?}) is Other"));
            }
            check_code(
                "TrackGroupType::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )?;
            check_code("TrackGroupType::name", value.name(), code)
        }
        TypedKind::TrackReference => {
            let value = TrackReferenceType::from_fourcc(bytes);
            if matches!(value, TrackReferenceType::Other(_)) {
                return Err(format!(
                    "TrackReferenceType::from_fourcc({code:?}) is Other"
                ));
            }
            check_code(
                "TrackReferenceType::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )?;
            check_code("TrackReferenceType::name", value.name(), code)
        }
        TypedKind::TrackSelection => {
            let value = TrackSelectionType::from_fourcc(bytes);
            if matches!(value, TrackSelectionType::Other(_)) {
                return Err(format!(
                    "TrackSelectionType::from_fourcc({code:?}) is Other"
                ));
            }
            check_code(
                "TrackSelectionType::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )?;
            check_code("TrackSelectionType::name", value.name(), code)
        }
        TypedKind::KeyNamespace => {
            let value = KeyNamespace::from_fourcc(bytes);
            if matches!(value, KeyNamespace::Other(_)) {
                return Err(format!("KeyNamespace::from_fourcc({code:?}) is Other"));
            }
            check_code(
                "KeyNamespace::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )?;
            check_code("KeyNamespace::name", value.name(), code)
        }
        TypedKind::ItemType => {
            let value = ItemType::from_fourcc(bytes);
            if matches!(value, ItemType::Other(_)) {
                return Err(format!("ItemType::from_fourcc({code:?}) is Other"));
            }
            check_code(
                "ItemType::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )
        }
        TypedKind::Reference => {
            let value = ReferenceType::from_fourcc(bytes);
            if matches!(value, ReferenceType::Other(_)) {
                return Err(format!("ReferenceType::from_fourcc({code:?}) is Other"));
            }
            check_code(
                "ReferenceType::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )?;
            check_code("ReferenceType::name", value.name(), code)
        }
        TypedKind::EntityGroup => {
            let value = EntityGroupType::from_fourcc(bytes);
            if matches!(value, EntityGroupType::Other(_)) {
                return Err(format!("EntityGroupType::from_fourcc({code:?}) is Other"));
            }
            check_code(
                "EntityGroupType::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )?;
            check_code("EntityGroupType::name", value.name(), code)
        }
        TypedKind::ColourType => {
            let value = ColourType::from_fourcc(bytes);
            if matches!(value, ColourType::Unknown(_)) {
                return Err(format!("ColourType::from_fourcc({code:?}) is Unknown"));
            }
            check_code(
                "ColourType::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )?;
            check_code("ColourType::name", value.name(), code)
        }
        TypedKind::Scheme => {
            if let Some(scheme) = broadcast_core::cenc::CencScheme::from_four_cc(&bytes) {
                return check_code("CencScheme::name", scheme.name(), code);
            }
            let value = RestrictedSchemeType::from_fourcc(bytes);
            if matches!(value, RestrictedSchemeType::Other(_)) {
                return Err(format!("no scheme enum names {code:?}"));
            }
            check_code(
                "RestrictedSchemeType::fourcc",
                &String::from_utf8_lossy(&value.fourcc()),
                code,
            )?;
            check_code("RestrictedSchemeType::name", value.name(), code)
        }
        TypedKind::AuxInfoType => {
            let Some(scheme) = broadcast_core::cenc::CencScheme::from_four_cc(&bytes) else {
                return Err(format!("no CencScheme names {code:?}"));
            };
            check_code("CencScheme::name", scheme.name(), code)
        }
        TypedKind::DataReference => prove_data_reference(code),
        other => Err(format!("{other:?} is not an enumerated identifier kind")),
    }
}

fn prove_data_reference(code: &str) -> std::result::Result<(), String> {
    let entry = match code {
        "url" => boxed("url ", &full(0, 1, &[])),
        "urn" => boxed("urn ", &full(0, 0, b"name\0location\0")),
        "imdt" => boxed("imdt", &full(0, 0, &[0, 0, 0, 0])),
        "snim" => boxed("snim", &full(0, 0, &[])),
        other => return Err(format!("no dref entry builder for {other:?}")),
    };
    let mut body = full(0, 0, &[]);
    body.extend_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(&entry);
    let parsed = isobmff::init_segment::DataReferenceBox::parse(&boxed("dref", &body))
        .map_err(|e| format!("dref {code:?}: {e:?}"))?;
    match (code, parsed.entries.first()) {
        ("url", Some(isobmff::init_segment::DataEntry::Url(_))) => Ok(()),
        ("urn", Some(isobmff::init_segment::DataEntry::Urn(_))) => Ok(()),
        ("imdt", Some(isobmff::init_segment::DataEntry::Imda(_))) => Ok(()),
        ("snim", Some(isobmff::init_segment::DataEntry::SeqNumImda(_))) => Ok(()),
        (_, Some(isobmff::init_segment::DataEntry::Other(_))) => {
            Err(format!("dref entry {code:?} parsed opaque"))
        }
        (_, other) => Err(format!("dref {code:?} parsed as {other:?}")),
    }
}

fn prove_substream_box(code: &str, bytes: &[u8]) -> std::result::Result<(), String> {
    use isobmff::nalu_scalable as ns;
    use isobmff::nalu_substream as ss;
    let reencoded = match code {
        "ldep" => ss::TierDependencyBox::parse(bytes).map(|v| v.try_to_bytes()),
        "buff" => ss::BufferingBox::parse(bytes).map(|v| v.try_to_bytes()),
        "svdr" => ss::SvcDependencyRangeBox::parse(bytes).map(|v| v.try_to_bytes()),
        "svip" => ss::InitialParameterSetBox::parse(bytes).map(|v| v.try_to_bytes()),
        "svpr" => ss::PriorityRangeBox::parse(bytes).map(|v| v.try_to_bytes()),
        "rrgn" => ss::RectRegionBox::parse(bytes).map(|v| v.try_to_bytes()),
        "tiri" => ss::TierInfoBox::parse(bytes).map(|v| v.try_to_bytes()),
        "tibr" => ss::TierBitRateBox::parse(bytes).map(|v| v.try_to_bytes()),
        "mvcg" => ss::MultiviewGroupBox::parse(bytes).map(|v| v.try_to_bytes()),
        "mvra" => ss::MultiviewRelationAttributeBox::parse(bytes).map(|v| v.try_to_bytes()),
        "sstl" => ns::SvcSubTrackLayerBox::parse(bytes).map(|v| v.try_to_bytes()),
        "mstv" => ns::MvcSubTrackViewBox::parse(bytes).map(|v| v.try_to_bytes()),
        "stmg" => ns::MvcSubTrackMultiviewGroupBox::parse(bytes).map(|v| v.try_to_bytes()),
        "stti" => ns::SubTrackTierBox::parse(bytes).map(|v| v.try_to_bytes()),
        "tstb" => ns::TileSubTrackGroupBox::parse(bytes).map(|v| v.try_to_bytes()),
        "swtc" => ns::MultiviewGroupRelationBox::parse(bytes).map(|v| v.try_to_bytes()),
        "iroi" => ns::IroiInfoBox::parse(bytes).map(|v| v.try_to_bytes()),
        "sdep" => ns::SampleDependencyBox::parse(bytes).map(|v| v.try_to_bytes()),
        "vipr" => ns::ViewPriorityBox::parse(bytes).map(|v| v.try_to_bytes()),
        "seii" | "3dpr" | "icam" | "ecam" => {
            ns::ScalableEntryBox::parse(bytes).map(|v| v.try_to_bytes())
        }
        other => return Err(format!("no sub-stream proof for {other:?}")),
    }
    .map_err(|e| format!("{code}: {e:?}"))?
    .map_err(|e| format!("{code}: {e:?}"))?;
    if reencoded != bytes.to_vec() {
        return Err(format!("{code}: no byte-exact round trip"));
    }
    Ok(())
}

/// A minimal instance of each sub-stream box the registry names, sized by its
/// own syntax (ISO/IEC 14496-15:2010 F.8, Annex G).
fn substream_box_bytes(code: &str) -> Option<Vec<u8>> {
    let body: Vec<u8> = match code {
        "ldep" => vec![0, 1, 0, 2],
        // `svdr`: 16 bits of ids and 16 bits of ids.
        "svdr" => vec![0x10, 0x82, 0x44, 0x0A],
        // `svpr`: 6-bit `min_priorityId` and `max_priorityId` amid reserved(2) pairs.
        "svpr" => vec![0xFF, 0xC0],
        "svip" => vec![1, 0, 1, 0],
        "rrgn" => vec![
            0, 1, // base_region_tierID
            0, // dynamic_rect(1) + reserved(7)
            0, 1, 0, 1, 0, 1, 0, 1, // offsets and size
        ],
        "tiri" => vec![
            0, 1, // tierID
            100, 0, 31, 0, // profile, compatibility, level, reserved
            2, 128, // visualWidth
            2, 208, // visualHeight
            0,   // discardable, constantFrameRate, reserved
            0, 30, // frameRate
        ],
        "tibr" => vec![0u8; 24],
        "buff" => vec![
            0, 1, // operating_point_count
            0, 0, 0, 1, // byte_rate
            0, 0, 0, 2, // cpb_size
            0, 0, 0, 3, // dpb_size
            0, 0, 0, 4, // init_cpb_delay
            0, 0, 0, 5, // init_dpb_delay
        ],
        "mvcg" => vec![0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0],
        "mvra" => vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0],
        "sstl" | "mstv" | "stmg" | "stti" | "tstb" => full(0, 0, &[0, 0]),
        "swtc" => {
            let mvra = boxed("mvra", &[0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0]);
            [&full(0, 0, &[0, 0, 0, 0])[..], &mvra[..]].concat()
        }
        "iroi" => vec![0x00, 4, 3],
        "sdep" => full(0, 0, &[]),
        "vipr" => vec![],
        "seii" => vec![0, 0, 0, 0],
        "3dpr" => vec![0, 1, 0, 1],
        "icam" => full(0, 0, &[0u8; 59]),
        "ecam" => full(0, 0, &[0u8; 112]),
        _ => return None,
    };
    Some(boxed(code, &body))
}

fn dvb_index_configuration() -> isobmff::dvb_file::IndexConfiguration {
    use isobmff::dvb_file::{
        Accuracy, IndexCharacteristics, IndexConfiguration, IndexInaccuracy, StaticIndexInfo,
    };
    IndexConfiguration::new(
        IndexCharacteristics::new(
            *b"pcr ",
            0,
            8,
            StaticIndexInfo::Inaccuracy {
                inaccuracy: IndexInaccuracy::new(
                    Accuracy::Accurate,
                    Accuracy::Accurate,
                    None,
                    None,
                ),
                extension: vec![],
            },
        ),
        16,
    )
}

fn dvb_index_entry(code: &str) -> isobmff::dvb_file::DvbIndexSampleEntry {
    let level = if code == "mlix" {
        isobmff::dvb_file::DvbIndexLevel::Movie
    } else {
        isobmff::dvb_file::DvbIndexLevel::Track
    };
    isobmff::dvb_file::DvbIndexSampleEntry::new(level, 0, dvb_index_configuration())
}

/// A typed instance of each DVB File Format box (ETSI TS 102 833 V1.2.1
/// 5.3.4, 5.4.6), round-tripped byte for byte.
fn prove_dvb_box(code: &str) -> Option<std::result::Result<(), String>> {
    use isobmff::dvb_file as dvb;
    fn trip<T>(code: &str, value: &T) -> std::result::Result<(), String>
    where
        T: for<'a> broadcast_core::Parse<'a, Error = isobmff::error::Error>
            + broadcast_core::Serialize<Error = isobmff::error::Error>
            + PartialEq
            + std::fmt::Debug,
    {
        let bytes = bytes_of(value);
        let parsed = T::parse(&bytes).map_err(|e| format!("{code}: {e:?}"))?;
        if &parsed != value || bytes_of(&parsed) != bytes {
            return Err(format!("{code}: no byte-exact round trip"));
        }
        Ok(())
    }
    Some(match code {
        "dstg" => trip(
            code,
            &dvb::DvbSampleToGroupBox::new(
                *b"pcr ",
                0,
                vec![dvb::DvbIndexRecord::new(1, 1, vec![0; 8])],
            ),
        ),
        "dsgd" => trip(
            code,
            &dvb::DvbSampleGroupDescriptionBox::new(dvb_index_configuration(), 0, vec![vec![1]]),
        ),
        "srmb" => trip(code, &dvb::SrmBox::new(1, vec![0xAB])),
        "srmc" => trip(
            code,
            &dvb::SrmContainerBox::new(vec![dvb::SrmBox::new(1, vec![0xAB])]),
        ),
        _ => return None,
    })
}

/// A typed instance of each OMA DRM Content Format 2.0.1 box, round-tripped
/// byte for byte.
fn prove_oma_box(code: &str) -> Option<std::result::Result<(), String>> {
    use isobmff::oma_drm as oma;
    fn trip<T>(code: &str, value: &T) -> std::result::Result<(), String>
    where
        T: for<'a> broadcast_core::Parse<'a, Error = isobmff::error::Error>
            + broadcast_core::Serialize<Error = isobmff::error::Error>
            + PartialEq
            + std::fmt::Debug,
    {
        let bytes = bytes_of(value);
        let parsed = T::parse(&bytes).map_err(|e| format!("{code}: {e:?}"))?;
        if &parsed != value || bytes_of(&parsed) != bytes {
            return Err(format!("{code}: no byte-exact round trip"));
        }
        Ok(())
    }
    fn trip_with<T>(code: &str, value: &T) -> std::result::Result<(), String>
    where
        T: for<'a> broadcast_core::ParseWith<
                'a,
                Limits = isobmff::Limits,
                Error = isobmff::error::Error,
            > + broadcast_core::Serialize<Error = isobmff::error::Error>
            + PartialEq
            + std::fmt::Debug,
    {
        let bytes = bytes_of(value);
        let parsed = T::parse_with(&bytes, &test_harness::isobmff_limits())
            .map_err(|e| format!("{code}: {e:?}"))?;
        if &parsed != value || bytes_of(&parsed) != bytes {
            return Err(format!("{code}: no byte-exact round trip"));
        }
        Ok(())
    }
    let headers = || {
        oma::CommonHeadersBox::new(
            oma::EncryptionMethod::Aes128Cbc,
            oma::PaddingScheme::Rfc2630,
            0,
            b"cid:x".to_vec(),
            vec![],
        )
    };
    let group =
        || oma::GroupIdBox::new(oma::EncryptionMethod::Aes128Cbc, b"urn:g".to_vec(), vec![1]);
    let discrete = || oma::DiscreteHeadersBox::new(b"image/jpeg".to_vec(), headers(), None);
    Some(match code {
        "ohdr" => trip(code, &headers()),
        "grpi" => trip(code, &group()),
        "odaf" => trip(code, &oma::AuFormatBox::new(true, 0, 16)),
        "odhe" => trip_with(code, &discrete()),
        "odda" => trip(code, &oma::ContentObjectBox::new(vec![0; 16])),
        "odrm" => trip_with(
            code,
            &oma::ContainerBox::new(discrete(), oma::ContentObjectBox::new(vec![0; 16])),
        ),
        "icnu" => trip(
            code,
            &oma::UriUserDataBox::new(oma::UriUserDataKind::IconUri, b"http://i".to_vec()),
        ),
        "infu" => trip(
            code,
            &oma::UriUserDataBox::new(oma::UriUserDataKind::InfoUrl, b"http://i".to_vec()),
        ),
        "odtt" => trip(code, &oma::TransactionTrackingBox::new([0x30; 16])),
        "odrb" => trip(code, &oma::RightsObjectBox::new(vec![1, 2])),
        "mdri" => trip(
            code,
            &oma::MutableDrmInformationBox::new(vec![oma::MutableDrmChild::RightsObject(
                oma::RightsObjectBox::new(vec![1]),
            )]),
        ),
        "odkm" => trip(code, &oma::KmsBox::new(headers(), None)),
        _ => return None,
    })
}

/// A typed instance of each DECE CFF 2.2 box, round-tripped byte for byte.
fn prove_dece_box(code: &str) -> Option<std::result::Result<(), String>> {
    use isobmff::dece;
    let bytes = match code {
        "coin" => bytes_of(&dece::ContentInformationBox::new(
            b"m", b"p", b"c", b"", b"en",
        )),
        "avcn" => boxed("avcn", &[1, 66, 0, 30, 0xFF, 0xE0, 0]),
        "trik" => bytes_of(&dece::TrickPlayBox::new(vec![dece::TrickPlayEntry::new(
            dece::PicType::Idr,
            1,
        )])),
        "bloc" => bytes_of(&dece::BaseLocationBox::new(b"http://b", b"")),
        "ainf" => bytes_of(&dece::AssetInformationBox::new(false, 0, b"urn:x")),
        _ => return None,
    };
    let again = match code {
        "coin" => dece::ContentInformationBox::parse(&bytes).map(|v| bytes_of(&v)),
        "avcn" => dece::AvcNalBox::parse(&bytes).map(|v| bytes_of(&v)),
        "trik" => dece::TrickPlayBox::parse(&bytes).map(|v| bytes_of(&v)),
        "bloc" => dece::BaseLocationBox::parse(&bytes).map(|v| bytes_of(&v)),
        _ => dece::AssetInformationBox::parse(&bytes).map(|v| bytes_of(&v)),
    };
    Some(match again {
        Ok(again) if again == bytes => Ok(()),
        Ok(_) => Err(format!("{code}: no byte-exact round trip")),
        Err(e) => Err(format!("{code}: {e:?}")),
    })
}

/// A typed instance of each JP2 box (Rec. ITU-T T.800 (06/2019) Annex I),
/// round-tripped byte for byte.
fn prove_jp2_box(code: &str) -> Option<std::result::Result<(), String>> {
    use isobmff::jp2;
    let depth = jp2::ComponentPrecision::new(false, 8).expect("8-bit");
    let header = || jp2::ImageHeaderBox::new(1, 1, 1, Some(depth));
    let bytes = match code {
        "jP" => bytes_of(&jp2::SignatureBox::new()),
        "ihdr" => bytes_of(&header()),
        "bpcc" => bytes_of(&jp2::BitsPerComponentBox::new(vec![depth])),
        "pclr" => bytes_of(&jp2::PaletteBox::new(vec![depth], vec![vec![1]])),
        "cmap" => bytes_of(&jp2::ComponentMappingBox::new(vec![
            jp2::ComponentMapping::new(0, jp2::MappingType::Palette, 0),
        ])),
        "cdef" => bytes_of(&jp2::ChannelDefinitionBox::new(vec![
            jp2::ChannelDefinition::new(0, jp2::ChannelType::Colour, 1),
        ])),
        "resc" | "resd" => bytes_of(&jp2::GridResolutionBox::new(
            if code == "resc" {
                jp2::ResolutionKind::Capture
            } else {
                jp2::ResolutionKind::DefaultDisplay
            },
            (1, 1, 0),
            (1, 1, 0),
        )),
        "res" => bytes_of(&jp2::ResolutionBox::new(vec![jp2::ResolutionChild::Grid(
            jp2::GridResolutionBox::new(jp2::ResolutionKind::Capture, (1, 1, 0), (1, 1, 0)),
        )])),
        "jp2h" => bytes_of(&jp2::Jp2HeaderBox::new(vec![
            jp2::Jp2HeaderChild::ImageHeader(header()),
        ])),
        "jp2c" => bytes_of(&jp2::ContiguousCodestreamBox::new(vec![0xFF, 0x4F])),
        "ulst" => bytes_of(&jp2::UuidListBox::new(vec![[7; 16]])),
        "uinf" => bytes_of(&jp2::UuidInfoBox::new(vec![jp2::UuidInfoChild::List(
            jp2::UuidListBox::new(vec![[7; 16]]),
        )])),
        _ => return None,
    };
    let again = match code {
        "jP" => jp2::SignatureBox::parse(&bytes).map(|v| bytes_of(&v)),
        "ihdr" => jp2::ImageHeaderBox::parse(&bytes).map(|v| bytes_of(&v)),
        "bpcc" => jp2::BitsPerComponentBox::parse(&bytes).map(|v| bytes_of(&v)),
        "pclr" => jp2::PaletteBox::parse(&bytes).map(|v| bytes_of(&v)),
        "cmap" => jp2::ComponentMappingBox::parse(&bytes).map(|v| bytes_of(&v)),
        "cdef" => jp2::ChannelDefinitionBox::parse(&bytes).map(|v| bytes_of(&v)),
        "resc" | "resd" => jp2::GridResolutionBox::parse(&bytes).map(|v| bytes_of(&v)),
        "res" => jp2::ResolutionBox::parse(&bytes).map(|v| bytes_of(&v)),
        "jp2h" => jp2::Jp2HeaderBox::parse(&bytes).map(|v| bytes_of(&v)),
        "jp2c" => jp2::ContiguousCodestreamBox::parse(&bytes).map(|v| bytes_of(&v)),
        "ulst" => jp2::UuidListBox::parse(&bytes).map(|v| bytes_of(&v)),
        _ => jp2::UuidInfoBox::parse(&bytes).map(|v| bytes_of(&v)),
    };
    Some(match again {
        Ok(again) if again == bytes => Ok(()),
        Ok(_) => Err(format!("{code}: no byte-exact round trip")),
        Err(e) => Err(format!("{code}: {e:?}")),
    })
}

/// A typed instance of each JPEG XL container box, parsed from the bytes it
/// wrote and written back.
fn prove_jxl_box(code: &str) -> Option<std::result::Result<(), String>> {
    use isobmff::jxl;
    macro_rules! trip {
        ($ty:ty, $value:expr) => {{
            let bytes = bytes_of(&$value);
            match <$ty>::parse(&bytes) {
                Ok(again) if bytes_of(&again) == bytes => Ok(()),
                Ok(_) => Err(format!("{code}: no byte-exact round trip")),
                Err(e) => Err(format!("{code}: {e:?}")),
            }
        }};
    }
    Some(match code {
        "JXL" => trip!(jxl::SignatureBox, jxl::SignatureBox::new()),
        "jxll" => trip!(jxl::LevelBox, jxl::LevelBox::new(10)),
        "jxlc" => trip!(
            jxl::CodestreamBox,
            jxl::CodestreamBox::new(vec![0xFF, 0x0A])
        ),
        "jxlp" => trip!(
            jxl::PartBox,
            jxl::PartBox::new(2, true, vec![1]).expect("part")
        ),
        "jxli" => trip!(
            jxl::FrameIndexBox,
            jxl::FrameIndexBox::new(
                1,
                1000,
                vec![jxl::FrameIndexEntry::new(9, 0, 1).expect("entry")]
            )
        ),
        "jbrd" => trip!(jxl::ReconstructionBox, jxl::ReconstructionBox::new(vec![1])),
        "brob" => trip!(jxl::BrotliBox, jxl::BrotliBox::new(*b"Exif", vec![1])),
        "Exif" => trip!(jxl::ExifBox, jxl::ExifBox::new(0, vec![b'M', b'M'])),
        _ => return None,
    })
}

/// The two T.815 boxes that are MP4RA `boxes` rows, each parsed from the bytes
/// it wrote and written back.
fn prove_j2k_box(code: &str) -> Option<std::result::Result<(), String>> {
    use isobmff::j2k;
    macro_rules! trip {
        ($ty:ty, $value:expr) => {{
            let bytes = bytes_of(&$value);
            match <$ty>::parse(&bytes) {
                Ok(again) if bytes_of(&again) == bytes => Ok(()),
                Ok(_) => Err(format!("{code}: no byte-exact round trip")),
                Err(e) => Err(format!("{code}: {e:?}")),
            }
        }};
    }
    Some(match code {
        "j2kH" => trip!(
            j2k::J2kHeaderBox,
            j2k::J2kHeaderBox::new(vec![j2k::J2kHeaderChild::Layers(j2k::J2kLayersBox::new(
                vec![j2k::J2kLayer::new(1, 2, 3)]
            ))])
        ),
        "j2kP" => trip!(j2k::J2kPrefixBox, j2k::J2kPrefixBox::new(vec![0xFF, 0x4F])),
        _ => return None,
    })
}

/// One minimal instance of each #4258 lane g4 box, parsed and written back.
fn g4_box_bytes(code: &str) -> Option<Vec<u8>> {
    Some(match code {
        "SmDm" => boxed("SmDm", &full(0, 0, &[0u8; 24])),
        "CoLL" => boxed("CoLL", &full(0, 0, &[0u8; 4])),
        "dmlp" => boxed("dmlp", &[0u8; 10]),
        "pcmC" => boxed("pcmC", &full(0, 0, &[1, 16])),
        "silb" => boxed("silb", &full(0, 0, &[0, 0, 0, 0, 0])),
        "st3d" => boxed("st3d", &full(0, 0, &[0])),
        "sv3d" => boxed("sv3d", &boxed("svhd", &full(0, 0, b"x\0"))),
        "udts" => boxed("udts", &[0, 0, 0, 0, 0, 0, 0, 0]),
        "dvc1" => boxed("dvc1", &[0xC0, 0, 0, 0, 0, 0, 0]),
        "iacb" => boxed("iacb", &[1, 0]),
        "glbl" => boxed("glbl", &[0, 0, 0, 0]),
        "svhd" => boxed("svhd", &full(0, 0, b"x\0")),
        "proj" => boxed("proj", &boxed("prhd", &full(0, 0, &[0u8; 12]))),
        "prhd" => boxed("prhd", &full(0, 0, &[0u8; 12])),
        "equi" => boxed("equi", &full(0, 0, &[0u8; 16])),
        "cbmp" => boxed("cbmp", &full(0, 0, &[0u8; 8])),
        "mshp" => boxed("mshp", &full(0, 0, &[0, 0, 0, 0, b'r', b'a', b'w', b' '])),
        "emib" => boxed(
            "emib",
            &full(0, 0, &[&[0u8; 20][..], b"urn:x\0\0"].concat()),
        ),
        "emeb" => boxed("emeb", &[]),
        _ => return None,
    })
}

fn g4_round_trip<T>(bytes: &[u8]) -> std::result::Result<(), String>
where
    T: for<'a> broadcast_core::Parse<'a, Error = isobmff::error::Error>
        + broadcast_core::Serialize<Error = isobmff::error::Error>,
{
    let parsed = T::parse(bytes).map_err(|e| format!("{e:?}"))?;
    if bytes_of(&parsed) != bytes {
        return Err("no byte-exact round trip".to_string());
    }
    Ok(())
}

fn prove_g4_box(code: &str) -> std::result::Result<(), String> {
    use isobmff::{dts_uhd, event_track, ffv1, iamf, pcm, spherical, truehd, vc1, vp_codec};
    let bytes = g4_box_bytes(code).ok_or_else(|| format!("no g4 builder for {code:?}"))?;
    match code {
        "SmDm" => g4_round_trip::<vp_codec::VpMasteringDisplayMetadataBox>(&bytes),
        "CoLL" => g4_round_trip::<vp_codec::VpContentLightLevelBox>(&bytes),
        "dmlp" => g4_round_trip::<truehd::MlpSpecificBox>(&bytes),
        "pcmC" => g4_round_trip::<pcm::PcmConfigBox>(&bytes),
        "silb" => g4_round_trip::<event_track::SchemeIdListBox>(&bytes),
        "st3d" => g4_round_trip::<spherical::Stereoscopic3dBox>(&bytes),
        "sv3d" => g4_round_trip::<spherical::SphericalVideoBox>(&bytes),
        "udts" => g4_round_trip::<dts_uhd::DtsUhdSpecificBox>(&bytes),
        "dvc1" => g4_round_trip::<vc1::Vc1SpecificBox>(&bytes),
        "iacb" => g4_round_trip::<iamf::IaConfigurationBox>(&bytes),
        "glbl" => g4_round_trip::<ffv1::Ffv1ConfigurationBox>(&bytes),
        "svhd" => g4_round_trip::<spherical::SphericalVideoHeaderBox>(&bytes),
        "proj" => g4_round_trip::<spherical::ProjectionBox>(&bytes),
        "prhd" => g4_round_trip::<spherical::ProjectionHeaderBox>(&bytes),
        "equi" => g4_round_trip::<spherical::EquirectangularProjectionBox>(&bytes),
        "cbmp" => g4_round_trip::<spherical::CubemapProjectionBox>(&bytes),
        "mshp" => g4_round_trip::<spherical::MeshProjectionBox>(&bytes),
        "emib" => g4_round_trip::<event_track::EventMessageInstanceBox>(&bytes),
        "emeb" => g4_round_trip::<event_track::EventMessageEmptyBox>(&bytes),
        other => Err(format!("no g4 proof for {other:?}")),
    }
    .map_err(|e| format!("{code}: {e}"))
}

fn apple_stereo_box_bytes(code: &str) -> Option<Vec<u8>> {
    Some(match code {
        "must" => boxed("must", &full(0, 0, b"eyes\0\0\0\0")),
        "eyes" => boxed("eyes", &boxed("stri", &full(0, 0, &[0x03]))),
        "hero" => boxed("hero", &full(0, 0, &[1])),
        "cams" => boxed(
            "cams",
            &boxed("blin", &full(0, 0, &63_123u32.to_be_bytes())),
        ),
        "blin" => boxed("blin", &full(0, 0, &63_123u32.to_be_bytes())),
        "cmfy" => boxed(
            "cmfy",
            &boxed("dadj", &full(0, 0, &(-200i32).to_be_bytes())),
        ),
        "dadj" => boxed("dadj", &full(0, 0, &(-200i32).to_be_bytes())),
        "prji" => boxed("prji", &full(0, 0, b"rect")),
        "rect" => boxed("rect", &full(0, 0, &[])),
        "hfov" => boxed("hfov", &104_000u32.to_be_bytes()),
        _ => return None,
    })
}

fn apple_stereo_round_trip<T>(bytes: &[u8]) -> std::result::Result<(), String>
where
    T: for<'a> broadcast_core::Parse<'a, Error = isobmff::error::Error>
        + broadcast_core::Serialize<Error = isobmff::error::Error>,
{
    let parsed = T::parse(config_body(bytes)).map_err(|e| format!("{e:?}"))?;
    if bytes_of(&parsed) != config_body(bytes) {
        return Err("no byte-exact round trip".to_string());
    }
    Ok(())
}

fn prove_apple_stereo_box(code: &str) -> Option<std::result::Result<(), String>> {
    use isobmff::quicktime as q;
    let bytes = apple_stereo_box_bytes(code)?;
    let result = match code {
        "must" => apple_stereo_round_trip::<q::RequiredBoxTypesBox>(&bytes),
        "eyes" => apple_stereo_round_trip::<q::StereoViewBox>(&bytes),
        "hero" => apple_stereo_round_trip::<q::HeroStereoEyeDescriptionBox>(&bytes),
        "cams" => apple_stereo_round_trip::<q::StereoCameraSystemBox>(&bytes),
        "blin" => apple_stereo_round_trip::<q::StereoCameraSystemBaselineBox>(&bytes),
        "cmfy" => apple_stereo_round_trip::<q::StereoComfortBox>(&bytes),
        "dadj" => apple_stereo_round_trip::<q::StereoComfortDisparityAdjustmentBox>(&bytes),
        "prji" => apple_stereo_round_trip::<q::ProjectionInformationBox>(&bytes),
        "rect" => apple_stereo_round_trip::<q::RectilinearProjectionBox>(&bytes),
        "hfov" => apple_stereo_round_trip::<q::HorizontalFieldOfViewBox>(&bytes),
        _ => return None,
    };
    Some(result.map_err(|e| format!("{code}: {e}")))
}

fn prove_box(code: &str) -> std::result::Result<(), String> {
    if let Some(result) = prove_apple_stereo_box(code) {
        return result;
    }
    if g4_box_bytes(code).is_some() {
        return prove_g4_box(code);
    }
    if let Some(result) = prove_jp2_box(code) {
        return result;
    }
    if let Some(result) = prove_jxl_box(code) {
        return result;
    }
    if let Some(result) = prove_j2k_box(code) {
        return result;
    }
    if let Some(result) = prove_dece_box(code) {
        return result;
    }
    if let Some(result) = prove_dvb_box(code) {
        return result;
    }
    if let Some(result) = prove_oma_box(code) {
        return result;
    }
    if code == "tran" {
        let bytes = boxed("tran", &[0]);
        let parsed = isobmff::avc_config::TranscodingInfoBox::parse(&bytes)
            .map_err(|e| format!("tran: {e:?}"))?;
        let again = parsed.try_to_bytes().map_err(|e| format!("tran: {e:?}"))?;
        if again != bytes {
            return Err("tran round trip differs".to_string());
        }
        return Ok(());
    }
    if let Some(bytes) = substream_box_bytes(code) {
        return prove_substream_box(code, &bytes);
    }
    if let Some(row) = TYPED_BOXES.iter().find(|r| r.name.trim_end() == code) {
        return (row.proves)(&test_harness::isobmff_limits())
            .map_err(|e| format!("{}: {e:?}", row.name));
    }
    let bytes = match code {
        "ftyp" | "styp" => boxed(code, b"isom\0\0\0\0"),
        "mvex" => boxed("mvex", &[]),
        "emsg" => {
            let mut body = full(0, 0, &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
            body.extend_from_slice(&[0, 0, 0, 0]);
            body.extend_from_slice(b"urn:x\0value\0");
            boxed("emsg", &body)
        }
        "senc" => boxed("senc", &full(0, 0, &[0, 0, 0, 0])),
        "pssh" => {
            let mut body = full(0, 0, &[0u8; 16]);
            body.extend_from_slice(&[0, 0, 0, 0]);
            boxed("pssh", &body)
        }
        "tenc" => {
            let entry = vec![0u8; 20];
            boxed("tenc", &full(0, 0, &entry))
        }
        "sthd" => boxed("sthd", &full(0, 0, &[])),
        "ccst" => {
            let value = isobmff::image_sequence::CodingConstraintsBox::new(false, false, 0);
            let mut out = vec![0u8; value.serialized_len()];
            value
                .serialize_into(&mut out)
                .map_err(|e| format!("ccst: {e:?}"))?;
            out
        }
        "md5i" => {
            let value = isobmff::integrity::Md5IntegrityBox::new([0u8; 16], *b"mdat");
            let mut out = vec![0u8; value.serialized_len()];
            value
                .serialize_into(&mut out)
                .map_err(|e| format!("md5i: {e:?}"))?;
            out
        }
        "url" => boxed("url ", &full(0, 1, &[])),
        "wide" => boxed("wide", &[]),
        "tran" => boxed("tran", &[0]),
        "!mov" | "!mof" | "!six" | "!ssx" => boxed(code, &[1, 2, 3]),
        "ttyp" => boxed("ttyp", b"isom\0\0\0\0"),
        "tfad" => boxed("tfad", &[]),
        "tfma" => boxed("tfma", &full(0, 0, &[0, 0, 0, 0])),
        "spdb" => boxed("spdb", &full(0, 0, b"<spd/>")),
        "3gau" => boxed(
            "3gau",
            &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ),
        "rtpo" => boxed("rtpo", &[0; 4]),
        "sroc" => boxed("sroc", &[0, 0, 0, 1]),
        "tOD" => boxed("tOD ", &[0, 0]),
        "prfl" | "levl" | "ilvi" | "elvi" | "rtvi" => boxed(code, &[0; 4]),
        "vwdi" => boxed("vwdi", &[0]),
        "mvci" => boxed("mvci", &full(0, 0, &[])),
        other => return Err(format!("no box proof for {other:?}")),
    };
    match code {
        "ftyp" => isobmff::segments::FileTypeBox::parse_box(&bytes).map(|_| ()),
        "styp" => isobmff::segments::SegmentTypeBox::parse_box(&bytes).map(|_| ()),
        "mvex" => isobmff::init_segment::MovieExtendsBox::parse(&bytes).map(|_| ()),
        "emsg" => isobmff::emsg::EmsgBox::parse(&bytes).map(|_| ()),
        "senc" => isobmff::cenc::SampleEncryptionBox::parse_box(&bytes, 0).map(|_| ()),
        "pssh" => isobmff::cenc::ProtectionSystemSpecificHeaderBox::parse_box(&bytes).map(|_| ()),
        "tenc" => isobmff::cenc::TrackEncryptionBox::parse_box(&bytes).map(|_| ()),
        "sthd" => isobmff::init_segment::SubtitleMediaHeaderBox::parse(&bytes).map(|_| ()),
        "ccst" => isobmff::image_sequence::CodingConstraintsBox::parse(&bytes).map(|_| ()),
        "md5i" => isobmff::integrity::Md5IntegrityBox::parse(&bytes).map(|_| ()),
        "url" => isobmff::init_segment::DataEntryUrlBox::parse(&bytes).map(|_| ()),
        "wide" => isobmff::segments::WideAtom::parse(&bytes).map(|_| ()),
        "!mov" | "!mof" | "!six" | "!ssx" => {
            isobmff::compressed::CompressedBox::parse_box(&bytes).map(|_| ())
        }
        "ttyp" => isobmff::segments::TrackTypeBox::parse_box(&bytes).map(|_| ()),
        "tfad" => isobmff::threegpp::TrackFragmentAdjustmentBox::parse_box(&bytes).map(|_| ()),
        "tfma" => isobmff::threegpp::TrackFragmentMediaAdjustmentBox::parse_box(&bytes).map(|_| ()),
        "spdb" => isobmff::threegpp::ServiceProtectionDescriptionBox::parse_box(&bytes).map(|_| ()),
        "3gau" => isobmff::threegpp::ApplicationDataUnitInfoBox::parse_box(&bytes).map(|_| ()),
        "rtpo" => isobmff::hint::RtpoOffsetBox::parse_box(&bytes).map(|_| ()),
        "sroc" => isobmff::hint::RolloverCounterBox::parse_box(&bytes).map(|_| ()),
        "tOD" => isobmff::hint::ObjectDescriptorBox::parse(&bytes).map(|_| ()),
        "prfl" | "levl" => isobmff::multiview::ProfileLevelAttribute::parse_box(&bytes).map(|_| ()),
        "ilvi" | "elvi" => isobmff::multiview::ViewArrayOrder::parse_box(&bytes).map(|_| ()),
        "rtvi" => isobmff::multiview::RectangularViewArray::parse_box(&bytes).map(|_| ()),
        "vwdi" => isobmff::multiview::MultiviewSceneInfoBox::parse_box(&bytes).map(|_| ()),
        "mvci" => isobmff::multiview::MultiviewInformationBox::parse_box(&bytes).map(|_| ()),
        other => return Err(format!("no box proof for {other:?}")),
    }
    .map(|_| ())
    .map_err(|e| format!("{code}: {e:?}"))
}

const VISUAL_ENTRIES: &[&str] = &[
    "avc1", "avc2", "avc3", "avc4", "avcp", "hvc1", "hev1", "dvh1", "dvhe", "vvc1", "vvi1", "mp4v",
    "av01", "vp09", "rgan", "avs3", "lav3", "PNTG", "SVQ1", "SVQ3", "WRLE", "ap4h", "ap4x", "apch",
    "apcn", "apco", "apcs", "aprh", "aprn", "civd", "dvh5", "dvh6", "dvhp", "dvi", "flic", "gif",
    "h261", "h263", "jpeg", "mjpa", "mjpb", "png", "rle", "rpza", "tga", "tiff", "s263", "resv",
    "icpv", "dav1", "dva1", "dvav", "mvc1", "mvc2", "mvc3", "mvc4", "svc1", "svc2", "svcM", "mvd1",
    "mvd2", "mvd3", "mvd4", "a3d1", "a3d2", "a3d3", "a3d4", "hvc2", "hev2", "hvt1", "lhv1", "lht1",
    "hvc3", "hev3", "hvt2", "hvt3", "lhe1", "evc1", "evm1", "evs1", "evs2", "mjpg", "vvs1", "vvcN",
    "vp08", "FFV1", "vc-1", "avst", "j2ki",
];
const AUDIO_ENTRIES: &[&str] = &[
    "mp4a", "enca", "ac-3", "ec-3", "ac-4", "Opus", "fLaC", "mha1", "mha2", "mhm1", "mhm2", "dtsc",
    "dtsh", "dtsl", "dtse", "lpcm", "in24", "in32", "sowt", "twos", "raw", "fl32", "fl64", "ima4",
    "ulaw", "alaw", "NONE", "QDM2", "QDMC", "Qclp", "agsm", "vdva", "samr", "sawb", "sawp", "sevs",
    "resa", "icpa", "iamf", "dtsx", "dtsy", "mlpa", "ipcm", "fpcm", "g719", "av3a",
];
const HINT_ENTRIES: &[&str] = &[
    "rtp", "srtp", "rrtp", "rsrp", "rtcp", "stcp", "prtp", "rm2t", "sm2t", "pm2t", "fdp",
];

fn sample_entry_bytes(code: &str) -> Result<Vec<u8>, String> {
    let fixed = if code == "rgan" {
        8
    } else if VISUAL_ENTRIES.contains(&code) {
        78
    } else if AUDIO_ENTRIES.contains(&code) {
        28
    } else if HINT_ENTRIES.contains(&code) {
        64
    } else {
        8
    };
    let extra: &[u8] = match code {
        "stpp" => b"\0\0\0",
        "wvtt" => {
            return Ok(boxed(
                code,
                &[&[0u8; 8][..], &boxed("vttC", b"\0")].concat(),
            ));
        }
        "metx" => b"enc\0ns\0schema\0",
        "mett" | "stxt" => b"enc\0mime\0",
        "cari" => {
            return Ok(boxed(
                code,
                &[
                    &[0u8; 8][..],
                    &bytes_of(&isobmff::cmaf_ari::CmafAriConfigurationBox::new(1, vec![1])),
                ]
                .concat(),
            ));
        }
        "urim" => {
            return Ok(boxed(
                code,
                &[
                    &[0u8; 8][..],
                    &bytes_of(&isobmff::meta_track::UriBox::new("urn:x")),
                ]
                .concat(),
            ));
        }
        "tmcd" => &[0u8; 25],
        "3gvo" => &[0u8; 1],
        "sbtt" | "enct" | "icpt" => b"\0\0",
        "encu" => b"\0\0\0",
        "enc3" | "icp3" => &[0u8; 40],
        "alac" => {
            return Ok(bytes_of(&isobmff::alac::AlacSampleEntry::new(
                isobmff::alac::AlacSpecificConfig::new(16, 2, 44_100).with_channel_layout(
                    isobmff::alac::AlacChannelLayoutInfo::new(
                        isobmff::alac::AlacChannelLayoutTag::Stereo,
                    ),
                ),
            )));
        }
        "c608" => &[],
        "mebx" => {
            return Ok(boxed(
                code,
                &[&[0u8; 8][..], &boxed("keys", &full(0, 0, &[0, 0, 0, 0]))].concat(),
            ));
        }
        "mp4s" => {
            return Ok(bytes_of(&isobmff::mp4esds::Mp4sSampleEntry::new()));
        }
        "m4ae" => {
            return Ok(bytes_of(
                &isobmff::mp4esds::Mp4AudioEnhancementSampleEntry::new(44_100),
            ));
        }
        "ixse" | "mlix" => {
            return Ok(bytes_of(&dvb_index_entry(code)));
        }
        "sevc" | "secb" | "secw" | "sqcp" | "ssmv" | "svmr" => {
            return Ok(bytes_of(&isobmff::threegpp2::SpeechSampleEntry::new(
                speech_box(code)?,
                8000,
            )));
        }
        "dims" => {
            return Ok(bytes_of(&isobmff::dims::DimsSampleEntry::new(
                scene_config(),
            )));
        }
        "tx3g" => {
            use isobmff::timed_text::{
                BoxRecord, FontRecord, FontTableBox, Justification, StyleRecord, TextSampleEntry,
            };
            return Ok(bytes_of(&TextSampleEntry::new(
                Justification::Centre,
                Justification::End,
                [0, 0, 0, 0xFF],
                BoxRecord::default(),
                StyleRecord::default(),
                FontTableBox::new(vec![FontRecord::new(1, b"Serif")]),
            )));
        }
        "uncv" => {
            let mut body = vec![0u8; 78];
            body.extend_from_slice(&bytes_of(&isobmff::uncv::ComponentDefinitionBox::new(
                vec![isobmff::uncv::ComponentDefinition::new(4)],
            )));
            return Ok(boxed(code, &body));
        }
        _ => &[],
    };
    let mut body = vec![0u8; fixed];
    if matches!(code, "stpp" | "wvtt" | "metx" | "mett" | "stxt" | "urim") {
        body = vec![0u8; 8];
    }
    body.extend_from_slice(extra);
    if VISUAL_ENTRIES.contains(&code) {
        let config = match code {
            "avc1" | "avc2" | "avc3" | "avc4" | "avcp" | "dva1" | "dvav" => {
                boxed("avcC", &[1, 66, 0, 30, 0xFF, 0xE0, 0])
            }
            "hvc1" | "hev1" | "dvh1" | "dvhe" => boxed("hvcC", &[0u8; 23]),
            "vvc1" | "vvi1" => boxed("vvcC", &[0u8; 32]),
            "av01" | "dav1" => boxed("av1C", &[0x80, 0, 0, 0]),
            "vp09" | "vp08" => boxed("vpcC", &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            "rgan" => bytes_of(&isobmff::region::RegionTrackConfigBox::new(1, 1)),
            "mp4v" => bytes_of(&isobmff::mp4esds::EsdsBox::new(
                isobmff::mp4esds::ESDescriptor::new(1, 0, None, None),
            )),
            _ => Vec::new(),
        };
        body.extend_from_slice(&config);
    }
    if matches!(code, "avs3" | "lav3") {
        let cfg = if code == "avs3" { "av3c" } else { "lavc" };
        let payload: &[u8] = if code == "avs3" {
            &[1, 0, 0, 0]
        } else {
            &[1, 0]
        };
        body.extend_from_slice(&boxed(cfg, payload));
    }
    if code == "avst" {
        body.extend_from_slice(&boxed("av2c", &[1, 0, 0]));
    }
    Ok(boxed(code, &body))
}

fn speech_box(code: &str) -> Result<isobmff::threegpp2::SpeechSpecificBox, String> {
    use isobmff::threegpp2::{
        DecSpecificInfo, SpeechCodec, SpeechDecSpecStruc, SpeechSpecificBox, VmrDecSpecStruc,
        VmrSamplingFrequency,
    };
    let fourcc: [u8; 4] = code.as_bytes().try_into().map_err(|_| code.to_string())?;
    let codec = SpeechCodec::from_entry_fourcc(fourcc)
        .or_else(|| SpeechCodec::from_decoder_fourcc(fourcc))
        .ok_or_else(|| format!("{code:?} is not a 3GPP2 code"))?;
    let info = if codec == SpeechCodec::VmrWb {
        DecSpecificInfo::Vmr(VmrDecSpecStruc::new(
            *b"VXYZ",
            0,
            0x0007,
            VmrSamplingFrequency::Wideband16kHz,
            1,
        ))
    } else {
        DecSpecificInfo::Speech(SpeechDecSpecStruc::new(*b"VXYZ", 0, 1))
    };
    SpeechSpecificBox::new(codec, info).map_err(|e| format!("{code}: {e:?}"))
}

fn scene_config() -> isobmff::dims::SceneConfigurationBox {
    isobmff::dims::SceneConfigurationBox::new(
        10,
        20,
        0,
        isobmff::dims::DimsStreamType::Primary,
        isobmff::dims::ContainsRedundant::Main,
    )
    .expect("dimC")
}

fn prove_sample_entry(code: &str) -> std::result::Result<(), String> {
    if code == "encv" {
        let sinf = boxed(
            "sinf",
            &[
                &boxed("frma", b"avc1")[..],
                &boxed("schm", &full(0, 0, &[0u8; 12]))[..],
            ]
            .concat(),
        );
        let entry = boxed("encv", &[&[0u8; 78][..], &sinf[..]].concat());
        let found = isobmff::cenc::sinf_of_sample_entry(&entry)
            .ok_or_else(|| "encv sinf not found".to_string())?;
        return isobmff::cenc::ProtectionSchemeInfoBox::parse(found)
            .map(|_| ())
            .map_err(|e| format!("encv: {e:?}"));
    }
    let bytes = sample_entry_bytes(code)?;
    if matches!(code, "avs3" | "lav3") {
        return isobmff::avs3::AvsVideoSampleEntry::parse_entry(&bytes)
            .map(|_| ())
            .map_err(|e| format!("{code}: {e:?}"));
    }
    let variant = isobmff::init_segment::sample_entry_variant(&bytes)
        .map_err(|e| format!("{code}: {e:?}"))?;
    if matches!(
        variant,
        isobmff::init_segment::SampleEntryVariant::Unknown(_)
    ) {
        return Err(format!("{code:?} parsed opaque"));
    }
    Ok(())
}

fn bytes_of<T>(value: &T) -> Vec<u8>
where
    T: broadcast_core::Serialize<Error = isobmff::error::Error>,
{
    let mut out = vec![0u8; value.serialized_len()];
    value
        .serialize_into(&mut out)
        .expect("serialized length matches");
    out
}

fn property_bytes(code: &str) -> Option<Vec<u8>> {
    use isobmff::image::{
        Av1LayeredImageIndexingProperty, ImageMirror, ImageMirrorAxis, ImageRotation,
        ImageSpatialExtentsProperty, LayerSelectorProperty, OperatingPointSelectorProperty,
        PixelInformationProperty, RelativeLocationProperty,
    };
    use isobmff::image_props as props;
    let bytes = match code {
        "ispe" => bytes_of(&ImageSpatialExtentsProperty::new(1, 1)),
        "pixi" => bytes_of(&PixelInformationProperty::new(vec![8])),
        "rloc" => bytes_of(&RelativeLocationProperty::new(0, 0)),
        "auxC" => bytes_of(&isobmff::image::AuxiliaryTypeProperty::new(b"urn:x")),
        "irot" => bytes_of(&ImageRotation::new(0)),
        "lsel" => bytes_of(&LayerSelectorProperty::new(0)),
        "imir" => bytes_of(&ImageMirror::new(ImageMirrorAxis::Vertical)),
        "a1op" => bytes_of(&OperatingPointSelectorProperty::new(0)),
        "a1lx" => bytes_of(&Av1LayeredImageIndexingProperty::new([0; 3])),
        "iscl" => bytes_of(&props::ImageScaling::new(1, 1, 1, 1)),
        "rref" => bytes_of(&props::RequiredReferenceTypesProperty::new(vec![])),
        "crtt" => bytes_of(&props::CreationTimeProperty::new(0)),
        "mdft" => bytes_of(&props::ModificationTimeProperty::new(0)),
        "udes" => bytes_of(&props::UserDescriptionProperty::new(
            b"en", b"n", b"d", b"t",
        )),
        "altt" => bytes_of(&props::AccessibilityTextProperty::new(b"x", b"en")),
        "aebr" => bytes_of(&props::AutoExposureProperty::new(0, 0)),
        "wbbr" => bytes_of(&props::WhiteBalanceProperty::new(0, 0)),
        "fobr" => bytes_of(&props::FocusProperty::new(0, 0)),
        "afbr" => bytes_of(&props::FlashExposureProperty::new(0, 0)),
        "dobr" => bytes_of(&props::DepthOfFieldProperty::new(0, 0)),
        "pano" => bytes_of(&props::PanoramaProperty::new(Default::default())),
        "tols" => bytes_of(&props::TargetOutputLayerSetProperty::new(0)),
        "wipe" => bytes_of(&props::WipeTransitionEffectProperty::new(Default::default())),
        "zoom" => bytes_of(&props::ZoomTransitionEffectProperty::new(
            Default::default(),
            Default::default(),
        )),
        "fade" => bytes_of(&props::FadeTransitionEffectProperty::new(Default::default())),
        "splt" => bytes_of(&props::SplitTransitionEffectProperty::new(
            Default::default(),
        )),
        "stpe" => bytes_of(&props::SuggestedTransitionPeriodProperty::new(0)),
        "ssld" => bytes_of(&props::SuggestedTimeDisplayDurationProperty::new(0)),
        "prdi" => bytes_of(&props::ProgressiveDerivedImageItemInformationProperty::new(
            Some(0),
            vec![],
        )),
        "sstr" => bytes_of(&props::SingleStreamProperty::new()),
        "cmex" => bytes_of(&props::CameraExtrinsicMatrixProperty::new(
            None, None, None, None, None,
        )),
        "cmin" => bytes_of(&props::CameraIntrinsicMatrixProperty::simplified(1, 0, 0)),
        "cexg" => bytes_of(&props::ConstrainedExtentsGridProperty::new(0, 0, 1, 1)),
        "dadj" => bytes_of(&props::DisparityAdjustmentProperty::new(0)),
        "stag" => bytes_of(&props::StereoAggressorsProperty::new(vec![
            props::StereoAggressor::new(Default::default(), 0),
        ])),
        "reve" => bytes_of(&props::ReferenceViewingEnvironmentProperty::new(
            0, 0, 0, 0, 0, 0,
        )),
        "ndwt" => bytes_of(&props::NominalDiffuseWhiteProperty::new(1)),
        "mskC" => bytes_of(&props::MaskConfigurationProperty::new(8)),
        "ienc" => bytes_of(&isobmff::cenc::ItemEncryptionBox::new(vec![
            isobmff::cenc::SeigKey::new(8, [3; 16], None),
        ])),
        "pasp" => boxed("pasp", &[0u8; 8]),
        "clap" => boxed("clap", &[0u8; 32]),
        "colr" => {
            let mut body = b"nclx".to_vec();
            body.extend_from_slice(&[0u8; 7]);
            boxed("colr", &body)
        }
        "mdcv" => boxed("mdcv", &[0u8; 24]),
        "clli" => boxed("clli", &[0u8; 4]),
        "amve" => bytes_of(&isobmff::visual_ext::AmbientViewingEnvironmentBox::new(
            0, 0, 0,
        )),
        "cclv" => bytes_of(&isobmff::visual_ext::ContentColourVolumeBox::default()),
        "brnd" => bytes_of(&isobmff::item::BrandProperty::new(
            isobmff::segments::FileTypeBox {
                major_brand: *b"isom",
                minor_version: 0,
                compatible_brands: vec![],
            },
        )),
        "hdlp" => bytes_of(&isobmff::item::HandlerProperty::new(*b"vide")),
        "scrb" => bytes_of(&isobmff::scheme::ScrambleSchemeInfoBox::new(
            isobmff::cenc::SchemeTypeBox {
                version: 0,
                flags: 0,
                scheme_type: *b"cenc",
                scheme_version: 0,
                scheme_uri: None,
                trailing: Vec::new(),
            },
        )),
        "stvi" => bytes_of(&isobmff::track_desc::StereoVideoBox::new(0, vec![])),
        "avcC" => boxed("avcC", &[1, 66, 0, 30, 0xFF, 0xE0, 0]),
        "hvcC" => boxed("hvcC", &[0u8; 23]),
        "vvcC" => boxed("vvcC", &[0u8; 32]),
        "av1C" => boxed("av1C", &[0x80, 0, 0, 0]),
        "subs" => boxed("subs", &[0u8; 8]),
        "jpgC" => boxed("jpgC", &[0xFF, 0xD8]),
        "cmpd" => bytes_of(&isobmff::uncv::ComponentDefinitionBox::new(vec![
            isobmff::uncv::ComponentDefinition::new(4),
        ])),
        "uncC" => bytes_of(&isobmff::uncv::UncompressedFrameConfigBox::new(
            [0; 4],
            isobmff::uncv::FrameLayout::new(
                vec![isobmff::uncv::FrameComponent::new(0, 7, 0, 0)],
                0,
                0,
            ),
        )),
        "cpal" => bytes_of(&isobmff::uncv::ComponentPaletteBox::new(
            vec![isobmff::uncv::PaletteComponent::new(1, 7, 0)],
            vec![vec![0xFF]],
        )),
        "cpat" => bytes_of(&isobmff::uncv::ComponentPatternBox::new(
            1,
            1,
            vec![isobmff::uncv::PatternCell::new(0, 1.0)],
        )),
        "sbpm" => bytes_of(&isobmff::uncv::SensorBadPixelsMapBox::new(
            vec![],
            false,
            vec![1],
            vec![],
            vec![],
        )),
        "cloc" => bytes_of(&isobmff::uncv::ChromaLocationBox::new(2)),
        "fpac" => bytes_of(&isobmff::uncv::FramePackingInfoBox::new(3, 1, false)),
        "oinf" => bytes_of(
            &isobmff::operating_points::OperatingPointsInformationProperty::new(
                isobmff::operating_points::OperatingPointsRecord::new(0, vec![], vec![], vec![]),
            ),
        ),
        _ => return None,
    };
    Some(bytes)
}

fn prove_item_property(code: &str) -> std::result::Result<(), String> {
    let bytes = property_bytes(code).ok_or_else(|| format!("no property builder for {code:?}"))?;
    let parsed = match isobmff::image::ItemProperty::parse_box(&bytes) {
        Ok(value) if !matches!(value, isobmff::image::ItemProperty::Opaque(_)) => value,
        _ => {
            let wrapped = boxed(code, &bytes);
            isobmff::image::ItemProperty::parse_box(&wrapped)
                .map_err(|e| format!("{code}: {e:?}"))?
        }
    };
    if matches!(parsed, isobmff::image::ItemProperty::Opaque(_)) {
        return Err(format!("{code:?} parsed opaque"));
    }
    Ok(())
}

fn config_body(bytes: &[u8]) -> &[u8] {
    bytes.get(8..).unwrap_or_default()
}

fn config_bytes(code: &str) -> std::result::Result<Vec<u8>, String> {
    let bytes = match code {
        "vexu" => boxed("vexu", &boxed("eyes", &boxed("stri", &full(0, 0, &[0x03])))),
        "av1C" => boxed("av1C", &[0x80, 0, 0, 0]),
        "vpcC" => {
            let mut body = vec![1, 0, 0, 0];
            body.extend_from_slice(&[0u8; 8]);
            boxed("vpcC", &body)
        }
        "av2c" => boxed("av2c", &[1, 0, 0]),
        "d719" => boxed("d719", &[0, 0, 0, 1, 0]),
        "cuvv" => boxed("cuvv", &[0u8; 22]),
        "v3cC" => boxed("v3cC", &[0u8; 6]),
        "la2c" => boxed("la2c", &[1, 0, 0]),
        "av3c" => boxed("av3c", &[1, 0, 0, 0]),
        "lavc" => boxed("lavc", &[1, 0]),
        "ccst" => bytes_of(&isobmff::image_sequence::CodingConstraintsBox::new(
            false, false, 0,
        )),
        "chnl" => bytes_of(&isobmff::audio_boxes::ChannelLayoutBox::new(0)),
        "dmix" => bytes_of(&isobmff::audio_boxes::DownMixInstructionsBox::new(
            isobmff::audio_boxes::DownMixInstruction::new(0, 0, false, 0),
        )),
        "dfLa" => boxed("dfLa", &full(0, 0, &[0x80, 0, 0, 0])),
        "dca3" => boxed("dca3", &[0xC0]),
        "mhaC" => boxed(
            "mhaC",
            &bytes_of(&isobmff::mpegh::MHADecoderConfigurationRecord::new(
                0,
                0,
                vec![],
            )),
        ),
        "devc" | "decb" | "decw" | "dqcp" | "dsmv" | "dvmr" => bytes_of(&speech_box(code)?),
        "dimC" => bytes_of(&scene_config()),
        "diST" => bytes_of(&isobmff::dims::DimsScriptTypesBox::new(
            "application/ecmascript",
        )),
        "ftab" => bytes_of(&isobmff::timed_text::FontTableBox::new(vec![
            isobmff::timed_text::FontRecord::new(1, b"Serif"),
        ])),
        "esds" => bytes_of(&isobmff::mp4esds::EsdsBox::new(
            isobmff::mp4esds::ESDescriptor::new(1, 0, None, None),
        )),
        "scrb" => bytes_of(&isobmff::scheme::ScrambleSchemeInfoBox::new(
            isobmff::cenc::SchemeTypeBox {
                version: 0,
                flags: 0,
                scheme_type: *b"cenc",
                scheme_version: 0,
                scheme_uri: None,
                trailing: Vec::new(),
            },
        )),
        "dvcC" | "dvvC" => boxed(code, &[0u8; 24]),
        "clli" => boxed("clli", &[0u8; 4]),
        "mdcv" => boxed("mdcv", &[0u8; 24]),
        // `btrt` declares exactly its three rates.
        "btrt" => boxed("btrt", &[0u8; 12]),
        "damr" => boxed("damr", &[0u8; 9]),
        "jpgC" => boxed("jpgC", &[0xFF, 0xD8]),
        "auxi" => boxed("auxi", &full(0, 0, b"urn:x\0")),
        "d263" => boxed("d263", &[0u8; 7]),
        "dawp" => boxed("dawp", &[0u8; 5]),
        "m4ds" => boxed(
            "m4ds",
            &bytes_of(&isobmff::mp4esds::Descriptor::DecoderConfig(
                isobmff::mp4esds::DecoderConfigDescriptor::new(0x20, 4, false, 0, 0, 0, None),
            )),
        ),
        "fiel" => boxed("fiel", &[1, 0]),
        // ISO/IEC 14496-15:2017 10.5.2.2: version, reserved(7)+tier, level, reserved.
        "hvtC" => boxed("hvtC", &[1, 0, 0, 0]),
        // 9.4.3: version, three packed field bytes, numOfArrays = 0.
        "lhvC" => boxed("lhvC", &[1, 0xF0, 0, 0xFC, 0xC3, 0]),
        // conformance suite syntax: FullBox, reserved(6)+LengthSizeMinusOne(2).
        "vvnC" => boxed("vvnC", &full(0, 0, &[0xFF])),
        // A.6.3.1.2 / 7.6.3.2.2: the body is one SEI NAL unit.
        "seib" | "vsib" | "3sib" => boxed(code, &[0x06, 0x18, 0x01, 0x80]),
        // D.3.2: pr_layer_num = 0.
        "qlif" => boxed("qlif", &[0]),
        "svcC" | "mvcC" => boxed(code, &[1, 0x56, 0, 0x1F, 0xFF, 0xE0, 0]),
        "svcP" | "mvcP" => boxed(code, b"\x01a\0"),
        "vwid" => boxed("vwid", &full(0, 0, &[0, 0, 0])),
        "icam" => boxed("icam", &full(0, 0, &[0u8; 59])),
        "ecam" => boxed("ecam", &full(0, 0, &[0u8; 112])),
        // D.3.2: FullBox, three statement bytes, entry_count = 0, the empty
        // overall statement.
        "svmC" => boxed("svmC", &full(0, 0, &[0, 0, 0, 0, 0])),
        _ => boxed(code, &[0u8; 256]),
    };
    Ok(bytes)
}

fn prove_sample_entry_box(code: &str) -> std::result::Result<(), String> {
    if let Some(result) = prove_apple_stereo_box(code) {
        return result;
    }
    let bytes = config_bytes(code)?;
    if let Ok(parsed) = isobmff::image::ItemProperty::parse_box(&bytes)
        && !matches!(parsed, isobmff::image::ItemProperty::Opaque(_))
    {
        return Ok(());
    }
    match code {
        "av1C" => isobmff::av1::Av1ConfigurationBox::parse(&bytes).map(|_| ()),
        "vpcC" => isobmff::vp9::Vp9ConfigurationBox::parse(config_body(&bytes)).map(|_| ()),
        "av2c" | "la2c" => {
            isobmff::avs2::Avs2ConfigurationBox::parse(config_body(&bytes)).map(|_| ())
        }
        "av3c" => isobmff::avs3::Avs3ConfigurationBox::parse(config_body(&bytes)).map(|_| ()),
        "lavc" => isobmff::avs3::LAvsConfigurationBox::parse(config_body(&bytes)).map(|_| ()),
        "ccst" => isobmff::image_sequence::CodingConstraintsBox::parse(&bytes).map(|_| ()),
        "chnl" => isobmff::audio_boxes::ChannelLayoutBox::parse(&bytes).map(|_| ()),
        "dmix" => isobmff::audio_boxes::DownMixInstructionsBox::parse(&bytes).map(|_| ()),
        "btrt" => isobmff::sample_entries::BitRateBox::parse(&bytes).map(|_| ()),
        "dOps" => isobmff::opus::OpusSpecificBox::parse(&bytes).map(|_| ()),
        "dac3" => isobmff::ac3::Ac3SpecificBox::parse(&bytes).map(|_| ()),
        "dec3" => isobmff::ac3::Ec3SpecificBox::parse(&bytes).map(|_| ()),
        "dac4" => isobmff::ac4::Ac4SpecificBox::parse(&bytes).map(|_| ()),
        "ddts" => isobmff::dts::DtsSpecificBox::parse(&bytes).map(|_| ()),
        "srat" => isobmff::init_segment::SamplingRateBox::parse(&bytes).map(|_| ()),
        "txtC" => isobmff::meta_track::TextConfigBox::parse(&bytes).map(|_| ()),
        "uriI" => isobmff::meta_track::UriInitBox::parse(&bytes).map(|_| ()),
        "vttC" => isobmff::subtitle_entries::WebVttConfigurationBox::parse(&bytes).map(|_| ()),
        "dfLa" => isobmff::flac::FlacSpecificBox::parse(config_body(&bytes)).map(|_| ()),
        "dca3" => isobmff::avs3_audio::Ca3SpecificBox::parse(config_body(&bytes)).map(|_| ()),
        "d719" => isobmff::g719::G719SpecificBox::parse(&bytes).map(|_| ()),
        "cuvv" => isobmff::hdr_vivid::CuvvConfigurationBox::parse(&bytes).map(|_| ()),
        "v3cC" => isobmff::v3c_config::V3cConfigurationBox::parse(&bytes).map(|_| ()),
        "mhaC" => {
            isobmff::mpegh::MHADecoderConfigurationRecord::parse(config_body(&bytes)).map(|_| ())
        }
        "esds" => isobmff::mp4esds::EsdsBox::parse_box(&bytes).map(|_| ()),
        "devc" | "decb" | "decw" | "dqcp" | "dsmv" | "dvmr" => {
            isobmff::threegpp2::SpeechSpecificBox::parse(&bytes).map(|_| ())
        }
        "dimC" => isobmff::dims::SceneConfigurationBox::parse(&bytes).map(|_| ()),
        "diST" => isobmff::dims::DimsScriptTypesBox::parse(&bytes).map(|_| ()),
        "ftab" => isobmff::timed_text::FontTableBox::parse(&bytes).map(|_| ()),
        "scrb" => isobmff::scheme::ScrambleSchemeInfoBox::parse(&bytes).map(|_| ()),
        "dvcC" | "dvvC" => {
            isobmff::dovi::DoviDecoderConfigurationRecord::parse(config_body(&bytes)).map(|_| ())
        }
        "damr" => {
            isobmff::threegpp::AmrDecoderSpecificBox::parse_body(config_body(&bytes)).map(|_| ())
        }
        "d263" => {
            isobmff::threegpp::H263DecoderSpecificBox::parse_body(config_body(&bytes)).map(|_| ())
        }
        "dawp" => isobmff::threegpp::AmrwbPlusDecoderSpecificBox::parse_body(config_body(&bytes))
            .map(|_| ()),
        "m4ds" => isobmff::mp4esds::Mpeg4ExtensionDescriptorsBox::parse_box(&bytes).map(|_| ()),
        "carc" => <isobmff::cmaf_ari::CmafAriConfigurationBox as broadcast_core::Parse>::parse(
            &bytes_of(&isobmff::cmaf_ari::CmafAriConfigurationBox::new(1, vec![1])),
        )
        .map(|_| ()),
        "fiel" => isobmff::visual_ext::FieldHandlingBox::parse(config_body(&bytes)).map(|_| ()),
        "vexu" => {
            isobmff::quicktime::VideoExtendedUsageBox::parse(config_body(&bytes)).and_then(|vexu| {
                vexu.stereo_view()
                    .and_then(|eyes| eyes.information())
                    .map(|_| ())
                    .ok_or(isobmff::error::Error::InvalidInput("vexu without stri"))
            })
        }
        "auxi" => isobmff::image_sequence::AuxiliaryTypeInfoBox::parse(&bytes).map(|_| ()),
        "clli" => isobmff::hdr_boxes::ContentLightLevel::parse(config_body(&bytes)).map(|_| ()),
        "mdcv" => {
            isobmff::hdr_boxes::MasteringDisplayColourVolume::parse(config_body(&bytes)).map(|_| ())
        }
        "hvtC" | "lhvC" | "vvnC" | "seib" | "vsib" | "3sib" | "qlif" | "svmC" | "svcC" | "mvcC"
        | "svcP" | "mvcP" | "vwid" | "icam" | "ecam" => {
            return prove_nalu_entry_box(code, &bytes);
        }
        "SmDm" | "CoLL" | "dmlp" | "pcmC" | "silb" | "st3d" | "sv3d" | "udts" | "dvc1" | "iacb"
        | "glbl" => return prove_g4_box(code),
        _ => Err(isobmff::error::Error::InvalidInput(
            "no sample-entry-box proof",
        )),
    }
    .map_err(|e| format!("{code:?}: {e:?}"))
}

fn prove_nalu_entry_box(code: &str, bytes: &[u8]) -> std::result::Result<(), String> {
    let parsed = isobmff::nalu_config_ext::NaluEntryBox::parse_box(bytes)
        .map_err(|e| format!("{code:?}: {e:?}"))?
        .ok_or_else(|| format!("{code:?} is not a NAL-unit entry box"))?;
    if bytes_of(&parsed) != bytes {
        return Err(format!("{code:?}: no byte-exact round trip"));
    }
    Ok(())
}

fn prove_atom(code: &str) -> std::result::Result<(), String> {
    if code == "load" {
        return isobmff::quicktime::PreloadBox::parse_box(&boxed("load", &[0u8; 12]))
            .map(|_| ())
            .map_err(|e| format!("load: {e:?}"));
    }
    if code == "elng" {
        return isobmff::track_desc::ExtendedLanguageBox::parse(&boxed(
            "elng",
            &full(0, 0, b"en\0"),
        ))
        .map(|_| ())
        .map_err(|e| format!("elng: {e:?}"));
    }
    if code == "tlou" {
        let value = isobmff::audio_boxes::TrackLoudnessInfo::from_base(
            isobmff::audio_boxes::LoudnessBaseBox::new(isobmff::audio_boxes::LoudnessKind::Track)
                .with_entries(vec![
                    isobmff::audio_boxes::LoudnessEntry::new(0, 0, 0, 0, 0, 0).with_measurements(
                        vec![isobmff::audio_boxes::LoudnessMeasurement::new(3, 9, 4, 5)],
                    ),
                ]),
        );
        return isobmff::audio_boxes::TrackLoudnessInfo::parse(&bytes_of(&value))
            .map(|_| ())
            .map_err(|e| format!("tlou: {e:?}"));
    }
    if code == "alou" {
        let value = isobmff::audio_boxes::AlbumLoudnessInfo::from_base(
            isobmff::audio_boxes::LoudnessBaseBox::new(isobmff::audio_boxes::LoudnessKind::Album)
                .with_entries(vec![
                    isobmff::audio_boxes::LoudnessEntry::new(0, 0, 0, 0, 0, 0).with_measurements(
                        vec![isobmff::audio_boxes::LoudnessMeasurement::new(3, 9, 4, 5)],
                    ),
                ]),
        );
        return isobmff::audio_boxes::AlbumLoudnessInfo::parse(&bytes_of(&value))
            .map(|_| ())
            .map_err(|e| format!("alou: {e:?}"));
    }
    if code == "ludt" {
        let track = isobmff::audio_boxes::TrackLoudnessInfo::from_base(
            isobmff::audio_boxes::LoudnessBaseBox::new(isobmff::audio_boxes::LoudnessKind::Track)
                .with_entries(vec![
                    isobmff::audio_boxes::LoudnessEntry::new(0, 0, 0, 0, 0, 0).with_measurements(
                        vec![isobmff::audio_boxes::LoudnessMeasurement::new(3, 9, 4, 5)],
                    ),
                ]),
        );
        let value = isobmff::audio_boxes::LoudnessBox::new().with_track(track);
        return isobmff::audio_boxes::LoudnessBox::parse(&bytes_of(&value))
            .map(|_| ())
            .map_err(|e| format!("ludt: {e:?}"));
    }
    let child = match code {
        "loci" => boxed(
            "loci",
            &full(
                0,
                0,
                &[0, 0, b'n', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            ),
        ),
        "strk" => boxed("strk", &boxed("stri", &full(0, 0, &[0u8; 8]))),
        // A plain text atom's body is one NUL-terminated string, so a
        // one-byte body is the whole well-formed atom.
        "albm" | "auth" | "titl" | "dscp" | "perf" | "gnre" | "yrrc" | "name" => boxed(code, &[0]),
        // A copyright atom is a FullBox of length-prefixed notices, and
        // `kind` one whose schemeURI is NUL-terminated.
        "cprt" => boxed(code, &full(0, 0, &[0, 0, 0, 0])),
        "kind" => boxed(code, &full(0, 0, &[0])),
        "hinf" | "hnti" | "tsel" => boxed(code, &[0u8; 64]),
        "clsf" => bytes_of(&isobmff::threegpp::MediaClassificationBox::new(
            *b"BBFC",
            1,
            b"PG".to_vec(),
        )),
        "coll" => bytes_of(&isobmff::threegpp::CollectionNameBox::new(b"Set".to_vec())),
        "kywd" => bytes_of(&isobmff::threegpp::KeywordsBox::new(vec![b"one".to_vec()])),
        "rtng" => bytes_of(&isobmff::threegpp::MediaRatingBox::new(
            *b"BBFC",
            *b"PG13",
            b"12A".to_vec(),
        )),
        "urat" => bytes_of(&isobmff::threegpp::UserRatingBox::new(50)),
        "thmb" => bytes_of(&isobmff::threegpp::ThumbnailBox::new(
            *b"jpeg",
            vec![0xFF, 0xD8],
        )),
        "orie" => bytes_of(&isobmff::threegpp::OrientationInformationBox::new(
            1, 1, true, 0, 0, 0,
        )),
        other => return Err(format!("no atom proof for {other:?}")),
    };
    let parsed = isobmff::metadata::Udta::parse_with(
        &boxed("udta", &child),
        &test_harness::isobmff_limits(),
    )
    .map_err(|e| format!("{code}: {e:?}"))?;
    match parsed.children.first() {
        Some(isobmff::metadata::UdtaChild::Opaque(_)) => Err(format!("{code:?} parsed opaque")),
        Some(_) => Ok(()),
        None => Err(format!("{code:?} produced no child")),
    }
}

fn prove_row(kind: TypedKind, code: &str) -> std::result::Result<(), String> {
    match kind {
        TypedKind::Box => prove_box(code),
        TypedKind::SampleEntry => prove_sample_entry(code),
        TypedKind::SampleEntryBox => prove_sample_entry_box(code),
        TypedKind::ItemProperty => prove_item_property(code),
        TypedKind::QtAtom | TypedKind::UdtaAtom => prove_atom(code),
        TypedKind::ItemType
        | TypedKind::Reference
        | TypedKind::EntityGroup
        | TypedKind::SampleGroup
        | TypedKind::TrackGroup
        | TypedKind::TrackReference
        | TypedKind::TrackSelection
        | TypedKind::KeyNamespace
        | TypedKind::Scheme
        | TypedKind::AuxInfoType
        | TypedKind::ColourType
        | TypedKind::DataReference
        | TypedKind::Brand
        | TypedKind::Handler => prove_enum(kind, code),
    }
}

#[test]
fn every_typed_row_proves_itself() {
    let mut failures = Vec::new();
    for kind in [
        TypedKind::Box,
        TypedKind::QtAtom,
        TypedKind::UdtaAtom,
        TypedKind::SampleEntry,
        TypedKind::SampleEntryBox,
        TypedKind::ItemProperty,
        TypedKind::ItemType,
        TypedKind::Reference,
        TypedKind::EntityGroup,
        TypedKind::SampleGroup,
        TypedKind::TrackGroup,
        TypedKind::TrackReference,
        TypedKind::TrackSelection,
        TypedKind::KeyNamespace,
        TypedKind::Scheme,
        TypedKind::AuxInfoType,
        TypedKind::ColourType,
        TypedKind::DataReference,
        TypedKind::Brand,
        TypedKind::Handler,
    ] {
        for TypedRow { code } in kind.rows() {
            if let Err(problem) = prove_row(kind, code) {
                failures.push(format!("{kind:?} {code:?}: {problem}"));
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn coverage_document_states_the_mp4ra_counts() {
    let Some(loaded) = registry_tables() else {
        eprintln!("SKIP isobmff MP4RA coverage: private checkout absent");
        return;
    };
    let coverage =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/COVERAGE.md"))
            .expect("docs/COVERAGE.md is committed");
    let mut totals = [0usize; 5];
    let mut seen = BTreeSet::new();
    for line in coverage.lines() {
        let Some(rest) = line.strip_prefix("| `") else {
            continue;
        };
        let Some((name, rest)) = rest.split_once(".csv` | ") else {
            continue;
        };
        if !mp4ra::TABLES.iter().any(|t| t.csv == name) {
            continue;
        }
        seen.insert(name.to_string());
        let cells: Vec<&str> = rest.split('|').map(str::trim).collect();
        let numbers: Vec<usize> = cells
            .iter()
            .take(5)
            .map(|cell| {
                cell.parse()
                    .unwrap_or_else(|_| panic!("{name}: {cell:?} is not a count"))
            })
            .collect();
        let (codes, typed, held, unheld, na) =
            (numbers[0], numbers[1], numbers[2], numbers[3], numbers[4]);
        let table = table(name);
        let Some(csv) = csv_codes(name) else {
            return;
        };
        let typed_codes = typed_in(table, &csv);
        let held_codes = pinned(table.untyped_held);
        let unheld_codes = pinned(table.untyped_unheld);
        let na_codes_set = na_codes(table.not_applicable);
        assert_eq!(table.rows, codes, "{name} code count");
        assert_eq!(typed_codes.len(), typed, "{name} typed count");
        assert_eq!(held_codes.len(), held, "{name} held-untyped count");
        assert_eq!(unheld_codes.len(), unheld, "{name} not-held count");
        assert_eq!(na_codes_set.len(), na, "{name} not-applicable count");
        totals[0] += codes;
        totals[1] += typed;
        totals[2] += held;
        totals[3] += unheld;
        totals[4] += na;
    }
    assert_eq!(
        seen.len(),
        mp4ra::TABLES.len(),
        "coverage lists every table"
    );
    let total_line = coverage
        .lines()
        .find(|line| line.starts_with("| **Total** |"))
        .expect("coverage states the MP4RA totals");
    let numbers: Vec<usize> = total_line
        .split('|')
        .skip(2)
        .take(5)
        .map(|cell| cell.trim().parse().unwrap_or(0))
        .collect();
    assert_eq!(numbers, totals, "README MP4RA totals");
    assert_eq!(
        totals[1] + totals[2] + totals[3] + totals[4],
        totals[0],
        "README columns partition the code count"
    );
    let _ = loaded;
}
