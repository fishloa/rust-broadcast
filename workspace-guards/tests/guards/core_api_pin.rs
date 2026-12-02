//! Guard: the public API of `broadcast-core` is frozen.
//!
//! `broadcast-core` is the stable floor the wire-format crates build on, so
//! its public API must not change without a reviewed edit of the committed
//! pin. This scanner lists every public item of `broadcast-core/src` with its
//! full signature, each prefixed with its module path, and compares the
//! listing to `core_api_pin.txt`:
//!
//! - every `pub fn`/`struct`/`enum`/`trait`/`const`/`type`/`static`/`mod`,
//!   with its generics, parameters, return type, `where` clause and value;
//! - every attribute on it (`derive`, `non_exhaustive`, `cfg`, `cfg_attr`,
//!   `serde`, `repr`), so a dropped derive or a new feature gate is a change;
//! - every public enum variant and public struct field, with its type;
//! - every item of a public trait (`fn`, `type`, `const`), with its signature;
//! - every `impl` header (a removed `From` or `Default` is a change);
//! - every `#[macro_export]` macro, with its whole normalised body, so its
//!   expansion is pinned too.
//!
//! A committed line the scanner no longer produces means an item was removed
//! or its signature changed; a produced line that is not committed means an
//! item was added. Both are reviewed edits of the pin before `1.0`.
//!
//! The comparison is lexical, not a proof: a function body is not pinned, nor
//! an item reachable only through a `pub use` re-export in a third crate.
//! Whitespace is normalised, so a reformat is not a change. Run with
//! `CORE_API_PIN_BLESS=1` to rewrite the committed file from the current tree
//! (a reviewable diff).
//!
//! Three companion checks live here because they concern the same boundary:
//! `broadcast-core` must have no non-optional dependency, `broadcast-common`
//! must not re-export anything from it, and `isobmff` must reach it without
//! `broadcast-common` in its normal dependency list.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use workspace_guards::{crate_dir, rs_files, src_files};

/// The committed listing.
fn pin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/guards/core_api_pin.txt")
}

/// A brace, bracket or semicolon inside a literal, replaced so the structural
/// scan cannot mistake it for code while the literal text stays in the pin.
fn neutral(c: char) -> char {
    match c {
        '{' => '\u{2983}',
        '}' => '\u{2984}',
        ';' => '\u{204F}',
        '(' => '\u{2985}',
        ')' => '\u{2986}',
        '[' => '\u{27E6}',
        ']' => '\u{27E7}',
        other => other,
    }
}

