//! Shared scanner for the lexical source guards: `non_test_source` strips the
//! items `#[cfg(test)]` compiles only for tests — `#[cfg(test)]` itself and
//! the test-only `all(..)` forms such as `#[cfg(all(test, unix))]`, by
//! [`test_only_attribute`] — with a small lexer that understands comments,
//! strings (including multi-line and raw strings) and char literals, so a brace
//! or quote inside a string cannot desynchronise it. A guard crate that keeps
//! its own extra checks takes this as a dev-dependency instead of copying it.

use std::path::Path;

/// Source with every test-only `#[cfg(...)] mod name { ... }` item removed (and an
/// out-of-line `#[cfg(test)] mod name;` declaration) — "test-only" is
/// [`test_only_attribute`] — found with a small lexer that understands
/// comments, strings (including multi-line and raw strings) and char literals, so an
/// unbalanced brace or quote inside a string cannot desynchronise it.
pub fn non_test_source(src: &str) -> String {
    non_test_source_masked(src, false)
}

/// [`non_test_source`], but every removed `#[cfg(test)]` item keeps its line
/// breaks as empty lines, so a line number in what is left is still the line
/// number in `src` — what a guard that reports `file:line` needs.
pub fn non_test_source_blanked(src: &str) -> String {
    non_test_source_masked(src, true)
}

fn non_test_source_masked(src: &str, blank: bool) -> String {
    without_attributed_items_blanked(src, test_only_attribute, blank)
}

/// Whether an attribute is exactly test-only: `#[cfg(test)]`, or an `all(..)`
/// whose every term is `test` or a platform term that only narrows a test
/// build (`unix`, `windows`). A term set that includes anything else
/// (`any(..)`, `not(..)`, a feature) is NOT test-only — that item is compiled
/// outside `cargo test` and its code must keep being scanned.
pub fn test_only_attribute(attr: &str) -> bool {
    let mut has_test = false;
    let mut all_ok = true;
    for word in attribute_words(attr) {
        match word {
            "test" => has_test = true,
            "all" | "cfg" | "unix" | "windows" => {}
            _ => all_ok = false,
        }
    }
    has_test && all_ok
}

