//! Lexical tripwire (streaming-first Phase 6): nothing reads a whole input.
//!
//! Every media capture is streamed through a container stage or scanner in
//! bounded chunks, and every small document goes through
//! `broadcast_common::bounded` with a named [`broadcast_common::bounded::Limit`].
//! A new `fs::read(path)` of a capture compiles, passes every test on a small
//! fixture and exhausts a host's memory on a real file; this guard fails CI on
//! it. It also bans the whole-input IR (`transmux::Media`/`transmux::Track`)
//! and the deleted `broadcast_common::mux` traits, and keeps the dev-only
//! `test_harness` out of production `src/`.
//!
//! The scope is every workspace member's non-test `src/` and its `examples/`,
//! plus the out-of-workspace `demo/` and `tools/differential-sweep/` roots.
//! `#[cfg(test)]` code, `tests/` and `benches/` are out of scope. The one
//! allowlisted site is the body of `broadcast-common/src/bounded.rs`.
//!
//! **This is a lexical tripwire, not a proof.** A helper built at runtime or
//! spelled through a macro evades it; code review is the real control.

use workspace_guards::scan::{
    blank_comments_and_strings, test_starting_attribute, without_attributed_items,
};
use workspace_guards::{crate_dir, rs_files, src_files};

pub struct Crate {
    pub name: &'static str,
    /// `(file suffix, reason)`: every hit in a matching file is allowed.
    pub allow: &'static [(&'static str, &'static str)],
}

/// Whole-input read calls, matched as plain substrings. `read_to_end(` and
/// `read_to_string(` also match their method and trait forms
/// (`.read_to_end(`, `io::read_to_string(`, `AsyncReadExt::read_to_end(`), and
/// `fs::read(`/`fs::read_to_string(` also match the `tokio::fs` forms.
const READ_NEEDLES: &[&str] = &[
    "fs::read(",
    "fs::read_to_string(",
    "read_to_end(",
    "read_to_string(",
];

/// Whole paths, matched with a trailing identifier boundary so
/// `transmux::TrackSpec` does not count as `transmux::Track`.
const PATH_NEEDLES: &[&str] = &[
    "broadcast_common::mux",
    "transmux::Media",
    "transmux::Track",
    "transmux::ir::Media",
    "transmux::ir::Track",
];

/// The whole-file playout reference path and the whole-input/whole-output CLI
/// bridge (`run_bytes*`), which live in `test_harness` and hold every sample
/// or every output byte in memory.
const WHOLE_FILE_WORDS: &[&str] = &[
    "probe_and_demux",
    "demux_identified",
    "collect_streaming_media",
    "FileIngestSession",
    "ParsedFile",
    "ParsedTrack",
    "run_bytes",
    "run_bytes_with",
    "MemoryEmit",
    "run_all",
    "check_container_codec",
];

/// Parameter names a public function uses for a whole container, capture or
/// file as `&[u8]` (`source` in the whole-file form `StillImage::data_bytes`/
/// `reemit_into` had, #4331; `fmp4`, `ts`, `mp4` in `Repackage::run`,
/// `media_doctor::run_all`): a caller streams byte ranges or packets instead.
/// `bytes` and `data` are not listed: every small wire parser takes one.
const WHOLE_INPUT_PARAMS: &[&str] = &[
    "source", "fmp4", "mp4", "ts", "ts_bytes", "capture", "file", "image", "stream",
];

/// The `test-support` convention (media-doctor, media-plane): a feature that is
/// not default and is documented as test-only, so an item gated behind it, or
/// behind `test`, is test code.
const TEST_SUPPORT_CFG: &str = "cfg(any(test, feature = \"test-support\"))";

/// The differential sweep's `baseline` arm builds against the last published
/// crates, which only have the whole-buffer entry points; nothing else uses it.
const BASELINE_CFG: &str = "cfg(feature = \"baseline\")";

fn attribute_body(attr: &str) -> &str {
    let trimmed = attr.trim();
    let inner = trimmed.strip_prefix("#[").unwrap_or(trimmed);
    inner.strip_suffix(']').unwrap_or(inner).trim()
}

fn test_code_attribute(attr: &str) -> bool {
    test_starting_attribute(attr) || attribute_body(attr) == TEST_SUPPORT_CFG
}

fn baseline_or_test_attribute(attr: &str) -> bool {
    test_code_attribute(attr) || attribute_body(attr) == BASELINE_CFG
}

