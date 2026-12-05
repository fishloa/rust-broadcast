//! Shared scanner for the source guards: `non_test_source` blanks the code
//! that compiles only for tests, found by parsing the file with `syn`
//! ([`filter`]): every item, field, variant, match arm, statement,
//! expression, parameter and macro-invocation item whose `#[cfg(...)]`
//! implies `test` ([`test_only_attribute`]). Blanking keeps every line break,
//! so a line number in what is left is the line number in the source. A file
//! `syn` cannot parse is filtered by the earlier lexer instead, and the
//! fallback is reported. A guard crate that keeps its own extra checks takes
//! this as a dev-dependency instead of copying it.

use std::path::Path;

use syn::parse::{ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::{Attribute, Meta, Token};

mod lexer;
mod parsed;

/// A filtered source file.
pub struct Filtered {
    /// The source with every gated node blanked to its line breaks.
    pub text: String,
    /// Why `syn` could not parse the file, when the lexer filtered it instead.
    pub fallback: Option<String>,
}

/// `src` with every node carrying an attribute `matches` accepts blanked to
/// its line breaks; `matches` is given the attribute's source text, such as
/// `#[cfg(test)]`. A doc comment above the gating attribute is kept, and a
/// macro body that is not Rust syntax (a `macro_rules!` transcriber) is
/// filtered by the lexer.
pub fn filter(src: &str, matches: impl Fn(&str) -> bool) -> Filtered {
    match parsed::removals(src, &matches) {
        Ok(removals) => Filtered {
            text: blank(src, &removals, &matches),
            fallback: None,
        },
        Err(reason) => Filtered {
            text: lexer::filter(src, matches),
            fallback: Some(reason),
        },
    }
}

fn blank(src: &str, removals: &[parsed::Removal], matches: &impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(src.len());
    let mut at = 0;
    for removal in removals {
        let start = removal.range.start.max(at);
        let end = removal.range.end.min(src.len());
        if start >= end {
            continue;
        }
        out.push_str(&src[at..start]);
        if removal.lexed {
            out.push_str(&lexer::filter(&src[start..end], matches));
        } else {
            out.extend(src[start..end].chars().filter(|c| *c == '\n'));
        }
        at = end;
    }
    out.push_str(&src[at..]);
    out
}

fn reported(filtered: Filtered) -> String {
    if let Some(reason) = &filtered.fallback {
        eprintln!(
            "workspace-guards: syn could not parse a source file ({reason}); the lexer filtered it"
        );
    }
    filtered.text
}

/// Source with the code that compiles only for tests blanked to its line
/// breaks: [`filter`] with [`test_only_attribute`].
pub fn non_test_source(src: &str) -> String {
    reported(filter(src, test_only_attribute))
}

/// Whether an attribute compiles its item only for tests: `#[test]`, or a
/// `cfg` predicate that implies `test` (`test`, an `all(..)` with a term that
/// implies it, or an `any(..)` whose every term implies it). One `not(..)`
/// never does and two cancel, so `#[cfg(not(test))]` stays scanned and
/// `#[cfg(not(not(test)))]` is test-only. Takes the attribute
/// (`#[cfg(test)]`, `#![cfg(test)]`) or its body (`cfg(test)`).
pub fn test_only_attribute(attr: &str) -> bool {
    let attr = attr.trim();
    if attr.starts_with('#') {
        let attributes = |input: ParseStream| {
            if input.peek2(Token![!]) {
                Attribute::parse_inner(input)
            } else {
                Attribute::parse_outer(input)
            }
        };
        attributes
            .parse_str(attr)
            .is_ok_and(|attrs| attrs.iter().any(|a| test_only_meta(&a.meta)))
    } else {
        syn::parse_str::<Meta>(attr).is_ok_and(|meta| test_only_meta(&meta))
    }
}

fn test_only_meta(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) if list.path.is_ident("cfg") => list
            .parse_args::<Meta>()
            .is_ok_and(|predicate| implies_test(&predicate)),
        _ => false,
    }
}

fn implies_test(predicate: &Meta) -> bool {
    implies_test_negated(predicate, false)
}

fn implies_test_negated(predicate: &Meta, negated: bool) -> bool {
    match predicate {
        Meta::Path(path) => !negated && path.is_ident("test"),
        Meta::List(list) if list.path.is_ident("not") => {
            let Ok(terms) = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            else {
                return false;
            };
            terms.len() == 1 && implies_test_negated(&terms[0], !negated)
        }
        Meta::List(list) if !negated => {
            let Ok(terms) = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            else {
                return false;
            };
            if list.path.is_ident("all") {
                terms.iter().any(|term| implies_test_negated(term, false))
            } else if list.path.is_ident("any") {
                !terms.is_empty() && terms.iter().all(|term| implies_test_negated(term, false))
            } else {
                false
            }
        }
        Meta::List(_) | Meta::NameValue(_) => false,
    }
}

/// Source with every node carrying an attribute `matches` accepts blanked to
/// its line breaks, a line number in what is left being the line number in
/// `src`: [`filter`], with a fallback reported.
pub fn without_attributed_items(src: &str, matches: impl Fn(&str) -> bool) -> String {
    reported(filter(src, matches))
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
        if lexer::is_raw_string_start(b, i) {
            let end = lexer::skip_raw_string(b, i);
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
