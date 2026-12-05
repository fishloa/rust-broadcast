//! Tripwire: public tuple fields are limited to the reasoned wire newtypes.
//!
//! All published crates keep their ids, errors and policy values behind a
//! constructor and an accessor. `broadcast-codec` and `broadcast-bitstream`
//! additionally keep every named public struct field private.
//!
//! **This is a lexical tripwire, not a proof.** It detects a `pub` field only
//! in the named-field form and the one-line tuple form, with the struct header
//! and its opening brace on the same line; a field written through a macro or
//! split across lines can evade it, so code review is the real control.

use workspace_guards::src_files;

use crate::public_fields_data::{UNPUBLISHED, WIRE_NEWTYPES};

/// Crates whose named public struct fields must be private.
pub const PRIVATE_NAMED_FIELDS: &[&str] = &["broadcast-bitstream", "broadcast-codec"];

/// Whether a struct-body line begins a field with an unrestricted `pub`.
fn is_pub_field(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("pub ") else {
        return false;
    };
    if rest.starts_with("fn ")
        || rest.starts_with("const ")
        || rest.starts_with("type ")
        || rest.starts_with("struct ")
        || rest.starts_with("enum ")
        || rest.starts_with("trait ")
        || rest.starts_with("use ")
        || rest.starts_with("mod ")
    {
        return false;
    }
    rest.contains(':')
}

fn is_wire_newtype(name: &str, type_name: &str) -> bool {
    WIRE_NEWTYPES
        .iter()
        .any(|(crate_name, allowed, _)| *crate_name == name && *allowed == type_name)
}

/// Findings as `"crate: file:line: …"`, with the offending line quoted.
fn scan(name: &str, files: &[(String, String)], private_named: bool) -> Vec<String> {
    let mut problems = Vec::new();
    for (path, body) in files {
        let production = workspace_guards::scan::non_test_source(body);
        let mut struct_name: Option<String> = None;
        let mut depth: usize = 0;
        for (number, line) in production.lines().enumerate() {
            let trimmed = line.trim();
            let mut rest = trimmed;
            loop {
                if struct_name.is_none() {
                    let Some(start) = rest.find("pub struct ") else {
                        break;
                    };
                    let after = &rest[start + "pub struct ".len()..];
                    let type_name = after
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect::<String>();
                    let open_tuple = after.find('(');
                    let open_brace = after.find('{');
                    if let Some(tuple) = open_tuple
                        && open_brace.is_none_or(|brace| tuple < brace)
                    {
                        let tuple_body = &after[tuple..];
                        if tuple_body.contains("pub ") && !is_wire_newtype(name, &type_name) {
                            problems.push(format!(
                                "{name}: {path}:{}: public tuple field in `{type_name}`: {trimmed}",
                                number + 1
                            ));
                        }
                        break;
                    }
                    let Some(brace) = open_brace else {
                        break;
                    };
                    struct_name = Some(type_name);
                    depth = 1;
                    rest = &after[brace + 1..];
                    continue;
                }
                if private_named && is_pub_field(rest.trim_start()) {
                    let type_name = struct_name.as_deref().unwrap_or_default();
                    problems.push(format!(
                        "{name}: {path}:{}: public field in `{type_name}`: {trimmed}",
                        number + 1
                    ));
                }
                depth += rest.matches('{').count();
                depth = depth.saturating_sub(rest.matches('}').count());
                if depth == 0 {
                    struct_name = None;
                }
                break;
            }
        }
    }
    problems
}

fn published_members() -> Vec<String> {
    workspace_guards::workspace_members()
        .into_iter()
        .filter(|name| !UNPUBLISHED.contains(&name.as_str()))
        .collect()
}

#[test]
fn public_struct_fields_are_private() {
    let mut problems = Vec::new();
    for name in published_members() {
        let private_named = PRIVATE_NAMED_FIELDS.contains(&name.as_str());
        problems.extend(scan(&name, &src_files(&name), private_named));
    }
    assert!(
        problems.is_empty(),
        "public tuple fields need a constructor and accessor (or a reasoned wire exception):\n{}",
        problems.join("\n")
    );
}

#[test]
fn table_names_are_workspace_members() {
    let members = workspace_guards::workspace_members();
    for name in PRIVATE_NAMED_FIELDS {
        assert!(
            members.iter().any(|m| m == name),
            "public_fields: `{name}` is not a workspace member"
        );
    }
    for (name, _, reason) in WIRE_NEWTYPES {
        assert!(
            members.iter().any(|m| m == name),
            "public_fields: `{name}` is not a workspace member"
        );
        assert!(
            !reason.is_empty(),
            "public_fields: missing reason for `{name}`"
        );
    }
    for name in UNPUBLISHED {
        assert!(
            members.iter().any(|m| m == name),
            "public_fields: `{name}` is not a workspace member"
        );
    }
}

#[test]
fn detector_bites() {
    let files = vec![(
        "src/a.rs".to_string(),
        "pub struct Good { hidden: u8 }\n\
         pub struct Bad { pub field: u8 }\n\
         pub struct Tuple(pub u8);\n\
         pub struct Wire(pub u8);\n\
         pub struct WithMethod { hidden: u8 }\n\
         impl WithMethod { pub fn value(&self) -> u8 { self.hidden } }\n"
            .to_string(),
    )];
    let found = scan("synthetic", &files, true);
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(found[0].contains("public field in `Bad`"), "{found:?}");
    assert!(
        found[1].contains("public tuple field in `Tuple`"),
        "{found:?}"
    );
    let wire = vec![(
        "src/a.rs".to_string(),
        "pub struct HandshakeExtensions(pub u8);\n".to_string(),
    )];
    assert!(scan("srt-runtime", &wire, false).is_empty());
}