/// The dev-only test bridge crate. It is never a production dependency.
const TEST_HARNESS: &str = "test_harness";

const OUTSIDE_WORKSPACE_ROOTS: &[&str] = &["demo", BASELINE_ROOT];

const BASELINE_ROOT: &str = "tools/differential-sweep";

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Whether `text` contains `needle` as a whole path: the byte after it is not
/// an identifier character.
fn contains_path(text: &str, needle: &str) -> bool {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(offset) = text[from..].find(needle) {
        let end = from + offset + needle.len();
        if bytes.get(end).is_none_or(|c| !is_ident(*c)) {
            return true;
        }
        from = end;
    }
    false
}

/// Whether `text` contains `needle` not glued to a longer identifier before it
/// (`source: &[u8]`, not `metadata_source: &[u8]`).
fn contains_path_start(text: &str, needle: &str) -> bool {
    text.match_indices(needle)
        .any(|(at, _)| at == 0 || !is_ident(text.as_bytes()[at - 1]))
}

/// Public signatures can wrap across lines (`pub fn run_all(\n    ts: &[u8],
/// ...)`). Group the lines up to the body brace so the whole-input parameter
/// check sees a wrapped signature the same way it sees a one-line one.
fn public_signature_bodies(blanked: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut lines = blanked.lines().enumerate().peekable();
    while let Some((n, line)) = lines.next() {
        if !contains_path_start(line, "pub fn") && !contains_path_start(line, "pub async fn") {
            continue;
        }
        let mut signature = line.to_string();
        for (_, next) in lines.by_ref() {
            signature.push('\n');
            signature.push_str(next);
            if next.contains('{') || next.trim_end().ends_with(';') {
                break;
            }
        }
        out.push((n + 1, signature));
    }
    out
}

/// Whether `text` contains `word` as a whole identifier.
fn contains_word(text: &str, word: &str) -> bool {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(offset) = text[from..].find(word) {
        let begin = from + offset;
        let end = begin + word.len();
        let starts = begin == 0 || !is_ident(bytes[begin - 1]);
        let ends = bytes.get(end).is_none_or(|c| !is_ident(*c));
        if starts && ends {
            return true;
        }
        from = end;
    }
    false
}

/// Line numbers of `use` statements that import `Media` or `Track` from
/// `transmux` as a group (`use transmux::{CmafMuxStage, Media};`). The direct
/// form `use transmux::Media;` is caught by [`PATH_NEEDLES`].
fn transmux_ir_imports(blanked: &str) -> Vec<usize> {
    let bytes = blanked.as_bytes();
    let mut hits = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let is_use = bytes[i..].starts_with(b"use")
            && (i == 0 || !is_ident(bytes[i - 1]))
            && bytes.get(i + 3).is_none_or(|c| !is_ident(*c));
        if is_use {
            let end = bytes[i..]
                .iter()
                .position(|&c| c == b';')
                .map(|offset| i + offset)
                .unwrap_or(bytes.len());
            let statement = &blanked[i..end];
            if contains_word(statement, "transmux")
                && (contains_word(statement, "Media") || contains_word(statement, "Track"))
            {
                hits.push(blanked[..i].matches('\n').count() + 1);
            }
            i = end + 1;
            continue;
        }
        i += 1;
    }
    hits
}

fn scan_text(text: &str, include_test_harness: bool) -> Vec<(usize, String)> {
    scan_text_with(text, include_test_harness, test_code_attribute)
}

