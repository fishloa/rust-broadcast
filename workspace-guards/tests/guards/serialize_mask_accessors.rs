//! The accessor half of the serializer-mask guard (#4632).
//!
//! `serialize_mask` reads serializers. A spec enum's catch-all arm
//! (`Reserved(v)`, `Unknown(v)`, `Other(v)`) can hide the same silent wrap in
//! the accessor that turns the enum back into its field value
//! (`Self::Reserved(v) => v & 0x07`): an out-of-range carried value is written
//! as a different one, and no serializer line shows it. The arm must carry a
//! value its field can hold (`broadcast_core::reserved::FieldValue`, which
//! cannot be built wider than the field), so the accessor returns it unchanged.
//!
//! The scan is workspace-wide and has no allowlist: a match arm in a function
//! that returns an integer, whose pattern binds a variant payload and whose
//! value masks, shifts or narrows that binding, is a hit. A tripwire is
//! lexical, not a proof; code review is the real control.

use workspace_guards::{src_files, workspace_members};

const INTEGER_RETURNS: &[&str] = &[
    "-> u8", "-> u16", "-> u32", "-> u64", "-> usize", "-> i8", "-> i16", "-> i32", "-> i64",
];
const NARROWING_CASTS: &[&str] = &[" as u8", " as u16", " as i8", " as i16"];

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn bindings(pattern: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = pattern;
    while let Some(open) = rest.find('(') {
        let Some(close) = rest[open..].find(')') else {
            break;
        };
        let inner = rest[open + 1..open + close].trim().trim_start_matches('*');
        if !inner.is_empty()
            && inner.chars().all(is_ident_char)
            && inner
                .chars()
                .next()
                .is_some_and(|c| c.is_lowercase() || c == '_')
        {
            out.push(inner.to_string());
        }
        rest = &rest[open + close + 1..];
    }
    out
}

fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        !before.is_some_and(is_ident_char) && !after.is_some_and(is_ident_char)
    })
}

fn narrows(expr: &str, binding: &str) -> bool {
    if expr.contains("fit_") || !contains_word(expr, binding) {
        return false;
    }
    let squeezed: String = expr
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(&format!("{binding}.get()"), binding)
        .replace(&format!("{binding}.0"), binding);
    let masked = squeezed.match_indices(" & ").any(|(i, _)| {
        let left = squeezed[..i].trim_end_matches(')');
        let right = &squeezed[i + 3..];
        left.ends_with(binding) || right.trim_start_matches('(').starts_with(binding)
    });
    let shifted = squeezed.contains(&format!("{binding} <<"))
        || squeezed.contains(&format!("{binding} >>"))
        || squeezed.contains(&format!("{binding} %"));
    let cast = NARROWING_CASTS
        .iter()
        .any(|c| squeezed.contains(&format!("{binding}{c}")));
    let clamped = squeezed.contains(&format!("{binding}.min("));
    masked || shifted || cast || clamped
}

pub fn accessor_hits(body: &str) -> Vec<(usize, String)> {
    let prod = workspace_guards::scan::non_test_source_blanked(body);
    let lines: Vec<&str> = prod.lines().collect();
    let mut returns_integer = false;
    let mut out = Vec::new();
    for (n, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if line.contains("fn ") {
            returns_integer = INTEGER_RETURNS.iter().any(|r| line.contains(r));
        }
        if !returns_integer {
            continue;
        }
        let Some((pattern, tail)) = line.split_once("=>") else {
            continue;
        };
        if !pattern.contains('(') {
            continue;
        }
        let mut expr = tail.to_string();
        if tail.trim().is_empty() || tail.trim() == "{" {
            for next in lines.iter().skip(n + 1).take(3) {
                expr.push(' ');
                expr.push_str(next.trim());
            }
        }
        if bindings(pattern).iter().any(|b| narrows(&expr, b)) {
            out.push((n + 1, line.to_string()));
        }
    }
    out
}

#[test]
fn no_catch_all_accessor_masks_its_carried_value() {
    let mut problems = Vec::new();
    for name in workspace_members() {
        for (path, body) in src_files(&name) {
            for (n, line) in accessor_hits(&body) {
                problems.push(format!("{name}: {path}:{n}: {line}"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "an accessor must write a catch-all arm's carried value as it is: \
         carry a `broadcast_core::reserved::FieldValue` instead of masking a \
         `u8`:\n{}",
        problems.join("\n")
    );
}

#[test]
fn accessor_scanner_bites_on_the_masking_arm() {
    let masked = "pub const fn to_u8(self) -> u8 {\n    match self {\n        Self::A => 0,\n        Self::Reserved(v) => v & 0x07,\n    }\n}\n";
    assert_eq!(accessor_hits(masked).len(), 1);
    let reversed = "fn raw(self) -> u8 {\n    match self {\n        Self::Reserved(r) => MASK & r,\n    }\n}\n";
    assert_eq!(accessor_hits(reversed).len(), 1);
    let cast = "fn value(&self) -> u8 {\n    match self {\n        Self::Unknown(v) => *v as u8,\n    }\n}\n";
    assert_eq!(accessor_hits(cast).len(), 1);
    let multi = "fn to_bits(self) -> u8 {\n    match self {\n        Self::Reserved(v) => {\n            v & 0x03\n        }\n    }\n}\n";
    assert_eq!(accessor_hits(multi).len(), 1);
    let wrapped = "fn to_u8(self) -> u8 {\n    match self {\n        Self::Reserved(v) => v.get() & 0x07,\n    }\n}\n";
    assert_eq!(accessor_hits(wrapped).len(), 1);
    let either = "const fn value(self) -> u8 {\n    match self {\n        Self::A(v) | Self::B(v) => v & ACCURACY_MAX,\n    }\n}\n";
    assert_eq!(accessor_hits(either).len(), 1);
}

#[test]
fn accessor_scanner_passes_the_exact_forms() {
    let exact = "pub fn to_u8(self) -> u8 {\n    match self {\n        Self::Reserved(v) => v.get(),\n    }\n}\n";
    assert!(accessor_hits(exact).is_empty());
    let checked = "fn to_u8(self) -> Result<u8> {\n    match self {\n        Self::Reserved(v) => fit_mask(v, 0x07, \"f\")?,\n    }\n}\n";
    assert!(accessor_hits(checked).is_empty());
    let from = "pub fn from_u8(v: u8) -> Self {\n    match v & 0x07 {\n        0 => Self::A,\n        other => Self::Reserved(FieldValue::from_bits(other)),\n    }\n}\n";
    assert!(accessor_hits(from).is_empty());
    let unrelated = "fn len(&self) -> usize {\n    match self {\n        Self::Data(d) => d.len() & 0x07,\n    }\n}\n";
    assert!(accessor_hits(unrelated).is_empty());
}