/// Remove comments (keeping newlines) and neutralise the structural
/// characters inside string and char literals. A lifetime (`'a`) is not a
/// char literal and is kept.
fn strip_noncode(src: &str) -> String {
    let bytes: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let n = bytes.len();
    while i < n {
        let c = bytes[i];
        if c == '/' && i + 1 < n && bytes[i + 1] == '/' {
            while i < n && bytes[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && bytes[i + 1] == '*' {
            let mut depth = 1;
            i += 2;
            while i < n && depth > 0 {
                if bytes[i] == '/' && i + 1 < n && bytes[i + 1] == '*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == '*' && i + 1 < n && bytes[i + 1] == '/' {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }
        if c == 'r' && (i == 0 || !(bytes[i - 1].is_alphanumeric() || bytes[i - 1] == '_')) {
            let mut j = i + 1;
            while j < n && bytes[j] == '#' {
                j += 1;
            }
            if j < n && bytes[j] == '"' {
                let hashes = j - (i + 1);
                let mut k = j + 1;
                out.extend(bytes[i..=j].iter());
                loop {
                    if k >= n {
                        break;
                    }
                    if bytes[k] == '"' {
                        let mut h = 0;
                        while h < hashes && k + 1 + h < n && bytes[k + 1 + h] == '#' {
                            h += 1;
                        }
                        if h == hashes {
                            out.extend(bytes[k..k + 1 + hashes].iter());
                            k += 1 + hashes;
                            break;
                        }
                    }
                    out.push(neutral(bytes[k]));
                    k += 1;
                }
                i = k;
                continue;
            }
        }
        if c == '"' {
            out.push('"');
            i += 1;
            while i < n {
                if bytes[i] == '\\' && i + 1 < n {
                    out.push('\\');
                    out.push(neutral(bytes[i + 1]));
                    i += 2;
                    continue;
                }
                if bytes[i] == '"' {
                    out.push('"');
                    i += 1;
                    break;
                }
                out.push(neutral(bytes[i]));
                i += 1;
            }
            continue;
        }
        if c == '\'' {
            let is_char = if i + 1 < n && bytes[i + 1] == '\\' {
                true
            } else {
                i + 2 < n && bytes[i + 2] == '\''
            };
            if is_char {
                out.push('\'');
                i += 1;
                while i < n {
                    if bytes[i] == '\\' && i + 1 < n {
                        out.push('\\');
                        out.push(neutral(bytes[i + 1]));
                        i += 2;
                        continue;
                    }
                    if bytes[i] == '\'' {
                        out.push('\'');
                        i += 1;
                        break;
                    }
                    out.push(neutral(bytes[i]));
                    i += 1;
                }
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn module_path(rel: &str) -> String {
    let rel = rel.strip_prefix("src/").unwrap_or(rel);
    let rel = rel.strip_suffix(".rs").unwrap_or(rel);
    if rel == "lib" || rel == "main" {
        return String::new();
    }
    let rel = rel.strip_suffix("/mod").unwrap_or(rel);
    rel.replace('/', "::")
}

/// Collapse whitespace and drop the trailing commas and padding rustfmt adds
/// to a vertical list, so a reformat does not read as a change.
fn normalise(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = collapsed
        .replace("( ", "(")
        .replace(" )", ")")
        .replace("[ ", "[")
        .replace(" ]", "]")
        .replace(",)", ")")
        .replace(",]", "]")
        .replace(", }", " }")
        .replace(",}", "}");
    while out.ends_with(',') {
        out.pop();
    }
    out.trim().to_string()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Enum,
    Struct,
    Impl,
    Trait,
    Skip,
}

#[derive(Clone, Debug)]
struct Scope {
    body_depth: usize,
    kind: Kind,
    name: String,
    opened: bool,
    open_line: usize,
}

fn ident_at_start(s: &str) -> String {
    s.chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect()
}

fn join(module: &str, name: &str) -> String {
    if module.is_empty() {
        name.to_string()
    } else {
        format!("{module}::{name}")
    }
}

/// The resolved item name for an associated item: it names its impl type,
/// otherwise it sits in the module.
fn qualify(module: &str, scopes: &[Scope], depth: usize, name: &str) -> String {
    match scopes
        .iter()
        .rev()
        .find(|s| s.body_depth == depth && s.kind == Kind::Impl)
    {
        Some(s) => join(module, &format!("{}::{name}", s.name)),
        None => join(module, name),
    }
}

fn impl_type_name(t: &str) -> Option<String> {
    let after_impl = t.strip_prefix("impl")?;
    let after = match after_impl.split_once(" for ") {
        Some((_, rhs)) => rhs,
        None => {
            let mut rest = after_impl.trim_start();
            if rest.starts_with('<') {
                let mut depth = 0;
                let mut idx = 0;
                for (i, c) in rest.char_indices() {
                    if c == '<' {
                        depth += 1;
                    } else if c == '>' {
                        depth -= 1;
                        if depth == 0 {
                            idx = i + 1;
                            break;
                        }
                    }
                }
                rest = &rest[idx..];
            }
            rest
        }
    };
    let name = ident_at_start(after.trim_start());
    (!name.is_empty()).then_some(name)
}

/// The text of a declaration starting at `lines[start]`, up to (not
/// including) its first `{` or `;` outside parentheses and brackets, the
/// terminator found and the index of the line it is on.
fn declaration(lines: &[&str], start: usize) -> (String, Option<char>, usize) {
    let mut text = String::new();
    let mut nest = 0i32;
    for (offset, line) in lines[start..].iter().enumerate() {
        for c in line.chars() {
            match c {
                '(' | '[' => nest += 1,
                ')' | ']' => nest -= 1,
                '{' | ';' if nest == 0 => return (normalise(&text), Some(c), start + offset),
                _ => {}
            }
            text.push(c);
        }
        text.push(' ');
    }
    (normalise(&text), None, lines.len())
}

/// A `pub use` declaration, up to its `;`.
fn use_declaration(lines: &[&str], start: usize) -> String {
    let mut text = String::new();
    for line in &lines[start..] {
        if let Some((head, _)) = line.split_once(';') {
            text.push_str(head);
            break;
        }
        text.push_str(line);
        text.push(' ');
    }
    normalise(&text)
}

/// An enum variant from `lines[start]`: up to the `,` that ends it at nesting
/// depth zero, or the end of the enum body.
fn variant(lines: &[&str], start: usize) -> String {
    let mut text = String::new();
    let mut nest = 0i32;
    for line in &lines[start..] {
        for c in line.chars() {
            match c {
                '(' | '[' | '{' => nest += 1,
                ')' | ']' => nest -= 1,
                '}' if nest == 0 => return normalise(&text),
                '}' => nest -= 1,
                ',' if nest == 0 => return normalise(&text),
                _ => {}
            }
            text.push(c);
        }
        text.push(' ');
    }
    normalise(&text)
}

const ITEM_KEYWORDS: [&str; 9] = [
    "fn ",
    "const fn ",
    "struct ",
    "enum ",
    "trait ",
    "type ",
    "const ",
    "static ",
    "mod ",
];
const FN_QUALIFIERS: [&str; 5] = [
    "const fn ",
    "async fn ",
    "unsafe fn ",
    "const unsafe fn ",
    "async unsafe fn ",
];

/// The item keyword and its name for a `pub` declaration, or `None`.
fn pub_item(t: &str) -> Option<(&'static str, String)> {
    let rest = t.strip_prefix("pub ")?;
    for q in FN_QUALIFIERS {
        if let Some(r) = rest.strip_prefix(q) {
            return Some(("fn", ident_at_start(r)));
        }
    }
    for kw in ITEM_KEYWORDS {
        if let Some(r) = rest.strip_prefix(kw) {
            return Some((kw.trim_end(), ident_at_start(r)));
        }
    }
    None
}

fn balance(s: &str, open: char, close: char) -> i32 {
    s.chars().fold(0, |acc, c| {
        if c == open {
            acc + 1
        } else if c == close {
            acc - 1
        } else {
            acc
        }
    })
}

struct Scanner<'s, 'o> {
    module: String,
    lines: Vec<&'s str>,
    scopes: Vec<Scope>,
    macro_capture: Option<(String, usize, String)>,
    out: &'o mut BTreeSet<String>,
}

fn scan_file(rel: &str, text: &str, out: &mut BTreeSet<String>) {
    let stripped = strip_noncode(text);
    let mut scanner = Scanner {
        module: module_path(rel),
        lines: stripped.lines().collect(),
        scopes: Vec::new(),
        macro_capture: None,
        out,
    };
    scanner.run();
}

impl Scanner<'_, '_> {
    fn run(&mut self) {
        let mut depth = 0usize;
        let mut attrs: Vec<String> = Vec::new();
        let mut attr_open: Option<(String, i32)> = None;

        for idx in 0..self.lines.len() {
            let line = self.lines[idx];
            let t = line.trim();
            let depth_before = depth;
            let opens = line.matches('{').count();
            let closes = line.matches('}').count();
            let after = depth.saturating_add(opens).saturating_sub(closes);

            if let Some((name, start_depth, body)) = self.macro_capture.as_mut() {
                body.push(' ');
                body.push_str(t);
                depth = after;
                if depth <= *start_depth {
                    self.out
                        .insert(format!("macro {name} | {}", normalise(body)));
                    self.macro_capture = None;
                }
                continue;
            }

            let skipping = self.scopes.iter().any(|s| s.kind == Kind::Skip && s.opened);
            if !skipping {
                if let Some((buf, nest)) = attr_open.as_mut() {
                    buf.push(' ');
                    buf.push_str(t);
                    *nest += balance(t, '[', ']');
                    if *nest <= 0 {
                        attrs.push(normalise(buf));
                        attr_open = None;
                    }
                } else if t.starts_with("#[") {
                    let nest = balance(t, '[', ']');
                    if nest <= 0 {
                        attrs.push(normalise(t));
                    } else {
                        attr_open = Some((t.to_string(), nest));
                    }
                } else if !t.is_empty() {
                    self.line(idx, t, depth_before, &attrs);
                    attrs.clear();
                }
            }

            depth = after;
            if self.macro_capture.is_some()
                && depth <= depth_before
                && let Some((name, _, body)) = self.macro_capture.take()
            {
                self.out
                    .insert(format!("macro {name} | {}", normalise(&body)));
            }
            for s in self.scopes.iter_mut() {
                if !s.opened && depth >= s.body_depth {
                    s.opened = true;
                }
            }
            self.scopes
                .retain(|s| s.opened || s.body_depth <= depth || idx < s.open_line);
            while let Some(top) = self.scopes.last() {
                if top.opened && top.body_depth > depth {
                    self.scopes.pop();
                } else {
                    break;
                }
            }
        }
    }

    fn push(&mut self, depth_before: usize, kind: Kind, name: String, open_line: usize) {
        self.scopes.push(Scope {
            body_depth: depth_before + 1,
            kind,
            name,
            opened: false,
            open_line,
        });
    }

    fn line(&mut self, idx: usize, t: &str, depth_before: usize, attrs: &[String]) {
        let with_attrs = |sig: String| -> String {
            if attrs.is_empty() {
                sig
            } else {
                format!("{} {sig}", attrs.join(" "))
            }
        };
        let module = self.module.clone();

        if let Some(rest) = t.strip_prefix("macro_rules! ") {
            if attrs.iter().any(|a| a == "#[macro_export]") {
                self.macro_capture = Some((ident_at_start(rest), depth_before, t.to_string()));
            }
            return;
        }

        let in_body = self
            .scopes
            .last()
            .filter(|s| s.opened && s.body_depth == depth_before)
            .cloned();

        if let Some(scope) = &in_body {
            let owner = join(&module, &scope.name);
            match scope.kind {
                Kind::Enum => {
                    let name = ident_at_start(t);
                    if name
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_uppercase() || c == '_')
                    {
                        let sig = variant(&self.lines, idx);
                        self.out
                            .insert(format!("{owner}::{name} | {}", with_attrs(sig)));
                    }
                    return;
                }
                Kind::Struct => {
                    if let Some(rest) = t.strip_prefix("pub ") {
                        let name = ident_at_start(rest);
                        if !name.is_empty() && rest[name.len()..].trim_start().starts_with(':') {
                            self.out
                                .insert(format!("{owner}::{name} | {}", with_attrs(normalise(t))));
                        }
                    }
                    return;
                }
                Kind::Trait => {
                    let item = ["fn ", "unsafe fn ", "type ", "const "]
                        .iter()
                        .find_map(|kw| t.strip_prefix(kw).map(ident_at_start));
                    if let Some(name) = item {
                        let (sig, term, at) = declaration(&self.lines, idx);
                        self.out
                            .insert(format!("{owner}::{name} | {}", with_attrs(sig)));
                        if term == Some('{') {
                            self.push(depth_before, Kind::Skip, String::new(), at);
                        }
                    }
                    return;
                }
                Kind::Impl | Kind::Skip => {}
            }
        }

        if t.starts_with("pub use ") {
            let sig = use_declaration(&self.lines, idx);
            self.out
                .insert(format!("{} | {}", join(&module, "use"), with_attrs(sig)));
            return;
        }

        if t.starts_with("impl ") || t.starts_with("impl<") {
            let (header, term, at) = declaration(&self.lines, idx);
            if let Some(name) = impl_type_name(&header) {
                self.out.insert(format!(
                    "{} | {}",
                    join(&module, "impl"),
                    with_attrs(header)
                ));
                if term == Some('{') {
                    self.push(depth_before, Kind::Impl, name, at);
                }
            }
            return;
        }

        if let Some((kw, name)) = pub_item(t) {
            if name.is_empty() {
                return;
            }
            let (sig, term, at) = declaration(&self.lines, idx);
            let key = match kw {
                "fn" | "const" | "static" => qualify(&module, &self.scopes, depth_before, &name),
                "mod" => format!("mod {}", join(&module, &name)),
                _ => join(&module, &name),
            };
            self.out.insert(format!("{key} | {}", with_attrs(sig)));
            let kind = match kw {
                "struct" => Some(Kind::Struct),
                "enum" => Some(Kind::Enum),
                "trait" => Some(Kind::Trait),
                "mod" | "fn" => Some(Kind::Skip),
                _ => None,
            };
            if let (Some(kind), Some('{')) = (kind, term) {
                self.push(depth_before, kind, name, at);
            }
            return;
        }

        let private_block = [
            "mod ",
            "fn ",
            "const fn ",
            "pub(",
            "struct ",
            "enum ",
            "trait ",
        ]
        .iter()
        .any(|kw| t.starts_with(kw));
        if private_block {
            let (_, term, at) = declaration(&self.lines, idx);
            if term == Some('{') {
                self.push(depth_before, Kind::Skip, String::new(), at);
            }
        }
    }
}

fn scan() -> BTreeSet<String> {
    let root = crate_dir("broadcast-core").join("src");
    let mut out = BTreeSet::new();
    for path in rs_files(&root) {
        let rel = path
            .strip_prefix(crate_dir("broadcast-core"))
            .expect("under crate dir")
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(&path).expect("read broadcast-core source");
        scan_file(&rel, &text, &mut out);
    }
    out
}

#[test]
fn core_api_is_pinned() {
    let produced = scan();
    if std::env::var_os("CORE_API_PIN_BLESS").is_some() {
        let mut body = String::from(
            "# broadcast-core public API pin (generated by core_api_pin.rs; \
             CORE_API_PIN_BLESS=1 rewrites it)\n",
        );
        for line in &produced {
            body.push_str(line);
            body.push('\n');
        }
        fs::write(pin_path(), body).expect("write pin file");
        return;
    }
    let committed_text = fs::read_to_string(pin_path()).expect("read core_api_pin.txt");
    let committed: BTreeSet<String> = committed_text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect();

    let removed: Vec<&String> = committed.difference(&produced).collect();
    let added: Vec<&String> = produced.difference(&committed).collect();
    let mut problems = Vec::new();
    for line in removed {
        problems.push(format!(
            "removed or renamed (a committed public item is no longer produced): {line}"
        ));
    }
    for line in added {
        problems.push(format!(
            "added (a new public item must be a reviewed edit of core_api_pin.txt): {line}"
        ));
    }
    assert!(
        problems.is_empty(),
        "broadcast-core's public API changed; review the diff and, if intended, \
         regenerate the pin with CORE_API_PIN_BLESS=1:\n{}",
        problems.join("\n")
    );
    assert!(
        !committed.is_empty(),
        "core_api_pin.txt is empty; the scanner must list the public API"
    );
}

#[test]
fn broadcast_core_has_no_required_dependency() {
    let text = fs::read_to_string(crate_dir("broadcast-core").join("Cargo.toml"))
        .expect("read broadcast-core/Cargo.toml");
    let mut in_deps = false;
    let mut problems = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_deps = t == "[dependencies]";
            continue;
        }
        if !in_deps || t.is_empty() || t.starts_with('#') {
            continue;
        }
        if !t.contains("optional = true") {
            problems.push(t.to_string());
        }
    }
    assert!(
        problems.is_empty(),
        "broadcast-core must have no non-optional dependency (G1); these are not optional:\n{}",
        problems.join("\n")
    );
}

/// `isobmff` is the crate an outside project adopts to read a container
/// without the workspace's muxing hub. It reached `broadcast-common` only for
/// the byte readers `broadcast-core` now owns, so a `broadcast-common` entry
/// back in its normal dependency list would make every adopter take an
/// unrelated crate's version line.
#[test]
fn isobmff_depends_on_broadcast_core_not_broadcast_common() {
    let text = fs::read_to_string(crate_dir("isobmff").join("Cargo.toml"))
        .expect("read isobmff/Cargo.toml");
    let mut in_deps = false;
    let mut problems = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_deps = t == "[dependencies]";
            continue;
        }
        if !in_deps || t.is_empty() || t.starts_with('#') {
            continue;
        }
        if t.starts_with("broadcast-common") {
            problems.push(t.to_string());
        }
    }
    assert!(
        problems.is_empty(),
        "isobmff must depend on broadcast-core only (wr1); these name \
         broadcast-common in [dependencies]:\n{}",
        problems.join("\n")
    );
}

#[test]
fn broadcast_common_does_not_reexport_broadcast_core() {
    let mut problems = Vec::new();
    for (path, text) in src_files("broadcast-common") {
        for (line_no, line) in text.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("pub use broadcast_core")
                || t.starts_with("pub(crate) use broadcast_core")
            {
                problems.push(format!("{}:{}: {t}", path, line_no + 1));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "broadcast-common must not re-export anything from broadcast-core:\n{}",
        problems.join("\n")
    );
}

#[test]
fn pin_sees_a_signature_change_not_only_a_rename() {
    let before = "pub trait Stage {\n    fn on_deadline(&mut self, now: Instant) {}\n    fn demand(&self) -> Demand;\n}\n#[derive(Copy, Clone)]\npub struct Range {\n    pub offset: u64,\n}\nimpl From<Range> for u64 {\n    fn from(r: Range) -> u64 { r.offset }\n}\n";
    let after = "pub trait Stage {\n    fn on_deadline(&mut self, now: Instant) -> Result<(), Self::Error> {\n        Ok(())\n    }\n    fn demand(&self) -> Demand;\n}\n#[derive(Copy, Clone, Debug)]\npub struct Range {\n    pub offset: u32,\n}\n";
    let mut old = BTreeSet::new();
    let mut new = BTreeSet::new();
    scan_file("src/stage.rs", before, &mut old);
    scan_file("src/stage.rs", after, &mut new);
    let changed: Vec<&String> = old.symmetric_difference(&new).collect();
    for needle in [
        "stage::Stage::on_deadline | fn on_deadline(&mut self, now: Instant)",
        "stage::Stage::on_deadline | fn on_deadline(&mut self, now: Instant) -> Result<(), Self::Error>",
        "stage::Range | #[derive(Copy, Clone)] pub struct Range",
        "stage::Range::offset | pub offset: u64",
        "stage::impl | impl From<Range> for u64",
    ] {
        assert!(
            changed.iter().any(|l| l.as_str() == needle),
            "{needle} not seen as a change; diff: {changed:?}"
        );
    }
    assert!(new.contains("stage::Stage::demand | fn demand(&self) -> Demand"));
}