fn scan_text_with(
    text: &str,
    include_test_harness: bool,
    test_code: fn(&str) -> bool,
) -> Vec<(usize, String)> {
    let non_test = without_attributed_items(text, test_code);
    let body = blank_comments_and_strings(&non_test);
    let mut hits = Vec::new();
    for (index, line) in body.lines().enumerate() {
        let n = index + 1;
        let mut reported = false;
        for needle in READ_NEEDLES {
            if line.contains(needle) {
                hits.push((n, format!("`{needle}`")));
                reported = true;
                break;
            }
        }
        if !reported {
            for needle in PATH_NEEDLES {
                if contains_path(line, needle) {
                    hits.push((n, format!("`{needle}`")));
                    reported = true;
                    break;
                }
            }
        }
        if !reported {
            for word in WHOLE_FILE_WORDS {
                if contains_word(line, word) {
                    hits.push((n, format!("`{word}`")));
                    reported = true;
                    break;
                }
            }
        }
        if !reported && line.contains("pub fn") {
            for param in WHOLE_INPUT_PARAMS {
                let needle = format!("{param}: &[u8]");
                if contains_path_start(line, &needle) {
                    hits.push((n, format!("`{needle}` in a public function")));
                    reported = true;
                    break;
                }
            }
        }
        if !reported && include_test_harness && contains_word(line, TEST_HARNESS) {
            hits.push((n, format!("`{TEST_HARNESS}`")));
        }
    }
    for (n, signature) in public_signature_bodies(&body) {
        if hits.iter().any(|(line, _)| *line == n) {
            continue;
        }
        for param in WHOLE_INPUT_PARAMS {
            let needle = format!("{param}: &[u8]");
            if contains_path_start(&signature, &needle) {
                hits.push((n, format!("`{needle}` in a public function")));
                break;
            }
        }
    }
    for n in transmux_ir_imports(&body) {
        if !hits.iter().any(|(line, _)| *line == n) {
            hits.push((n, "`Media`/`Track` imported from `transmux`".to_string()));
        }
    }
    hits.sort();
    hits.dedup();
    hits
}

fn allowed(c: &Crate, path: &str) -> bool {
    c.allow.iter().any(|(suffix, _)| path.ends_with(suffix))
}

fn scan_file(c: &Crate, path: &str, text: &str, include_test_harness: bool, out: &mut Vec<String>) {
    if allowed(c, path) {
        return;
    }
    for (n, needle) in scan_text(text, include_test_harness) {
        out.push(format!("{}: {path}:{n}: {needle}", c.name));
    }
}

fn example_files(name: &str) -> Vec<(String, String)> {
    let root = crate_dir(name);
    let dir = root.join("examples");
    if !dir.is_dir() {
        return Vec::new();
    }
    rs_files(&dir)
        .into_iter()
        .filter_map(|p| {
            let text = std::fs::read_to_string(&p).ok()?;
            let rel = p
                .strip_prefix(&root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            Some((rel, text))
        })
        .collect()
}

fn scan_crate(c: &Crate, out: &mut Vec<String>) {
    for (path, text) in src_files(c.name) {
        scan_file(c, &path, &text, true, out);
    }
    for (path, text) in example_files(c.name) {
        scan_file(c, &path, &text, false, out);
    }
}

fn scan_plain_root(root: &str, out: &mut Vec<String>) {
    let dir = workspace_guards::workspace_root().join(root);
    if !dir.is_dir() {
        return;
    }
    for area in ["src", "examples"] {
        let area = dir.join(area);
        if !area.is_dir() {
            continue;
        }
        for file in rs_files(&area) {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let rel = file
                .strip_prefix(workspace_guards::workspace_root())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| file.display().to_string());
            let test_code = if root == BASELINE_ROOT {
                baseline_or_test_attribute
            } else {
                test_code_attribute
            };
            for (n, needle) in scan_text_with(&text, true, test_code) {
                out.push(format!("{root}: {rel}:{n}: {needle}"));
            }
        }
    }
}

/// What a documentation snippet must use to read a small document: the same
/// bounded read the guard's header names, or a `Read::take` ceiling.
const BOUNDED_READ_MARKERS: &[&str] = &["read_bounded", "read_file_bounded", ".take("];

const RUST_FENCE_WORDS: &[&str] = &[
    "rust",
    "no_run",
    "ignore",
    "should_panic",
    "compile_fail",
    "edition2018",
    "edition2021",
    "edition2024",
];

/// Fenced Rust code blocks in `lines` (`(line number, text)` pairs): the
/// 1-based line of each block's opening fence and its body.
fn rust_fences(lines: &[(usize, String)]) -> Vec<(usize, String)> {
    let mut blocks = Vec::new();
    let mut open: Option<(usize, bool, String)> = None;
    for (n, line) in lines {
        let trimmed = line.trim_start();
        if let Some(info) = trimmed.strip_prefix("```") {
            match open.take() {
                Some((start, true, body)) => blocks.push((start, body)),
                Some(_) => {}
                None => {
                    let words: Vec<&str> = info
                        .split(|c: char| c == ',' || c.is_whitespace())
                        .filter(|w| !w.is_empty())
                        .collect();
                    let is_rust =
                        words.is_empty() || words.iter().any(|w| RUST_FENCE_WORDS.contains(w));
                    open = Some((*n, is_rust, String::new()));
                }
            }
        } else if let Some((_, _, body)) = open.as_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    blocks
}

fn readme_lines(text: &str) -> Vec<(usize, String)> {
    text.lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.to_string()))
        .collect()
}

