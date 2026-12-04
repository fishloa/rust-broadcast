//! Guard: a public item's signature, public field, enum variant payload, trait
//! bound or re-export names no type from a third-party crate that is not on the
//! reviewed exception list in `foreign_types_data.rs`.
//!
//! A third-party crate's next breaking release would otherwise force a
//! breaking release of ours (and of every crate that re-exposes the type).
//! The exceptions are the rule's definition (`docs/API-CONVENTIONS.md`,
//! "Third-party types in a public API"), each with its reason; a per-crate
//! entry is a reasoned, named exception for one dependency in one crate.
//!
//! **This is a lexical tripwire, not a proof.** It reads each crate's own
//! `[dependencies]` for the third-party names, resolves `use` imports to their
//! crate root, and looks at public items only; a type alias in a private
//! module that is re-exported under another name evades it, and code review is
//! the real control.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use workspace_guards::scan::{blank_comments_and_strings, test_only_attribute};

fn code_of(src: &str) -> String {
    blank_comments_and_strings(src)
}
use workspace_guards::{crate_dir, src_files, workspace_members};

pub struct Crate {
    pub name: &'static str,
    /// `(dependency, reason)`: a third-party crate this crate may name in its
    /// public API.
    pub allow: &'static [(&'static str, &'static str)],
    /// `(dependency, type, reason)`: one third-party type this crate may name
    /// in its public API, with every other type from that dependency refused.
    pub type_allow: &'static [(&'static str, &'static str, &'static str)],
    /// `(sibling crate, reason)`: a workspace sibling this crate re-exports
    /// on purpose as its own facade.
    pub facade: &'static [(&'static str, &'static str)],
}

fn ident(name: &str) -> String {
    name.replace('-', "_")
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub fn dependency_idents(name: &str) -> BTreeSet<String> {
    let manifest = fs::read_to_string(crate_dir(name).join("Cargo.toml")).expect("manifest");
    let mut out = BTreeSet::new();
    let mut live = false;
    for raw in manifest.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            let header = line.trim_matches(|c| c == '[' || c == ']');
            let table = header
                .rsplit_once("dependencies")
                .map(|(_, rest)| rest.trim_start_matches('.'));
            let normal = header.contains("dependencies")
                && !header.contains("dev-dependencies")
                && !header.contains("build-dependencies");
            live = normal;
            if let (true, Some(dep)) = (normal, table)
                && !dep.is_empty()
            {
                out.insert(ident(dep));
            }
            continue;
        }
        if live
            && !line.starts_with('#')
            && let Some((key, _)) = line.split_once('=')
        {
            let key = key.trim().split('.').next().unwrap_or("").trim();
            if !key.is_empty() && key.chars().all(|c| is_ident_char(c) || c == '-') {
                out.insert(ident(key));
            }
        }
    }
    out
}

pub fn members_as_idents() -> BTreeSet<String> {
    workspace_members()
        .iter()
        .map(|m| ident(m.rsplit('/').next().unwrap_or(m)))
        .collect()
}

