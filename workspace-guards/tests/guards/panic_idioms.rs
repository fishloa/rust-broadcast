//! Lexical tripwire (audit S3): no panicking idiom in non-test code of a table
//! crate. Library parse/serialize/convert paths must return a typed error for
//! hostile input, never `.unwrap()` / `panic!` / `unreachable!` / `todo!` /
//! `unimplemented!`, and never `.expect(..)` except in the one form of
//! `reasoned_expect`. Hostile input must never reach an `expect`.
//! `#[cfg(test)]` modules are exempt; any other exception is added to the
//! crate's `allow` with a reason, pinned to the exact source text. A tripwire is lexical, not a proof
//! (an index `buf[i]` can still panic): the behavioural half is each crate's
//! `hostility` test.

use workspace_guards::src_files;

pub struct Crate {
    pub name: &'static str,
    /// `(file suffix, line substring, reason)`.
    pub allow: &'static [(&'static str, &'static str, &'static str)],
}

const FORBIDDEN: &[&str] = &[
    ".unwrap()",
    "panic!(",
    "unreachable!(",
    "todo!(",
    "unimplemented!(",
];

/// The source without its test code: every test-only item (`#[cfg(test)]`,
/// `#[cfg(all(test, ..))]`), blanked so line numbers still match the file.
fn non_test(body: &str) -> String {
    workspace_guards::scan::without_attributed_items(
        body,
        workspace_guards::scan::test_only_attribute,
    )
}

/// Where the type or the code before it guarantees an `expect` cannot fail:
/// a fixed-size chunk, a `NonZero` of a literal, a literal parse, or a slice
/// whose `.len()` the line before checked.
const GUARANTEED_FORMS: &[&str] = &[
    "chunks_exact(",
    "split_first_chunk",
    "split_last_chunk",
    "first_chunk",
    "last_chunk",
    "as_chunks",
    "NonZero",
    "\".parse",
];

/// Whether `line` is `.expect("why it cannot fail")` on a guaranteed form: the
/// message is a string literal of more than one word (the reason), and this
/// line or the one before it names one of `GUARANTEED_FORMS` or checks a
/// `.len()`. An `expect` on anything that depends on input is not this form.
fn reasoned_expect(line: &str, before: &str) -> bool {
    let Some(at) = line.find(".expect(") else {
        return false;
    };
    let message = line[at + ".expect(".len()..]
        .trim_start()
        .strip_prefix('"')
        .and_then(|m| m.split('"').next())
        .unwrap_or_default();
    message.trim().contains(' ')
        && [line, before].iter().any(|l| {
            GUARANTEED_FORMS.iter().any(|f| l.contains(f)) || (*l == before && l.contains(".len()"))
        })
}

fn hits_in(body: &str) -> Vec<(usize, String)> {
    let text = non_test(body);
    let mut before = "";
    let mut hits = Vec::new();
    for (n, l) in text.lines().enumerate() {
        let t = l.trim_start();
        if !t.starts_with("//") {
            let bare = FORBIDDEN.iter().any(|f| l.contains(f));
            let bad_expect = l.contains(".expect(") && !reasoned_expect(l, before);
            if bare || bad_expect {
                hits.push((n + 1, l.trim().to_string()));
            }
        }
        if !t.is_empty() {
            before = l;
        }
    }
    hits
}

fn problems_in(c: &Crate, files: &[(String, String)]) -> Vec<String> {
    let mut problems = Vec::new();
    for (path, body) in files {
        for (n, line) in hits_in(body) {
            if c.allow
                .iter()
                .any(|(f, sub, _)| path.ends_with(f) && line.contains(sub))
            {
                continue;
            }
            problems.push(format!("{}: {path}:{n}: {line}", c.name));
        }
    }
    problems
}

#[test]
fn no_panicking_idiom_in_non_test_code() {
    let mut problems = Vec::new();
    for c in crate::panic_idioms_data::TABLE {
        let files = src_files(c.name);
        assert!(
            !files.is_empty(),
            "{}: scan found no files under src",
            c.name
        );
        problems.extend(problems_in(c, &files));
    }
    assert!(
        problems.is_empty(),
        "panicking idiom in non-test code (return a typed error, or allow-list with a reason):\n{}",
        problems.join("\n")
    );
}