fn doc_comment_lines(text: &str) -> Vec<(usize, String)> {
    text.lines()
        .enumerate()
        .filter_map(|(i, l)| {
            let t = l.trim_start();
            let body = t.strip_prefix("//!").or_else(|| t.strip_prefix("///"))?;
            Some((i + 1, body.to_string()))
        })
        .collect()
}

/// Whether `text` names a `NonZero…::MAX` value, the "no bound" override of a
/// preset.
fn has_nonzero_max(text: &str) -> bool {
    text.match_indices("NonZero").any(|(at, _)| {
        let rest = &text[at + "NonZero".len()..];
        let ident = rest.bytes().take_while(|c| is_ident(*c)).count();
        rest[ident..].starts_with("::MAX")
    })
}

/// Hits in one documentation snippet: a whole-input read with no bounded
/// marker beside it, or a `NonZero…::MAX` override.
fn scan_doc_snippet(body: &str) -> Vec<String> {
    let mut hits = Vec::new();
    let bounded = BOUNDED_READ_MARKERS.iter().any(|m| body.contains(m));
    if !bounded && let Some(needle) = READ_NEEDLES.iter().find(|n| body.contains(**n)) {
        hits.push(format!("`{needle}` in a doc snippet"));
    }
    if has_nonzero_max(body) {
        hits.push("`NonZero…::MAX` in a doc snippet".to_string());
    }
    if body.contains("test_fixtures::") {
        hits.push("`test_fixtures::` (a publish = false dev crate) in a doc snippet".to_string());
    }
    hits
}

fn scan_doc_lines(label: &str, lines: &[(usize, String)], out: &mut Vec<String>) {
    for (start, body) in rust_fences(lines) {
        for hit in scan_doc_snippet(&body) {
            out.push(format!("{label}:{start}: {hit}"));
        }
    }
}

fn scan_docs(c: &Crate, out: &mut Vec<String>) {
    let root = crate_dir(c.name);
    if let Ok(text) = std::fs::read_to_string(root.join("README.md")) {
        scan_doc_lines(
            &format!("{}: {}/README.md", c.name, c.name),
            &readme_lines(&text),
            out,
        );
    }
    for (path, text) in src_files(c.name) {
        scan_doc_lines(
            &format!("{}: {path}", c.name),
            &doc_comment_lines(&text),
            out,
        );
    }
    for (path, text) in example_files(c.name) {
        if has_nonzero_max(&text) {
            out.push(format!("{}: {path}: `NonZero…::MAX` in an example", c.name));
        }
    }
}

#[test]
fn no_unbounded_input_or_unbounded_override_in_docs_and_examples() {
    let mut problems = Vec::new();
    for c in crate::bounded_input_data::TABLE {
        scan_docs(c, &mut problems);
    }
    assert!(
        problems.is_empty(),
        "a README or rustdoc snippet reads a whole input without `read_file_bounded`/`.take(`,          or a snippet/example overrides a preset bound with `NonZero…::MAX` (stream the          capture in fixed chunks; use `for_profile(Profile::Server)` as it is):\n{}",
        problems.join("\n")
    );
}

#[test]
fn the_doc_scanner_bites() {
    let readme = readme_lines("```rust\nlet d = std::fs::read(\"x\").unwrap();\n```\n");
    let mut out = Vec::new();
    scan_doc_lines("r", &readme, &mut out);
    assert_eq!(out.len(), 1, "{out:?}");
    let doc = doc_comment_lines("//! ```no_run\n//! # let n = NonZeroUsize::MAX;\n//! ```\n");
    let mut out = Vec::new();
    scan_doc_lines("d", &doc, &mut out);
    assert_eq!(out.len(), 1, "{out:?}");
    let bounded =
        readme_lines("```rust\nlet d = fs::read_to_string(p); // read_file_bounded\n```\n");
    let mut out = Vec::new();
    scan_doc_lines("b", &bounded, &mut out);
    assert!(out.is_empty(), "{out:?}");
    let prose = readme_lines("```toml\nfs::read(x)\n```\n");
    let mut out = Vec::new();
    scan_doc_lines("t", &prose, &mut out);
    assert!(out.is_empty(), "{out:?}");
    let fixture = doc_comment_lines("//! ```\n//! let b = test_fixtures::read(\"x\");\n//! ```\n");
    let mut out = Vec::new();
    scan_doc_lines("f", &fixture, &mut out);
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(has_nonzero_max("core::num::NonZeroU32::MAX"));
    assert!(!has_nonzero_max("NonZeroUsize::new(4)"));
}

