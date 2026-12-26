//! Every sample-grouping type registered as a clause of ISO/IEC 14496-12:2026
//! in [`isobmff::registered::SampleGroupType`] names the clause the standard
//! its transcription gives it
//! (`private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md`, the
//! heading above the entry class).
//!
//! Loaded through [`test_fixtures::spec_string`]: skips loudly without the
//! private checkout.

use std::collections::{BTreeMap, BTreeSet};

use isobmff::registered::SampleGroupType;

const TRANSCRIPTION: &str = "mpeg/isobmff/iso-iec-14496-12-2026.md";
const WHO: &str = "sample group clauses";

/// The clause number a heading line of the transcription carries, its title
/// after it (`10.6.2 Syntax` -> `10.6.2`).
fn clause_of(line: &str) -> Option<(String, &str)> {
    let t = line.trim_start();
    let digits: String = t
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if !digits.contains('.') || digits.ends_with('.') {
        return None;
    }
    Some((digits, t))
}

/// Clause numbers of the classes for grouping type `code` in the
/// transcription: the clause 10.x heading above each Syntax subclause that
/// holds a `class ... ('code')` line. A grouping type may have two classes
/// (`roll` and `prol` share 10.1).
fn find_clauses(text: &str, code: &str) -> BTreeSet<String> {
    let unpadded = code.trim_end_matches(' ');
    let quoted_sq = format!("'{unpadded}'");
    let quoted_pad = format!("'{unpadded} '");
    let mut out = BTreeSet::new();
    let mut heading: Option<String> = None;
    for line in text.lines() {
        if let Some((n, _title)) = clause_of(line) {
            heading = Some(n);
            continue;
        }
        let is_class = line.contains("class") && line.contains("Entry");
        let has_code = line.contains(&quoted_sq) || line.contains(&quoted_pad);
        if is_class
            && has_code
            && let Some(s) = &heading
        {
            let mut parts: Vec<&str> = s.split('.').collect();
            if parts.len() >= 2 {
                parts.truncate(2);
            }
            out.insert(parts.join("."));
        }
    }
    out
}

#[test]
fn sample_group_clauses_match_the_iso_iec_14496_12_2026_transcription() {
    let Some(text) = test_fixtures::spec_string(TRANSCRIPTION, WHO) else {
        eprintln!("SKIP: private checkout absent, cannot check {TRANSCRIPTION}");
        return;
    };
    // The entry classes of clause 10.1 to 10.13 in the transcription.
    let classes: BTreeMap<&str, (&str, &str)> = BTreeMap::from([
        ("roll", ("10.1", "RollRecoveryEntry")),
        ("prol", ("10.1", "AudioPreRollEntry")),
        ("rash", ("10.2", "RateShareEntry")),
        ("alst", ("10.3", "AlternativeStartupEntry")),
        ("rap ", ("10.4", "VisualRandomAccessEntry")),
        ("tele", ("10.5", "TemporalLevelEntry")),
        ("sap ", ("10.6", "SAPEntry")),
        ("stmi", ("10.7", "SampleToMetadataItemEntry")),
        ("drap", ("10.8", "VisualDRAPEntry")),
        ("pasr", ("10.9", "PixelAspectRatioEntry")),
        ("casg", ("10.10", "CleanApertureEntry")),
        ("edrp", ("10.11", "VisualEdrapEntry")),
        ("esgh", ("10.12", "EssentialDescriptionsHierarchyEntry")),
        ("it35", ("10.13", "T35SampleGroupEntry")),
    ]);
    let mut seen = 0usize;
    for (code, (want, class)) in &classes {
        let found = find_clauses(&text, code);
        assert!(
            found.contains(*want),
            "{code}: transcription clauses {found:?} for {class}, expected {want}"
        );
        let ty =
            SampleGroupType::from_fourcc(*code.as_bytes().first_chunk::<4>().expect("four bytes"));
        // The label of the standard enum variant carries the clause.
        let label = format!("{ty:?}");
        assert!(
            !label.starts_with("Other"),
            "{code} must be a named SampleGroupType"
        );
        seen += 1;
    }
    assert_eq!(seen, classes.len());
}

#[test]
fn registered_sample_group_types_name_the_transcription_clause() {
    let Some(text) = test_fixtures::spec_string(TRANSCRIPTION, WHO) else {
        eprintln!("SKIP: private checkout absent, cannot check {TRANSCRIPTION}");
        return;
    };
    // The documentation of `SampleGroupType` in registered.rs carries one
    // clause number for each ISO/IEC 14496-12:2026 grouping type.
    let src = include_str!("../../src/registered.rs");
    let start = src
        .find("SampleGroupType {")
        .expect("SampleGroupType block");
    let block = &src[start..src[start..].find("}\n}\n").expect("end of block") + start];
    let mut checked = 0usize;
    for line in block.lines() {
        let Some(code) = line.split("b\"").nth(1).and_then(|r| r.split('"').next()) else {
            continue;
        };
        let Some(pos) = line.find("ISO/IEC 14496-12:2026") else {
            continue;
        };
        let rest = &line[pos + "ISO/IEC 14496-12:2026".len()..];
        let clause: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let unpadded = code.trim_end_matches(' ');
        let found = find_clauses(&text, unpadded);
        assert!(
            !found.is_empty(),
            "{code}: no entry class in the transcription"
        );
        assert!(
            found.contains(clause.trim_end_matches('.')),
            "{code}: registered.rs clause {clause:?} not in transcription clauses {found:?}"
        );
        checked += 1;
    }
    assert!(
        checked >= 14,
        "only {checked} ISO/IEC 14496-12:2026 grouping types checked"
    );
}