#[test]
fn table_names_are_workspace_members() {
    let names: Vec<&str> = crate::panic_idioms_data::TABLE
        .iter()
        .map(|c| c.name)
        .collect();
    crate::common::assert_names_are_members("panic_idioms", &names);
}

/// The scanner must bite.
#[test]
fn scanner_bites() {
    assert_eq!(hits_in("fn f() {\n    x.unwrap();\n}\n").len(), 1);
    assert_eq!(hits_in("fn f() {\n    x.expect(\"m\");\n}\n").len(), 1);
    assert_eq!(hits_in("fn f() {\n    panic!(\"no\");\n}\n").len(), 1);
    assert_eq!(hits_in("fn f() {\n    todo!();\n}\n").len(), 1);
    assert_eq!(hits_in("fn f() {\n    unimplemented!();\n}\n").len(), 1);
    assert_eq!(hits_in("fn f() {\n    unreachable!();\n}\n").len(), 1);
    assert!(hits_in("fn f() {}\n#[cfg(test)]\nmod t { fn g() { x.unwrap(); } }\n").is_empty());
    assert!(hits_in("// x.unwrap()\nfn f() {}\n").is_empty());
}

#[test]
fn allow_entry_pins_file_and_text() {
    let c = Crate {
        name: "probe",
        allow: &[("a.rs", "x.unwrap()", "reason")],
    };
    let files = vec![
        (
            "src/a.rs".to_string(),
            "fn f() {\n    x.unwrap();\n}\n".to_string(),
        ),
        (
            "src/b.rs".to_string(),
            "fn f() {\n    x.unwrap();\n}\n".to_string(),
        ),
    ];
    let problems = problems_in(&c, &files);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("src/b.rs"));
}

#[test]
fn a_test_module_in_the_middle_does_not_hide_the_code_after_it() {
    let body = "#[cfg(test)]\nmod t {\n    fn f() {}\n}\n#[ignore]\nfn g() { x.unwrap(); }\n";
    let hits = hits_in(body);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].0, 6, "the line number is the one in the file");
}

#[test]
fn a_reasoned_expect_on_a_guaranteed_form_passes() {
    for body in [
        "fn f() {\n    let a: [u8; 2] = c.try_into().expect(\"chunks_exact(2) yields 2 bytes\");\n}\n",
        "fn f() {\n    let (h, _) = b.split_first_chunk::<4>().expect(\"the slice holds four bytes\");\n}\n",
        "fn f() {\n    let h = b.first_chunk::<2>().expect(\"two bytes were checked\");\n}\n",
        "fn f() {\n    let n = NonZeroU32::new(25).expect(\"25 is not zero\");\n}\n",
        "fn f() {\n    let v: u32 = \"90000\".parse().expect(\"a literal that parses\");\n}\n",
        "fn f() {\n    if b.len() < 4 { return; }\n    let a: [u8; 4] = b[..4].try_into().expect(\"four bytes checked above\");\n}\n",
        "fn f() {\n    let (c, _) = b.as_chunks::<3>();\n    let a = c.first().copied().expect(\"as_chunks of a checked slice\");\n}\n",
    ] {
        assert!(hits_in(body).is_empty(), "{body}");
    }
}

#[test]
fn an_expect_on_input_or_without_a_reason_is_flagged() {
    for body in [
        "fn f() {\n    let v = parse(b).expect(\"parsed\");\n}\n",
        "fn f() {\n    let v = map.get(&k).expect(\"the key is in the map\");\n}\n",
        "fn f() {\n    let a = c.try_into().expect(\"chunks_exact\");\n}\n",
        "fn f() {\n    let a = b.first_chunk::<2>().expect(\"x\");\n}\n",
        "fn f() {\n    let a = b[..4].try_into().expect(\"four bytes\");\n}\n",
        "fn f() {\n    let a = b.first_chunk::<2>().unwrap();\n}\n",
        "fn f() {\n    let a = b.first_chunk::<2>().expect(\"two bytes\").unwrap();\n}\n",
    ] {
        assert_eq!(hits_in(body).len(), 1, "{body}");
    }
}