fn skip_balanced(s: &[u8], mut i: usize, open: u8, close: u8) -> usize {
    let mut depth = 0usize;
    while i < s.len() {
        if s[i] == open {
            depth += 1;
        } else if s[i] == close {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    s.len()
}

fn skip_ws(s: &[u8], mut i: usize) -> usize {
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_attributes(s: &[u8], mut i: usize) -> (usize, bool) {
    let mut test_only = false;
    loop {
        i = skip_ws(s, i);
        if s[i..].starts_with(b"#[") {
            let end = skip_balanced(s, i + 1, b'[', b']');
            test_only |= test_only_attribute(&String::from_utf8_lossy(&s[i + 2..end - 1]));
            i = end;
        } else if s[i..].starts_with(b"#![") {
            i = skip_balanced(s, i + 2, b'[', b']');
        } else {
            return (i, test_only);
        }
    }
}

fn is_test_only_field(text: &str) -> bool {
    let (_, test_only) = skip_attributes(text.as_bytes(), 0);
    test_only
}

fn strip_attributes(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"#[") {
            i = skip_balanced(b, i + 1, b'[', b']');
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    out
}

fn tokens(text: &str) -> Vec<&str> {
    text.split(|c: char| !is_ident_char(c) && c != ':')
        .filter(|t| !t.is_empty())
        .collect()
}

fn is_public(header: &str) -> bool {
    let h = header.trim_start();
    h.strip_prefix("pub")
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_whitespace()))
}

fn without_visibility(header: &str) -> &str {
    let h = header.trim_start();
    if is_public(h) {
        h["pub".len()..].trim_start()
    } else if let Some(rest) = h.strip_prefix("pub(") {
        rest.split_once(')')
            .map_or("", |(_, tail)| tail.trim_start())
    } else {
        h
    }
}

fn item_keyword(header: &str) -> &str {
    let rest = without_visibility(header);
    let words: Vec<&str> = rest
        .split(|c: char| !is_ident_char(c))
        .filter(|w| !w.is_empty())
        .collect();
    let mut k = 0;
    while k < words.len() {
        match words[k] {
            "async" | "unsafe" | "default" | "extern" => k += 1,
            "const" if matches!(words.get(k + 1), Some(&"fn" | &"unsafe" | &"async")) => k += 1,
            word => return word,
        }
    }
    ""
}

fn imports(src: &str) -> BTreeMap<String, String> {
    fn walk(tree: &str, root: &str, out: &mut BTreeMap<String, String>) {
        let tree = tree.trim();
        if let Some(open) = tree.find('{') {
            let prefix = tree[..open].trim().trim_end_matches("::");
            let inner_end = match tree.rfind('}') {
                Some(end) if end > open => end,
                _ => return,
            };
            let inner = &tree[open + 1..inner_end];
            let root = if root.is_empty() {
                prefix.split("::").next().unwrap_or("")
            } else {
                root
            };
            let mut depth = 0usize;
            let mut start = 0;
            let bytes = inner.as_bytes();
            for (i, &c) in bytes.iter().enumerate() {
                match c {
                    b'{' => depth += 1,
                    b'}' => depth = depth.saturating_sub(1),
                    b',' if depth == 0 => {
                        walk(&inner[start..i], root, out);
                        start = i + 1;
                    }
                    _ => {}
                }
            }
            walk(&inner[start..], root, out);
            return;
        }
        let root_here = if root.is_empty() {
            tree.split("::").next().unwrap_or("")
        } else {
            root
        };
        let (path, alias) = match tree.split_once(" as ") {
            Some((p, a)) => (p.trim(), a.trim()),
            None => (tree, tree.rsplit("::").next().unwrap_or(tree)),
        };
        let bound = if path.ends_with("self") {
            path.trim_end_matches("::self")
                .rsplit("::")
                .next()
                .unwrap_or("")
        } else {
            alias
        };
        let bound = if alias != bound && !tree.contains(" as ") {
            bound
        } else {
            alias
        };
        if !bound.is_empty() && bound != "*" && bound != "self" {
            out.insert(bound.to_string(), root_here.to_string());
        }
    }
    let mut out = BTreeMap::new();
    let bytes = src.as_bytes();
    let mut depth_at = Vec::with_capacity(bytes.len() + 1);
    let mut depth = 0usize;
    for &c in bytes {
        depth_at.push(depth);
        match c {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let mut from = 0;
    while let Some(found) = src[from..].find("use ") {
        let at = from + found;
        let boundary = at == 0 || !is_ident_char(src[..at].chars().next_back().unwrap_or(' '));
        let tail = &src[at + 4..];
        let Some(end) = tail.find(';') else { break };
        if boundary && depth_at[at] == 0 {
            walk(&tail[..end], "", &mut out);
        }
        from = at + 4 + end;
    }
    let defined = defined_names(src);
    out.retain(|name, _| !defined.contains(name));
    out
}

fn defined_names(src: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in src.lines() {
        let rest = without_visibility(line);
        for kw in [
            "struct ", "enum ", "union ", "trait ", "type ", "fn ", "const ", "static ",
        ] {
            if let Some(name) = rest.strip_prefix(kw) {
                out.insert(name.chars().take_while(|&c| is_ident_char(c)).collect());
            }
        }
    }
    out
}

pub struct Scan<'a> {
    pub foreign: &'a BTreeSet<String>,
    pub siblings: &'a BTreeSet<String>,
    pub own: &'a str,
    pub imported: BTreeMap<String, String>,
    pub pub_names: &'a BTreeSet<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Finding {
    Foreign(String, String),
    Sibling(String, String),
}

impl Scan<'_> {
    fn roots_in(&self, text: &str) -> BTreeSet<(String, String)> {
        let mut out = BTreeSet::new();
        for token in tokens(text) {
            let first = token.split("::").next().unwrap_or("");
            let multi = token.contains("::");
            let root = if multi && !self.imported.contains_key(first) {
                first.to_string()
            } else if let Some(root) = self.imported.get(first) {
                root.clone()
            } else {
                continue;
            };
            let root = if root == "crate" || root == "self" || root == "super" {
                continue;
            } else {
                root
            };
            out.insert((root, token.to_string()));
        }
        out
    }

    fn classify(&self, text: &str, reexport: bool, out: &mut Vec<Finding>) {
        for (root, token) in self.roots_in(text) {
            let shown: String = text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(110)
                .collect();
            let token = format!("{token}` in `{shown}");
            if self.foreign.contains(&root) {
                out.push(Finding::Foreign(root, token));
            } else if reexport && self.siblings.contains(&root) && root != ident(self.own) {
                out.push(Finding::Sibling(root, token));
            }
        }
    }

    fn check_header(&self, header: &str, out: &mut Vec<Finding>) {
        self.classify(&strip_attributes(header), false, out);
    }

    fn items(&self, s: &[u8], start: usize, end: usize, ctx: Ctx, out: &mut Vec<Finding>) {
        let mut i = start;
        loop {
            let (after_attrs, test_only) = skip_attributes(s, i);
            i = after_attrs;
            if i >= end {
                return;
            }
            let h0 = i;
            let mut paren = 0usize;
            let mut angle = 0usize;
            let mut j = i;
            let mut term = b';';
            while j < end {
                let c = s[j];
                match c {
                    b'(' | b'[' => paren += 1,
                    b')' | b']' => paren = paren.saturating_sub(1),
                    b'<' => angle += 1,
                    b'>' if j > 0 && s[j - 1] != b'-' && s[j - 1] != b'=' => {
                        angle = angle.saturating_sub(1)
                    }
                    b';' if paren == 0 => {
                        term = b';';
                        break;
                    }
                    b'{' if paren == 0 && angle == 0 => {
                        term = b'{';
                        break;
                    }
                    b'}' if paren == 0 => return,
                    _ => {}
                }
                j += 1;
            }
            let header = String::from_utf8_lossy(&s[h0..j.min(end)]).to_string();
            let kw = item_keyword(&header).to_string();
            let public = is_public(&header);
            let (body0, body1, next) = if term == b'{' && j < end {
                let close = skip_balanced(s, j, b'{', b'}');
                (j + 1, close.saturating_sub(1), close)
            } else {
                (j, j, (j + 1).min(end))
            };
            if test_only {
                i = next;
                continue;
            }
            let visible = match ctx {
                Ctx::Module | Ctx::InherentImpl => public,
                Ctx::Trait | Ctx::TraitImpl => true,
            };
            match kw.as_str() {
                "fn" | "type" | "const" | "static" if visible => self.check_header(&header, out),
                "use" if public => self.classify(&strip_attributes(&header), true, out),
                "struct" | "union" if public => {
                    self.struct_item(&header, s, body0, body1, term, out)
                }
                "enum" if public => {
                    self.check_header(&header, out);
                    for variant in split_top(&String::from_utf8_lossy(&s[body0..body1])) {
                        if !is_test_only_field(&variant) {
                            let named = strip_attributes(&variant);
                            let payload = named.trim_start().trim_start_matches(is_ident_char);
                            self.check_header(payload, out);
                        }
                    }
                }
                "trait" if public => {
                    self.check_header(&header, out);
                    self.items(s, body0, body1, Ctx::Trait, out);
                }
                "mod" if public && term == b'{' => self.items(s, body0, body1, Ctx::Module, out),
                "impl" => {
                    let (trait_impl, target_public) = self.impl_target(&header);
                    if target_public {
                        if trait_impl {
                            self.check_header(&header, out);
                        }
                        let inner = if trait_impl {
                            Ctx::TraitImpl
                        } else {
                            Ctx::InherentImpl
                        };
                        self.items(s, body0, body1, inner, out);
                    }
                }
                _ => {}
            }
            i = next;
        }
    }

    fn impl_target(&self, header: &str) -> (bool, bool) {
        let after = header.trim_start().strip_prefix("impl").unwrap_or(header);
        let after = if after.trim_start().starts_with('<') {
            let b = after.as_bytes();
            let open = after.find('<').unwrap_or(0);
            let mut depth = 0usize;
            let mut k = open;
            while k < b.len() {
                match b[k] {
                    b'<' => depth += 1,
                    b'>' if k > 0 && b[k - 1] != b'-' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                k += 1;
            }
            &after[(k + 1).min(after.len())..]
        } else {
            after
        };
        let (trait_impl, target) = match after.split_once(" for ") {
            Some((_, t)) => (true, t),
            None => (false, after),
        };
        let target = target.split(" where ").next().unwrap_or(target);
        let public = tokens(target)
            .iter()
            .any(|t| self.pub_names.contains(t.rsplit("::").next().unwrap_or(t)));
        (trait_impl, public)
    }

    fn struct_item(
        &self,
        header: &str,
        s: &[u8],
        b0: usize,
        b1: usize,
        term: u8,
        out: &mut Vec<Finding>,
    ) {
        if term == b'{' {
            self.check_header(header, out);
            for field in split_top(&String::from_utf8_lossy(&s[b0..b1])) {
                if is_test_only_field(&field) {
                    continue;
                }
                let field = strip_attributes(&field);
                if is_public(&field) {
                    self.check_header(&field, out);
                }
            }
        } else if let Some(open) = header.find('(') {
            self.check_header(&header[..open], out);
            let close = skip_balanced(header.as_bytes(), open, b'(', b')');
            let inner = &header[open + 1..close.saturating_sub(1).max(open + 1)];
            for field in split_top(inner) {
                if is_test_only_field(&field) {
                    continue;
                }
                let field = strip_attributes(&field);
                if is_public(&field) {
                    self.check_header(&field, out);
                }
            }
            self.check_header(&header[close.min(header.len())..], out);
        } else {
            self.check_header(header, out);
        }
    }
}

fn split_top(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    let b = text.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'>' if i > 0 && b[i - 1] != b'-' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                out.push(text[start..i].trim().to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(text[start..].trim().to_string());
    out
}

#[derive(Clone, Copy)]
enum Ctx {
    Module,
    InherentImpl,
    TraitImpl,
    Trait,
}

fn pub_names(files: &[(String, String)]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (_, text) in files {
        let src = code_of(text);
        for line in src.lines() {
            let l = line.trim_start();
            if is_public(l) {
                let rest = without_visibility(l);
                for kw in ["struct", "enum", "union", "trait", "type"] {
                    if let Some(name) = rest.strip_prefix(kw).and_then(|r| r.strip_prefix(' ')) {
                        let id: String = name.chars().take_while(|&c| is_ident_char(c)).collect();
                        out.insert(id);
                    }
                }
            }
        }
    }
    out
}

pub fn findings_in(src: &str, scan: &Scan) -> Vec<Finding> {
    let blank = code_of(src);
    let mut out = Vec::new();
    scan.items(blank.as_bytes(), 0, blank.len(), Ctx::Module, &mut out);
    out
}

fn names_type(token: &str, path: &str) -> bool {
    token
        .strip_prefix(path)
        .is_some_and(|rest| !rest.chars().next().is_some_and(is_ident_char))
}

fn type_exception(c: &Crate, root: &str, token: &str, withheld: Option<&str>) -> bool {
    c.type_allow.iter().any(|(dep, ty, _)| {
        ident(dep) == root && names_type(token, &format!("{root}::{ty}")) && withheld != Some(*ty)
    })
}

pub fn scan_crate(c: &Crate) -> Vec<String> {
    scan_crate_without(c, None, None)
}

/// [`scan_crate`] with one `allow`/`type_allow`/`facade` entry withheld.
fn scan_crate_without(
    c: &Crate,
    withheld: Option<&str>,
    withheld_type: Option<&str>,
) -> Vec<String> {
    let global = crate::foreign_types_data::GLOBAL_EXCEPTIONS;
    let siblings = members_as_idents();
    let foreign: BTreeSet<String> = dependency_idents(c.name)
        .into_iter()
        .filter(|d| !siblings.contains(d))
        .filter(|d| !global.iter().any(|(g, _)| ident(g) == *d))
        .filter(|d| {
            !c.allow
                .iter()
                .any(|(a, _)| ident(a) == *d && withheld != Some(*a))
        })
        .collect();
    scan_files(
        c,
        &src_files(c.name),
        &foreign,
        &siblings,
        withheld,
        withheld_type,
    )
}

fn scan_files(
    c: &Crate,
    files: &[(String, String)],
    foreign: &BTreeSet<String>,
    siblings: &BTreeSet<String>,
    withheld: Option<&str>,
    withheld_type: Option<&str>,
) -> Vec<String> {
    let names = pub_names(files);
    let mut hits = Vec::new();
    for (rel, text) in files {
        let scan = Scan {
            foreign,
            siblings,
            own: c.name,
            imported: imports(&code_of(text)),
            pub_names: &names,
        };
        for f in findings_in(text, &scan) {
            match f {
                Finding::Foreign(root, token) => {
                    if type_exception(c, &root, &token, withheld_type) {
                        continue;
                    }
                    hits.push(format!(
                        "{}: {rel}: a public item names `{token}` from the third-party crate `{root}`",
                        c.name
                    ));
                }
                Finding::Sibling(root, token) => {
                    if !c
                        .facade
                        .iter()
                        .any(|(f, _)| ident(f) == root && withheld != Some(*f))
                    {
                        hits.push(format!(
                            "{}: {rel}: a public item names `{token}` from the sibling crate `{root}` (a re-export is the owner's API: import it from there, or add a reasoned `facade` entry)",
                            c.name
                        ));
                    }
                }
            }
        }
    }
    hits.sort();
    hits.dedup();
    hits
}

#[test]
fn no_third_party_type_in_a_public_api() {
    let mut hits = Vec::new();
    for c in crate::foreign_types_data::TABLE {
        hits.extend(scan_crate(c));
    }
    assert!(
        hits.is_empty(),
        "third-party or sibling type(s) in a public API (wrap it, take a plain value, or record a reasoned exception in foreign_types_data.rs and docs/API-CONVENTIONS.md):\n{}",
        hits.join("\n")
    );
}

#[test]
fn table_covers_every_member() {
    let names: Vec<&str> = crate::foreign_types_data::TABLE
        .iter()
        .map(|c| c.name)
        .collect();
    crate::common::assert_table_covers_members(
        "foreign_types",
        &names,
        crate::foreign_types_data::EXEMPT,
    );
}

#[test]
fn a_type_exception_does_not_cover_a_longer_type_name() {
    assert!(names_type(
        "a::St0601Packet` in `pub fn f()",
        "a::St0601Packet"
    ));
    assert!(names_type("a::St0601Packet<'a>", "a::St0601Packet"));
    assert!(!names_type(
        "a::St0601PacketX` in `pub fn f()",
        "a::St0601Packet"
    ));
    assert!(!names_type("a::St0601Packet_2", "a::St0601Packet"));
}

#[test]
fn a_type_exception_does_not_cover_its_sibling_types() {
    let c = Crate {
        name: "transmux",
        allow: &[],
        type_allow: &[(
            "motion-imagery-metadata",
            "St0601Packet",
            "the typed KLV read-out",
        )],
        facade: &[],
    };
    assert!(type_exception(
        &c,
        "motion_imagery_metadata",
        "motion_imagery_metadata::St0601Packet` in `pub fn f()",
        None
    ));
    assert!(!type_exception(
        &c,
        "motion_imagery_metadata",
        "motion_imagery_metadata::St0601Value` in `pub fn f()",
        None
    ));
}

fn facade_is_stale(c: &Crate, sibling: &str, files: &[(String, String)]) -> bool {
    let siblings = members_as_idents();
    !scan_files(c, files, &BTreeSet::new(), &siblings, Some(sibling), None)
        .iter()
        .any(|hit| hit.contains(&format!("from the sibling crate `{}`", ident(sibling))))
}

#[test]
fn a_used_facade_is_not_stale_and_an_unused_one_is() {
    let c = Crate {
        name: "transmux",
        allow: &[],
        type_allow: &[],
        facade: &[("isobmff", "the re-exported box")],
    };
    let used = [("x.rs".to_string(), "pub use isobmff::Ftyp;".to_string())];
    let unused = [("x.rs".to_string(), "pub fn f() {}".to_string())];
    assert!(!facade_is_stale(&c, "isobmff", &used));
    assert!(facade_is_stale(&c, "isobmff", &unused));
}

#[test]
fn every_exception_is_used() {
    let mut problems = Vec::new();
    for c in crate::foreign_types_data::TABLE {
        let deps = dependency_idents(c.name);
        for (dep, _) in c.allow {
            if !deps.contains(&ident(dep)) {
                problems.push(format!("{}: allow `{dep}` is not a dependency", c.name));
            } else if !scan_crate_without(c, Some(dep), None)
                .iter()
                .any(|hit| hit.contains(&format!("from the third-party crate `{}`", ident(dep))))
            {
                problems.push(format!("{}: allow `{dep}` is not needed (stale)", c.name));
            }
        }
        for (dep, ty, _) in c.type_allow {
            if !deps.contains(&ident(dep)) {
                problems.push(format!(
                    "{}: allow `{dep}::{ty}` is not a dependency",
                    c.name
                ));
            } else if !scan_crate_without(c, None, Some(ty))
                .iter()
                .any(|hit| hit.contains(&format!("{}::{ty}", ident(dep))))
            {
                problems.push(format!(
                    "{}: allow `{dep}::{ty}` is not needed (stale)",
                    c.name
                ));
            }
        }
        for (sibling, _) in c.facade {
            if facade_is_stale(c, sibling, &src_files(c.name)) {
                problems.push(format!(
                    "{}: facade `{sibling}` is not needed (stale)",
                    c.name
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn scan_text(src: &str, foreign: &[&str], siblings: &[&str]) -> Vec<Finding> {
    let foreign: BTreeSet<String> = foreign.iter().map(|s| s.to_string()).collect();
    let siblings: BTreeSet<String> = siblings.iter().map(|s| s.to_string()).collect();
    let names = pub_names(&[("x.rs".into(), src.into())]);
    let scan = Scan {
        foreign: &foreign,
        siblings: &siblings,
        own: "me",
        imported: imports(&code_of(src)),
        pub_names: &names,
    };
    findings_in(src, &scan)
}

#[test]
fn bites_on_every_public_shape() {
    let f = &["rtsp_types", "quick_xml"];
    for bad in [
        "pub use rtsp_types::Method;",
        "pub fn f() -> rtsp_types::StatusCode { todo() }",
        "use rtsp_types::Method;\npub fn f(m: Method) {}",
        "pub struct S { pub m: rtsp_types::Method }",
        "pub struct S(pub rtsp_types::Method);",
        "pub enum E { A(quick_xml::Error) }",
        "pub enum E { A { source: quick_xml::Error } }",
        "pub trait T { fn f(&self) -> rtsp_types::Method; }",
        "pub struct S;\nimpl S { pub fn f(&self, m: rtsp_types::Method) {} }",
        "pub struct S;\nimpl From<quick_xml::Error> for S { fn from(e: quick_xml::Error) -> S { S } }",
        "use quick_xml::{Error as XmlError, Reader};\npub type R = Reader;",
        "pub mod m { pub fn f() -> rtsp_types::Method { todo() } }",
    ] {
        assert!(!scan_text(bad, f, &[]).is_empty(), "no finding for: {bad}");
    }
}

#[test]
fn passes_private_and_allowed_shapes() {
    let f = &["rtsp_types"];
    for ok in [
        "fn f() -> rtsp_types::StatusCode { todo() }",
        "pub(crate) fn f() -> rtsp_types::StatusCode { todo() }",
        "pub fn f() { let m: rtsp_types::Method = x(); }",
        "pub struct S { m: rtsp_types::Method }",
        "pub enum E { A(String) }\nimpl E { pub(crate) fn g(m: rtsp_types::Method) {} }",
        "#[cfg(test)]\nmod tests { pub fn f() -> rtsp_types::Method { todo() } }",
        "// pub fn f() -> rtsp_types::Method\npub fn g() {}",
        "struct P;\nimpl From<rtsp_types::Method> for P { fn from(m: rtsp_types::Method) -> P { P } }",
        "pub struct S;\nimpl S { fn f(&self, m: rtsp_types::Method) {} }",
    ] {
        assert!(
            scan_text(ok, f, &[]).is_empty(),
            "finding for: {ok}: {:?}",
            scan_text(ok, f, &[])
        );
    }
}

#[test]
fn sibling_reexport_is_found() {
    let found = scan_text("pub use other_crate::Thing;", &[], &["other_crate"]);
    assert_eq!(
        found,
        vec![Finding::Sibling(
            "other_crate".into(),
            "other_crate::Thing` in `pub use other_crate::Thing".into()
        )]
    );
}