/// The bare words of an attribute, with punctuation, brackets and quotes
/// dropped: `#[cfg(all(test, unix))]` yields `cfg all test unix`.
fn attribute_words(expr: &str) -> Vec<&str> {
    expr.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .collect()
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Index just past the `}` matching the `{` at `start`.
fn skip_block(b: &[u8], start: usize) -> usize {
    let (mut i, mut depth) = (start, 0i32);
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut d = 1;
                i += 2;
                while i < b.len() && d > 0 {
                    if b[i..].starts_with(b"/*") {
                        d += 1;
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
                        d -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            b'r' | b'b' if is_raw_string_start(b, i) => {
                i = skip_raw_string(b, i);
                continue;
            }
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                continue;
            }
            b'\'' => {
                // char literal ('x' or '\n') vs lifetime ('a)
                if b.get(i + 1) == Some(&b'\\') {
                    i += 2;
                    while i < b.len() && b[i] != b'\'' {
                        i += 1;
                    }
                    i += 1;
                } else if b.get(i + 2) == Some(&b'\'') {
                    i += 3;
                } else {
                    i += 1;
                }
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

fn is_raw_string_start(b: &[u8], i: usize) -> bool {
    let mut j = i;
    if b[j] == b'b' {
        j += 1;
    }
    if b.get(j) != Some(&b'r') {
        return false;
    }
    j += 1;
    while b.get(j) == Some(&b'#') {
        j += 1;
    }
    b.get(j) == Some(&b'"') && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
}

fn skip_raw_string(b: &[u8], i: usize) -> usize {
    let mut j = i;
    if b[j] == b'b' {
        j += 1;
    }
    j += 1; // r
    let mut hashes = 0;
    while b[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    j += 1; // opening quote
    let close: Vec<u8> = std::iter::once(b'"')
        .chain(std::iter::repeat_n(b'#', hashes))
        .collect();
    while j < b.len() && !b[j..].starts_with(&close) {
        j += 1;
    }
    j + close.len()
}

/// Source with every item carrying an attribute `matches` accepts removed —
/// a `mod … { … }` block, an out-of-line `mod …;`, or a `fn … { … }`. Line
/// breaks of a removed item are kept as empty lines, so a line number in what
/// is left is the line number in `src`. Other attributes in the same stack
/// (`#[cfg(test)]` above `#[path = "…"]` above `#[ignore]` above `fn f()`) are
/// skipped, and the item is found with the same string/comment-aware lexer as
/// [`non_test_source`].
pub fn without_attributed_items(src: &str, matches: impl Fn(&str) -> bool) -> String {
    without_attributed_items_blanked(src, matches, true)
}

/// [`without_attributed_items`], with the removed items either blanked (their
/// line breaks kept) or cut entirely.
fn without_attributed_items_blanked(
    src: &str,
    matches: impl Fn(&str) -> bool,
    blank: bool,
) -> String {
    let b = src.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    let mut slot = true;
    while i < b.len() {
        if slot && let Some(end) = attributed_item_end(src, b, i, &matches) {
            if blank {
                out.extend(src[i..end].chars().filter(|c| *c == '\n'));
            }
            i = end;
            slot = true;
            continue;
        }
        slot =
            matches!(b[i], b'\n' | b'(' | b',' | b'{') || (slot && (b[i] == b' ' || b[i] == b'\t'));
        let ch = src[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// If the line starting at `i` opens an attribute stack whose attributes
/// `matches` accepts and ends in an item, the index just past that item.
fn attributed_item_end(
    src: &str,
    b: &[u8],
    i: usize,
    matches: &impl Fn(&str) -> bool,
) -> Option<usize> {
    let mut j = i;
    let mut found = false;
    loop {
        let rest = src.get(j..)?;
        let indent = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        j += indent;
        if !b[j..].starts_with(b"#[") {
            break;
        }
        let start = j;
        let mut depth = 0i32;
        while j < b.len() {
            match b[j] {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        j += 1;
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        found |= matches(&src[start..j]);
        j = skip_ws(b, j);
    }
    found.then(|| {
        if field_head(b, j) {
            field_end(b, j)
        } else {
            item_end(b, j)
        }
    })?
}

/// Whether the item head at `j` is a struct/union field (`name: Type` or a
/// tuple field `Type,`), not a declaration such as `const NAME: Type = …`. A field's `#[cfg(test)]` must
/// remove only the field, so the rest of the enclosing struct stays scanned.
fn field_head(b: &[u8], start: usize) -> bool {
    let Some(head) = b.get(start..) else {
        return false;
    };
    let mut j = 0;
    if head.starts_with(b"pub") {
        j = 3;
        while head.get(j).is_some_and(|b| b.is_ascii_whitespace()) {
            j += 1;
        }
        if head.get(j) == Some(&b'(') {
            let Some(end) = head[j..].iter().position(|b| *b == b')') else {
                return false;
            };
            j += end + 1;
            while head.get(j).is_some_and(|b| b.is_ascii_whitespace()) {
                j += 1;
            }
        }
    }
    let name = j;
    if head.get(name..name + 2) == Some(b"r#") {
        j += 2;
    }
    if matches!(head.get(name), Some(b'[' | b'&' | b'*' | b'!')) {
        return true;
    }
    while j < head.len() && (head[j].is_ascii_alphanumeric() || head[j] == b'_') {
        j += 1;
    }
    if j == name || j > name + 1 && head[name..j].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let word = &head[name..j];
    if matches!(
        word,
        b"fn"
            | b"const"
            | b"static"
            | b"mod"
            | b"type"
            | b"use"
            | b"impl"
            | b"struct"
            | b"enum"
            | b"trait"
            | b"union"
            | b"extern"
            | b"async"
            | b"macro_rules"
    ) {
        return false;
    }
    let mut k = j;
    while k < head.len() && (head[k] == b' ' || head[k] == b'\t' || head[k] == b'\n') {
        k += 1;
    }
    matches!(
        head.get(k),
        Some(b':' | b',' | b'}' | b'<' | b')' | b'(' | b'=')
    )
}

/// Whether the field's bracket, angle and brace nestings are all closed.
fn flat_at(brackets: i32, angles: i32, braces: i32) -> bool {
    brackets == 0 && angles == 0 && braces == 0
}

/// Number of opening `<` characters at `i` (nested generic paths use `<<`).
fn angle_openings(b: &[u8], i: usize) -> i32 {
    b[i..].iter().take_while(|c| **c == b'<').count() as i32
}

/// Index just past a struct field's `;` (or its `}` for an anonymous body).
fn field_end(b: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    let mut brackets = 0i32;
    let mut angles = 0i32;
    let mut braces = 0i32;
    while j < b.len() {
        match b[j] {
            b'/' if b.get(j + 1) == Some(&b'/') => {
                while j < b.len() && b[j] != b'\n' {
                    j += 1;
                }
            }
            b'/' if b.get(j + 1) == Some(&b'*') => j = skip_comment(b, j),
            b'r' | b'b' if is_raw_string_start(b, j) => j = skip_raw_string(b, j),
            b'"' => {
                j += 1;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                j += 1;
            }
            b'\'' => j = skip_char_literal(b, j),
            b'[' | b'(' => {
                brackets += 1;
                j += 1;
            }
            b']' => {
                brackets -= 1;
                j += 1;
            }
            b')' if flat_at(brackets, angles, braces) => return Some(j),
            b')' => {
                brackets -= 1;
                j += 1;
            }
            b'<' if b.get(j + 1) != Some(&b'=') => {
                angles += angle_openings(b, j);
                j += angle_openings(b, j) as usize;
            }
            b'>' if angles > 0 && b.get(j + 1) != Some(&b'=') => {
                angles -= 1;
                j += 1;
            }
            b'{' => {
                braces += 1;
                j += 1;
            }
            b';' | b',' if flat_at(brackets, angles, braces) => {
                let mut after = skip_ws(b, j + 1);
                while b[after..].starts_with(b"//") {
                    after = skip_ws(
                        b,
                        after + 2 + b[after..].iter().take_while(|b| **b != b'\n').count(),
                    );
                }
                if b.get(after) == Some(&b'}') {
                    return Some(after);
                }
                return Some(j + 1);
            }
            b'}' if braces > 0 => {
                braces -= 1;
                j += 1;
            }
            b'}' if flat_at(brackets, angles, braces) => return Some(j),
            _ => j += 1,
        }
    }
    None
}

/// Index just past the item whose head starts at `j`: a `;`-terminated
/// declaration or a `{`-delimited body, scanning the head with the same lexer
/// so a `{`, `;` or `[` inside a string, a char literal, a comment or an array
/// type (`[u8; 4]`) cannot end it early.
fn item_end(b: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    // A `;` inside `[T; N]` or a `(..)` tuple type is not the item's end.
    let mut brackets = 0i32;
    while j < b.len() {
        match b[j] {
            b'/' if b.get(j + 1) == Some(&b'/') => {
                while j < b.len() && b[j] != b'\n' {
                    j += 1;
                }
            }
            b'/' if b.get(j + 1) == Some(&b'*') => j = skip_comment(b, j),
            b'r' | b'b' if is_raw_string_start(b, j) => j = skip_raw_string(b, j),
            b'"' => {
                j += 1;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                j += 1;
            }
            b'\'' => j = skip_char_literal(b, j),
            b'[' | b'(' => {
                brackets += 1;
                j += 1;
            }
            b']' | b')' => {
                brackets -= 1;
                j += 1;
            }
            b';' if brackets == 0 => return Some(j + 1),
            b'{' if brackets == 0 => return Some(skip_block(b, j)),
            _ => j += 1,
        }
    }
    None
}

/// The `#[cfg(...)]` forms a lexical sweep treats as test code: `#[cfg(test)]`
/// and `#[cfg(all(test, ..))]`, even when a feature also gates it. Unlike
/// [`test_only_attribute`], a `feature` term does not opt the item out: the
/// code is still a test, just one that compiles only when that feature is on.
/// Used by guards whose specification drew the line there.
pub fn test_starting_attribute(attr: &str) -> bool {
    let attr = attr.trim();
    let attr = attr.strip_prefix("#[").unwrap_or(attr);
    let attr = attr.strip_suffix(']').unwrap_or(attr);
    let Some(rest) = attr.trim().strip_prefix("cfg(") else {
        return false;
    };
    let rest = rest.trim_start();
    rest.starts_with("test") || rest.starts_with("all(test")
}

/// Index just past the char literal starting at `i` (a lifetime `'a` is not
/// one and is left to the caller).
fn skip_char_literal(b: &[u8], i: usize) -> usize {
    let mut j = i + 1;
    if b.get(j) == Some(&b'\\') {
        j += 2;
    } else if b.get(j).is_some_and(u8::is_ascii) {
        j += 1;
    }
    if b.get(j) == Some(&b'\'') {
        j + 1
    } else {
        i + 1
    }
}

/// Index just past the block comment starting at `i`.
fn skip_comment(b: &[u8], i: usize) -> usize {
    let (mut j, mut depth) = (i + 2, 1);
    while j < b.len() && depth > 0 {
        if b[j..].starts_with(b"/*") {
            depth += 1;
            j += 2;
        } else if b[j..].starts_with(b"*/") {
            depth -= 1;
            j += 2;
        } else {
            j += 1;
        }
    }
    j
}

/// Source files that exist only as `#[cfg(test)] mod name;` bodies of another
/// file in `files` (`(path, text)`), as the paths a module declaration resolves
/// to.
pub fn out_of_line_test_modules(files: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (path, src) in files {
        let p = Path::new(path);
        let dir = if p.file_name().is_some_and(|n| n == "mod.rs") {
            p.parent().map(Path::to_path_buf)
        } else {
            p.parent().zip(p.file_stem()).map(|(d, s)| d.join(s))
        };
        let Some(dir) = dir else { continue };
        let lines: Vec<&str> = src.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if line.trim_start().starts_with("#[cfg(test)]")
                && let Some(m) = next_item_is_mod(&lines, i)
                && let Some(name) = lines[m]
                    .trim()
                    .trim_start_matches("pub ")
                    .strip_prefix("mod ")
                    .and_then(|r| r.strip_suffix(';'))
            {
                out.push(dir.join(format!("{name}.rs")).display().to_string());
            }
        }
    }
    out
}

pub fn next_item_is_mod(lines: &[&str], attr: usize) -> Option<usize> {
    let mut j = attr + 1;
    while j < lines.len() && lines[j].trim_start().starts_with("#[") {
        j += 1;
    }
    let t = lines.get(j)?.trim_start();
    let t = t.strip_prefix("pub ").unwrap_or(t);
    t.starts_with("mod ").then_some(j)
}

/// Blank every comment and string/char literal in `src`, replacing each byte
/// with a space (newlines preserved), so a lexical scan can tell a real
/// attribute or keyword from one that only appears in a comment or string.
pub fn blank_comments_and_strings(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < b.len() {
        // line comment
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        // block comment (nested)
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
            let mut depth = 1;
            out.push(' ');
            out.push(' ');
            i += 2;
            while i < b.len() && depth > 0 {
                if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
                    depth += 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                } else if i + 1 < b.len() && b[i] == b'*' && b[i + 1] == b'/' {
                    depth -= 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                } else {
                    if b[i] == b'\n' {
                        out.push('\n');
                    } else {
                        out.push(' ');
                    }
                    i += 1;
                }
            }
            continue;
        }
        // raw string
        if is_raw_string_start(b, i) {
            let end = skip_raw_string(b, i);
            for &byte in &b[i..end] {
                if byte == b'\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            i = end;
            continue;
        }
        // normal string
        if b[i] == b'"' {
            out.push(' ');
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    if b[i] == b'\n' {
                        out.push('\n');
                    } else {
                        out.push(' ');
                    }
                    i += 1;
                    if i < b.len() {
                        if b[i] == b'\n' {
                            out.push('\n');
                        } else {
                            out.push(' ');
                        }
                        i += 1;
                    }
                } else {
                    if b[i] == b'\n' {
                        out.push('\n');
                    } else {
                        out.push(' ');
                    }
                    i += 1;
                }
            }
            if i < b.len() {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        // char literal
        if b[i] == b'\'' {
            let is_char = if b.get(i + 1) == Some(&b'\\') {
                true
            } else {
                b.get(i + 2) == Some(&b'\'')
            };
            if is_char {
                let mut j = i + 1;
                if b.get(j) == Some(&b'\\') {
                    j += 2;
                } else {
                    j += 1;
                }
                if b.get(j) == Some(&b'\'') {
                    j += 1;
                    for &byte in &b[i..j] {
                        if byte == b'\n' {
                            out.push('\n');
                        } else {
                            out.push(' ');
                        }
                    }
                    i = j;
                    continue;
                }
            }
        }
        let ch = src[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