#[test]
fn no_unbounded_input_in_non_test_source() {
    let mut problems = Vec::new();
    for c in crate::bounded_input_data::TABLE {
        let files = src_files(c.name);
        assert!(!files.is_empty(), "{}: no source files under src/", c.name);
        scan_crate(c, &mut problems);
    }
    for root in OUTSIDE_WORKSPACE_ROOTS {
        scan_plain_root(root, &mut problems);
    }
    assert!(
        problems.is_empty(),
        "a whole-input read, the whole-input IR, a deleted mux trait, or the dev-only \
         `test_harness` in production source (stream it through a stage, read a document \
         through `broadcast_common::bounded`, or allow-list in bounded_input_data.rs):\n{}",
        problems.join("\n")
    );
}

#[test]
fn table_covers_every_workspace_member() {
    let names: Vec<&str> = crate::bounded_input_data::TABLE
        .iter()
        .map(|c| c.name)
        .collect();
    crate::common::assert_table_covers_members(
        "bounded_input",
        &names,
        crate::bounded_input_data::EXEMPT,
    );
}

/// G3: the allowlist names exactly one file, so it cannot grow silently.
#[test]
fn the_allowlist_is_exactly_the_bounded_module() {
    let entries: Vec<(&str, &str)> = crate::bounded_input_data::TABLE
        .iter()
        .flat_map(|c| c.allow.iter().map(move |(suffix, _)| (c.name, *suffix)))
        .collect();
    assert_eq!(
        entries,
        vec![("broadcast-common", "src/bounded.rs")],
        "the one allowed whole-input read is the body of broadcast_common::bounded"
    );
}

/// G3: `EXEMPT` is exactly the publish = false test-support crates.
#[test]
fn the_exempt_list_is_exactly_the_test_support_crates() {
    assert_eq!(
        crate::bounded_input_data::EXEMPT,
        &[
            "test-fixtures",
            "test-harness",
            "test-alloc",
            "workspace-guards"
        ],
    );
}

#[test]
fn the_whole_file_playout_names_are_banned_from_production_source() {
    for word in WHOLE_FILE_WORDS {
        let planted = format!("fn f() {{\n    let _ = {word}(x);\n}}\n");
        assert_eq!(scan_text(&planted, true).len(), 1, "{word}");
    }
    assert!(scan_text("fn f() {\n    let _ = probe_prefix(x);\n}\n", true).is_empty());
}

#[test]
fn a_public_function_taking_a_whole_input_is_caught() {
    let planted = "pub fn data_bytes(&self, id: ItemId, source: &[u8]) -> Vec<u8> {}\n";
    assert_eq!(scan_text(planted, true).len(), 1);
    for param in WHOLE_INPUT_PARAMS {
        let planted = format!("pub fn run(&self, {param}: &[u8]) -> Out {{}}\n");
        assert_eq!(scan_text(&planted, true).len(), 1, "{param}");
    }
    assert!(scan_text("fn private(fmp4: &[u8]) {}\n", true).is_empty());
    assert!(scan_text("pub fn parse(bytes: &[u8]) -> Self {}\n", true).is_empty());
    assert!(scan_text("pub fn new(request_ts: &[u8]) -> Self {}\n", true).is_empty());
    let gated = "#[cfg(any(test, feature = \"test-support\"))]\npub fn run_all(ts: &[u8]) {}\n";
    assert!(
        scan_text(gated, true).is_empty(),
        "the test-support gate is test code"
    );
    let other = "#[cfg(feature = \"std\")]\npub fn run_all(ts: &[u8]) {}\n";
    assert!(!scan_text(other, true).is_empty());
    assert!(scan_text("fn private(source: &[u8]) {}\n", true).is_empty());
    assert!(scan_text("pub fn new(metadata_source: &[u8]) -> Self {}\n", true).is_empty());
    let wrapped =
        "pub fn run_all(\n    ts: &[u8],\n    diagnostics: &[&dyn Diagnostic],\n) {\n}\n";
    assert_eq!(scan_text(wrapped, true).len(), 1, "wrapped signature");
}

#[test]
fn the_scanner_bites() {
    let planted = "fn f() {\n    let _ = std::fs::read(\"x\");\n}\n";
    assert_eq!(scan_text(planted, true).len(), 1);
    assert_eq!(
        scan_text("fn f() {\n    use transmux::Media;\n}\n", true).len(),
        1
    );
    assert_eq!(
        scan_text("fn f() {\n    let _ = file.read_to_end(&mut v);\n}\n", true).len(),
        1
    );
    assert_eq!(
        scan_text("fn f() {\n    tokio::fs::read_to_string(p);\n}\n", true).len(),
        1
    );
    assert_eq!(
        scan_text("use transmux::{\n    CmafMuxStage,\n    Media,\n};\n", true).len(),
        1,
        "a use group that imports Media from transmux must bite"
    );
    assert_eq!(
        scan_text(
            "fn f() {\n    let _ = broadcast_common::mux::Unpackage;\n}\n",
            true
        )
        .len(),
        1
    );
    assert_eq!(
        scan_text("fn f() {\n    test_harness::collect(x);\n}\n", true).len(),
        1
    );
}

#[test]
fn the_scanner_ignores_test_code_comments_and_strings() {
    assert!(
        scan_text(
            "fn f() {}\n#[cfg(test)]\nmod t {\n    fn g() { std::fs::read(\"x\"); }\n}\n",
            true
        )
        .is_empty()
    );
    assert!(scan_text("// std::fs::read(x)\nfn f() {}\n", true).is_empty());
    assert!(scan_text("fn f() {\n    let _ = \"std::fs::read(x)\";\n}\n", true).is_empty());
    assert!(scan_text("fn f() {\n    let _ = \"use transmux::Media;\";\n}\n", true).is_empty());
    assert!(scan_text("fn f() {\n    let _ = \"test_harness\";\n}\n", true).is_empty());
}

#[test]
fn the_scanner_does_not_match_a_replacement_name() {
    assert!(scan_text("fn f() -> transmux::TrackSpec {}\n", true).is_empty());
    assert!(scan_text("fn f() -> broadcast_core::ids::TrackId {}\n", true).is_empty());
    assert!(scan_text("use transmux::{TrackSpec, TrackId};\n", true).is_empty());
    assert!(scan_text("fn f() {\n    test_harness_copy();\n}\n", true).is_empty());
}

#[test]
fn an_allowlisted_file_is_skipped() {
    let c = Crate {
        name: "probe",
        allow: &[("src/bounded.rs", "reason")],
    };
    let mut out = Vec::new();
    scan_file(
        &c,
        "src/bounded.rs",
        "fn f() { let _ = fs::read(\"x\"); }\n",
        true,
        &mut out,
    );
    assert!(out.is_empty(), "{out:?}");
    scan_file(
        &c,
        "src/other.rs",
        "fn f() { let _ = fs::read(\"x\"); }\n",
        true,
        &mut out,
    );
    assert_eq!(out.len(), 1, "{out:?}");
}

#[test]
fn the_scanner_keeps_line_numbers() {
    let src = "#[cfg(test)]\nmod t {\n    fn g() {}\n}\nfn f() { let _ = std::fs::read(\"x\"); }\n";
    let hits = scan_text(src, true);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].0, 5, "the line number is the one in the file");
}

#[test]
fn every_needle_of_every_kind_bites() {
    for needle in READ_NEEDLES {
        let src = format!("fn f() {{ let _ = {needle}\"x\"); }}\n");
        assert_eq!(scan_text(&src, true).len(), 1, "{needle}");
    }
    for needle in PATH_NEEDLES {
        let src = format!("fn f() {{ let _ = {needle}::X; }}\n");
        assert_eq!(scan_text(&src, true).len(), 1, "{needle}");
    }
}

/// The scanner understands the shared lexer's limits: a raw string is blanked.
#[test]
fn the_scanner_survives_raw_strings() {
    let src =
        "fn f() {}\n#[cfg(test)]\nmod t {\n    const S: &str = r#\"std::fs::read(x) {}\"#;\n}\n";
    assert!(scan_text(src, true).is_empty(), "raw string in test module");
}

#[test]
fn only_the_sweep_root_treats_its_baseline_arm_as_test_code() {
    let planted = "#[cfg(feature = \"baseline\")]\nfn f() { run_all(a, b, c); }\n";
    assert!(scan_text_with(planted, true, baseline_or_test_attribute).is_empty());
    assert_eq!(scan_text(planted, true).len(), 1, "not exempt elsewhere");
}
