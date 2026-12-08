//! Guard: a library crate chooses no limit, timeout, interval or retry count
//! (`docs/API-CONVENTIONS.md`, "Every limit is the caller's").
//!
//! A number that bounds input-driven growth, or sets a timeout, an interval or a
//! retry count, is either (i) a protocol-derived constant whose doc comment cites
//! the specification, or (ii) the caller's, supplied through a `*Limits` /
//! `*Timings` / `*Bounds` value built by an application. Scans the non-test
//! source of every library crate in the table and fails on:
//!
//! 1. `impl Default` / `#[derive(Default)]` for a `*Limits`, `*Bounds`,
//!    `*Timings`, `*Tuning` or `*Budget` type, and a `Default` impl of a
//!    `*Config`/`*Policy`/`*Options` type whose body carries a numeric literal
//!    other than `0`/`1`, a `Duration::from_*` or a `NonZero*::new(<literal>)`;
//! 2. a `const`/`static` named `DEFAULT_*`, `MAX_*`, `*_MAX`, `*_MAX_<time unit>`
//!    (a maximum duration with the maximum in the middle of the name, as
//!    `CATCH_UP_MAX_SECS`), `*_LIMIT`,
//!    `*_CAP`, `*_CAPACITY`, `*_TIMEOUT*`, `*_INTERVAL*`, `*_RETRIES`,
//!    `*_ATTEMPTS` or `*_BUDGET` whose doc comment cites no specification;
//! 3. `usize::MAX`/`u64::MAX`/`u32::MAX`/`NonZero*::MAX` used as a value other
//!    than the saturating width conversion `try_from(..).unwrap_or(T::MAX)`;
//! 4. an `Option` struct field named `max_*`/`*_limit`/`*_cap`/`*_timeout`, or
//!    whose doc says unlimited, unbounded, no limit or forever (an optional
//!    limit: `None` must not mean "no bound"), and a `with_*`/`set_*` setter named
//!    `max_*`/`*_limit`/`*_cap`/`*_timeout` taking an `Option<..>`;
//! 5. `.unwrap_or(<literal>)`, `.unwrap_or(Duration::from_*(..))` and a
//!    `Duration::from_{secs,millis,micros,nanos}(<literal>)` outside a `const`
//!    whose doc comment cites a specification.
//!
//! 6. A `pub struct` named `*Limits`, `*Timings` or `*Bounds` with a public
//!    field and no `#[non_exhaustive]`: the caller builds one through its
//!    `for_profile` preset and `with_*` setters, so a field added later takes
//!    its preset value instead of breaking every caller's literal
//!    (`docs/API-CONVENTIONS.md`, "Construction").
//!
//! 7. A public `new` on a `*Config`/`*Limits`/`*Bounds`/`*Timings`/
//!    `*Timeouts`/`*Tuning`/`*Policy`/`*Options`/`*Settings`/`*Budget` type
//!    that takes a bare number, `Duration` or `bool`: the argument list would
//!    grow with every number the type gains. Identity values and whole value
//!    structs may be arguments; a spec model whose arguments are its wire
//!    fields is a reasoned allowlist entry.
//!
//! A named preset (#4766) is the one sanctioned exception: a constant that a
//! file names only inside `fn for_profile` bodies is the documented value of a
//! [`broadcast_core::Profile`] preset, so neither its name nor a literal
//! `Duration` in its value is a hit. A second test requires every public
//! `*Limits` / `*Bounds` / `*Timings` struct of a library crate to offer
//! `for_profile`, or to carry a reasoned entry in
//! [`crate::no_library_limits_data::PRESET_EXEMPT`]. Only a `for_profile`
//! defined in an inherent `impl` of a `*Limits` / `*Bounds` / `*Timings` /
//! `*Config` type counts, and naming a `Profile::*` variant in library code is
//! itself a hit: choosing the deployment class is the application's.
//!
//! "Cites a specification" is [`cites_a_specification`]: a `private/specs` path,
//! a `§`, an `RFC <n>`, or a named standards body with a number.
//!
//! Application code is out of scope: a whole crate in [`EXEMPT`], and in every
//! crate `src/bin/`, `main.rs`, a `cli` module and the files a crate lists in its
//! `app_paths`. Test code is skipped as in the other guards.
//!
//! **This is a lexical tripwire, not a proof.** A number reached through a
//! renamed helper evades it; code review is the real control. Every `allow`
//! entry is pinned to the exact trimmed source line, states why the hit is not a
//! library-chosen limit (or names the issue that tracks the debt), and a stale
//! entry (no longer flagged) fails: the list only shrinks.

use workspace_guards::scan;

pub struct Crate {
    pub name: &'static str,
    /// Path prefixes or file names under the crate that are application code
    /// inside a library crate, each with its reason.
    pub app_paths: &'static [(&'static str, &'static str)],
    /// `(path relative to the crate, exact trimmed source line, reason)`.
    pub allow: &'static [(&'static str, &'static str, &'static str)],
}

pub type Exemption = (&'static str, &'static str);

pub const LIMIT_TYPE_SUFFIXES: &[&str] = &["Limits", "Bounds", "Timings", "Tuning", "Budget"];
pub const CONFIG_TYPE_SUFFIXES: &[&str] = &["Config", "Policy", "Options"];
const LIMIT_NAME_SUFFIXES: &[&str] = &[
    "_LIMIT",
    "_CAP",
    "_CAPACITY",
    "_RETRIES",
    "_ATTEMPTS",
    "_BUDGET",
    "_MAX",
];
const LIMIT_NAME_INFIXES: &[&str] = &["_TIMEOUT", "_INTERVAL"];
const LIMIT_NAME_TIMED_MAX_SUFFIXES: &[&str] = &[
    "_MAX_SECS",
    "_MAX_MS",
    "_MAX_MILLIS",
    "_MAX_MICROS",
    "_MAX_US",
    "_MAX_NANOS",
];
const NARROW_FIELD_TYPES: &[&str] = &["u8", "u16", "i8", "i16"];
const FIELD_NAME_SUFFIXES: &[&str] = &["_BITS", "_BIT", "_SHIFT", "_MASK", "_OFFSET", "_DIVISOR"];
const ERROR_REPORT_FIELDS: &[&str] = &["need:", "have:", "got:", "found:"];
/// The shared shortfall kinds whose first constructor argument is the `need`
/// an [`ERROR_REPORT_FIELDS`] label names in a struct literal.
const NEED_FIRST_CONSTRUCTORS: &[&str] = &["BufferTooShort::new(", "OutputBufferTooSmall::new("];
const MAX_CHAIN_LINES: usize = 3;
const CONVERSION_CALLS: &[&str] = &["try_from", "checked_", "ring_offset", "try_into"];
const UNLIMITED_WORDS: &[&str] = &["unlimited", "unbounded", "no limit", "forever"];
const OPTIONAL_FIELD_SUFFIXES: &[&str] = &["_limit", "_cap", "_timeout"];
const SENTINEL_TYPES: &[&str] = &[
    "usize",
    "u64",
    "u32",
    "NonZeroUsize",
    "NonZeroU64",
    "NonZeroU32",
];
const DURATION_CONSTRUCTORS: &[&str] = &[
    "Duration::from_secs(",
    "Duration::from_millis(",
    "Duration::from_micros(",
    "Duration::from_nanos(",
];
const STANDARDS_BODIES: &[&str] = &[
    "ETSI", "DASH", "IOP", "ISO", "IEC", "ITU", "SCTE", "ANSI", "SMPTE", "ATSC", "VSF", "DVB",
    "W3C", "CTA",
];

pub const KIND_DEFAULT: &str = "default";
pub const KIND_CONST: &str = "const";
pub const KIND_SENTINEL: &str = "max-sentinel";
pub const KIND_OPTION: &str = "optional-limit";
pub const KIND_LITERAL: &str = "literal";
pub const KIND_NON_EXHAUSTIVE: &str = "exhaustive-value-struct";
pub const KIND_PROFILE: &str = "profile-choice";
pub const KIND_POSITIONAL: &str = "positional-policy-new";
const POLICY_TYPE_SUFFIXES: &[&str] = &[
    "Config", "Limits", "Bounds", "Timings", "Timeouts", "Tuning", "Policy", "Options", "Settings",
    "Budget",
];
const BARE_POLICY_TYPES: &[&str] = &[
    "usize",
    "u8",
    "u16",
    "u32",
    "u64",
    "i32",
    "i64",
    "f32",
    "f64",
    "bool",
    "Duration",
    "NonZeroUsize",
    "NonZeroU8",
    "NonZeroU16",
    "NonZeroU32",
    "NonZeroU64",
];
const VALUE_STRUCT_SUFFIXES: &[&str] = &["Limits", "Timings", "Bounds", "Tuning"];

#[derive(Debug, PartialEq, Eq)]
pub struct Hit {
    pub line: usize,
    pub kind: &'static str,
    pub text: String,
}

/// Whether a doc/comment block names a specification the number comes from.
pub fn cites_a_specification(doc: &str) -> bool {
    if doc.contains("private/specs") || doc.contains('§') {
        return true;
    }
    let words: Vec<&str> = doc
        .split(|c: char| !(c.is_alphanumeric() || c == '/'))
        .filter(|w| !w.is_empty())
        .collect();
    let numbered = |i: usize| {
        words[i + 1..]
            .iter()
            .take(4)
            .any(|w| w.chars().any(|c| c.is_ascii_digit()))
    };
    words.iter().enumerate().any(|(i, w)| {
        (*w == "RFC"
            && words
                .get(i + 1)
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit())))
            || (STANDARDS_BODIES.contains(w) && numbered(i))
    })
}

/// An attribute that compiles an item only for tests or the test-support feature.
fn test_gated(attr: &str) -> bool {
    scan::test_only_attribute(attr)
        || scan::test_starting_attribute(attr)
        || attr.contains("any(test")
        || attr.contains("\"test-support\"")
}

struct Source {
    docs: Vec<String>,
    code: Vec<String>,
    flat: String,
    starts: Vec<usize>,
}

impl Source {
    fn new(text: &str) -> Self {
        let production = scan::without_attributed_items(text, test_gated);
        let flat = scan::blank_comments_and_strings(&production);
        let mut starts = vec![0];
        starts.extend(flat.match_indices('\n').map(|(i, _)| i + 1));
        Source {
            docs: production.lines().map(str::to_string).collect(),
            code: flat.lines().map(str::to_string).collect(),
            flat,
            starts,
        }
    }

    fn line_of(&self, offset: usize) -> usize {
        self.starts.partition_point(|s| *s <= offset)
    }

    fn doc_above(&self, line: usize) -> String {
        let mut block = Vec::new();
        let mut i = line - 1;
        while i > 0 {
            let t = self.docs[i - 1].trim();
            if t.starts_with("//") || t.starts_with("#[") || t.starts_with("*") {
                block.push(t);
                i -= 1;
            } else {
                break;
            }
        }
        block.join("\n")
    }

    fn body_after(&self, from: usize) -> Option<(usize, usize)> {
        let open = from + self.flat[from..].find(['{', ';'])?;
        if self.flat.as_bytes()[open] != b'{' {
            return None;
        }
        let mut depth = 0usize;
        for (i, b) in self.flat.as_bytes()[open..].iter().enumerate() {
            match b {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((open, open + i));
                    }
                }
                _ => {}
            }
        }
        None
    }
}

fn ends_with_any(name: &str, suffixes: &[&str]) -> bool {
    suffixes.iter().any(|s| name.ends_with(s))
}

fn ident_after<'a>(s: &'a str, keyword: &str) -> Option<&'a str> {
    let at = s.find(keyword)? + keyword.len();
    let rest = s[at..].trim_start();
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

fn body_has_policy_number(body: &str) -> bool {
    crate::magic_numbers::has_numeric_literal(body)
        || body.contains("Duration::from_")
        || body.contains("NonZero")
}

fn detect_defaults(src: &Source, hits: &mut Vec<Hit>) {
    for (i, line) in src.code.iter().enumerate() {
        let t = line.trim();
        if t.starts_with("#[derive(") && t.contains("Default") {
            let item = src.code[i + 1..]
                .iter()
                .map(|l| l.trim())
                .find(|l| !l.starts_with("#["));
            if let Some(name) =
                item.and_then(|l| ident_after(l, "struct ").or_else(|| ident_after(l, "enum ")))
                && ends_with_any(name, LIMIT_TYPE_SUFFIXES)
            {
                hits.push(Hit {
                    line: i + 1,
                    kind: KIND_DEFAULT,
                    text: format!("derive(Default) for {name}"),
                });
            }
        }
        let Some(at) = t.find("Default for ") else {
            continue;
        };
        if !t.starts_with("impl") {
            continue;
        }
        let name = ident_after(&t[at..], "Default for ").unwrap_or_default();
        if ends_with_any(name, LIMIT_TYPE_SUFFIXES) {
            hits.push(Hit {
                line: i + 1,
                kind: KIND_DEFAULT,
                text: format!("impl Default for {name}"),
            });
        } else if ends_with_any(name, CONFIG_TYPE_SUFFIXES) {
            let offset = src.starts[i] + line.find("Default for ").unwrap_or_default();
            if let Some((open, close)) = src.body_after(offset)
                && body_has_policy_number(&src.flat[open..close])
            {
                hits.push(Hit {
                    line: i + 1,
                    kind: KIND_DEFAULT,
                    text: format!("impl Default for {name} supplies a number"),
                });
            }
        }
    }
}

fn detect_non_exhaustive_value_structs(src: &Source, hits: &mut Vec<Hit>) {
    for (i, line) in src.code.iter().enumerate() {
        let t = line.trim();
        let Some(name) = t
            .strip_prefix("pub struct ")
            .and_then(|rest| ident_after(rest, ""))
        else {
            continue;
        };
        if !ends_with_any(name, VALUE_STRUCT_SUFFIXES) || !t.ends_with('{') {
            continue;
        }
        let has_pub_field = src.code[i + 1..]
            .iter()
            .map(|l| l.trim())
            .take_while(|l| *l != "}")
            .any(|l| l.starts_with("pub "));
        let attributed = src.code[..i]
            .iter()
            .rev()
            .map(|l| l.trim())
            .take_while(|l| l.is_empty() || l.starts_with("#["))
            .any(|l| l == "#[non_exhaustive]");
        if has_pub_field && !attributed {
            hits.push(Hit {
                line: i + 1,
                kind: KIND_NON_EXHAUSTIVE,
                text: src.docs[i].trim().to_string(),
            });
        }
    }
}

/// A public `new` on a configuration, limits, policy or timeouts type that
/// takes a bare number, `Duration` or `bool`: such an argument list grows
/// whenever the type gains a number, breaking every caller. Identity values
/// and whole value structs may be arguments; a number lives in a value
/// struct with a preset, or is set through `with_*`.
fn detect_positional_policy_new(src: &Source, hits: &mut Vec<Hit>) {
    for (at, _) in src.flat.match_indices("impl ") {
        let line_start = src.flat[..at].rfind('\n').map_or(0, |n| n + 1);
        if !src.flat[line_start..at].trim().is_empty() {
            continue;
        }
        let Some(ty) = ident_after(&src.flat[at..], "impl ") else {
            continue;
        };
        let after = &src.flat[at + "impl ".len() + ty.len()..];
        if !after.trim_start().starts_with('{') || !ends_with_any(ty, POLICY_TYPE_SUFFIXES) {
            continue;
        }
        let Some((open, close)) = src.body_after(at) else {
            continue;
        };
        for needle in ["pub fn new(", "pub const fn new("] {
            for (fn_at, _) in src.flat[open..close].match_indices(needle) {
                let args_from = open + fn_at + needle.len();
                let Some(args_len) = src.flat[args_from..].find(')') else {
                    continue;
                };
                let args = &src.flat[args_from..args_from + args_len];
                let bare = args.split(',').any(|arg| {
                    arg.split_once(':').is_some_and(|(_, ty)| {
                        let ty = ty.trim();
                        let last = ty.rsplit("::").next().unwrap_or(ty);
                        BARE_POLICY_TYPES.contains(&last)
                    })
                });
                if bare {
                    let line = src.line_of(open + fn_at);
                    hits.push(Hit {
                        line,
                        kind: KIND_POSITIONAL,
                        text: src.docs[line - 1].trim().to_string(),
                    });
                }
            }
        }
    }
}

fn limit_named(name: &str) -> bool {
    name.starts_with("DEFAULT_")
        || name.starts_with("MAX_")
        || ends_with_any(name, LIMIT_NAME_SUFFIXES)
        || ends_with_any(name, LIMIT_NAME_TIMED_MAX_SUFFIXES)
        || LIMIT_NAME_INFIXES.iter().any(|i| name.contains(i))
}

fn item_text(src: &Source, line: usize) -> String {
    let mut text = String::new();
    for l in &src.code[line - 1..] {
        text.push_str(l.trim());
        text.push(' ');
        if l.trim_end().ends_with(';') {
            break;
        }
    }
    text
}

fn declared_type_and_value(item: &str) -> (&str, &str) {
    let Some((head, value)) = item.split_once('=') else {
        return ("", "");
    };
    let ty = head.split_once(':').map_or("", |(_, t)| t.trim());
    (ty, value)
}

fn is_text_or_array(ty: &str) -> bool {
    ty.starts_with("&str")
        || ty.starts_with("&'static str")
        || ty.starts_with('[')
        || ty.starts_with("&[")
        || ty.starts_with("&'static [")
}

fn is_field_width_value(value: &str) -> bool {
    let v = value.trim();
    v.starts_with("0x")
        || v.starts_with("u8::MAX")
        || v.starts_with("u16::MAX")
        || v.contains("<<")
        || v.contains("_BITS")
        || v.contains("::BITS")
}

fn is_narrow_field_type(ty: &str) -> bool {
    NARROW_FIELD_TYPES.contains(&ty)
}

fn carries_a_number(value: &str) -> bool {
    crate::magic_numbers::has_numeric_literal(value)
        || value.contains("Duration::")
        || value.contains("::MAX")
}

fn detect_consts(src: &Source, hits: &mut Vec<Hit>) {
    for (i, line) in src.code.iter().enumerate() {
        let Some(name) = crate::magic_numbers::const_name(line.trim()) else {
            continue;
        };
        if !limit_named(name) || ends_with_any(name, FIELD_NAME_SUFFIXES) {
            continue;
        }
        let item = item_text(src, i + 1);
        let (ty, value) = declared_type_and_value(&item);
        if is_text_or_array(ty)
            || ty == "bool"
            || is_narrow_field_type(ty)
            || !carries_a_number(value)
            || is_field_width_value(value)
        {
            continue;
        }
        if !cites_a_specification(&src.doc_above(i + 1)) {
            hits.push(Hit {
                line: i + 1,
                kind: KIND_CONST,
                text: src.docs[i].trim().to_string(),
            });
        }
    }
}

const COMPARISONS: &[&str] = &["<=", ">=", "!=", "==", "<", ">"];

fn is_width_idiom(src: &Source, line: usize, at: usize, len: usize) -> bool {
    let code = &src.code[line];
    let before = code[..at].trim_end();
    let after = code[at + len..].trim_start();
    before.ends_with("from(")
        || after.starts_with("as ")
        || COMPARISONS.iter().any(|c| before.ends_with(c))
        || COMPARISONS.iter().any(|c| after.starts_with(c))
        || ERROR_REPORT_FIELDS.iter().any(|f| before.ends_with(f))
        || is_need_argument(src, line, before)
        || before.ends_with(".notify(")
        || (is_fallback(before) && converts_nearby(src, line))
}

/// The value is the `need` (first) argument of a shortfall constructor, on
/// the call's line or alone on the line after it.
fn is_need_argument(src: &Source, line: usize, before: &str) -> bool {
    let opens = |text: &str| NEED_FIRST_CONSTRUCTORS.iter().any(|c| text.ends_with(c));
    opens(before) || (before.is_empty() && line > 0 && opens(src.code[line - 1].trim_end()))
}

fn is_fallback(before: &str) -> bool {
    before.ends_with(".unwrap_or(")
        || before.ends_with(".map_or(")
        || before.ends_with(".unwrap_or_else(|_| ")
}

fn converts_nearby(src: &Source, line: usize) -> bool {
    src.code[line.saturating_sub(MAX_CHAIN_LINES)..=line]
        .iter()
        .any(|l| CONVERSION_CALLS.iter().any(|c| l.contains(c)))
}

fn detect_sentinels(src: &Source, hits: &mut Vec<Hit>) {
    for (i, line) in src.code.iter().enumerate() {
        for ty in SENTINEL_TYPES {
            let needle = format!("{ty}::MAX");
            for (at, _) in line.match_indices(&needle) {
                let word =
                    |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
                if word(line.as_bytes().get(at + needle.len()))
                    || (at > 0 && word(line.as_bytes().get(at - 1)))
                    || is_width_idiom(src, i, at, needle.len())
                {
                    continue;
                }
                hits.push(Hit {
                    line: i + 1,
                    kind: KIND_SENTINEL,
                    text: src.docs[i].trim().to_string(),
                });
            }
        }
    }
}

fn detect_option_fields(src: &Source, hits: &mut Vec<Hit>) {
    for (offset, _) in src.flat.match_indices("struct ") {
        let Some((open, close)) = src.body_after(offset) else {
            continue;
        };
        let first = src.line_of(open);
        let last = src.line_of(close);
        let mut depth = 0usize;
        for no in first..=last {
            let line = &src.code[no - 1];
            let t = line.trim();
            if depth == 1 || (no == first && t.contains('{')) {
                let field = t.strip_prefix("pub ").unwrap_or(t);
                let field = field
                    .strip_prefix("pub(crate) ")
                    .unwrap_or(field)
                    .trim_start();
                if let Some((name, ty)) = field.split_once(':')
                    && ty.trim_start().starts_with("Option<")
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                {
                    let doc = src.doc_above(no).to_lowercase();
                    let named =
                        name.starts_with("max_") || ends_with_any(name, OPTIONAL_FIELD_SUFFIXES);
                    if named || UNLIMITED_WORDS.iter().any(|w| doc.contains(w)) {
                        hits.push(Hit {
                            line: no,
                            kind: KIND_OPTION,
                            text: src.docs[no - 1].trim().to_string(),
                        });
                    }
                }
            }
            for c in line.chars() {
                match c {
                    '{' => depth += 1,
                    '}' => depth = depth.saturating_sub(1),
                    _ => {}
                }
            }
        }
    }
}

fn detect_option_setters(src: &Source, hits: &mut Vec<Hit>) {
    for (i, line) in src.code.iter().enumerate() {
        let t = line.trim();
        let Some(rest) = t
            .strip_prefix("pub fn with_")
            .or_else(|| t.strip_prefix("pub fn set_"))
        else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !(name.starts_with("max_") || ends_with_any(&name, OPTIONAL_FIELD_SUFFIXES)) {
            continue;
        }
        let mut signature = String::new();
        for l in src.code[i..].iter().take(MAX_CHAIN_LINES) {
            signature.push_str(l.trim());
            if l.contains('{') || l.contains(';') {
                break;
            }
        }
        if signature.contains("Option<") {
            hits.push(Hit {
                line: i + 1,
                kind: KIND_OPTION,
                text: src.docs[i].trim().to_string(),
            });
        }
    }
}

fn in_cited_const(src: &Source, line: usize) -> bool {
    for back in 0..=4 {
        let Some(i) = (line - 1).checked_sub(back) else {
            return false;
        };
        let t = src.code[i].trim();
        if crate::magic_numbers::const_name(t).is_some() {
            return cites_a_specification(&src.doc_above(i + 1));
        }
        if back > 0 && t.ends_with(';') {
            return false;
        }
    }
    false
}

fn literal_argument(code: &str, needle: &str) -> bool {
    code.match_indices(needle).any(|(at, _)| {
        let rest = &code[at + needle.len()..];
        let arg = rest.split(')').next().unwrap_or_default();
        crate::magic_numbers::has_numeric_literal(arg)
    })
}

fn detect_literal_timings(src: &Source, hits: &mut Vec<Hit>) {
    for (i, line) in src.code.iter().enumerate() {
        let unwrap_literal = line.match_indices(".unwrap_or(").any(|(at, _)| {
            let arg = line[at + ".unwrap_or(".len()..]
                .split(')')
                .next()
                .unwrap_or_default()
                .trim();
            arg.starts_with(|c: char| c.is_ascii_digit())
                && crate::magic_numbers::has_numeric_literal(arg)
                || arg.starts_with("Duration::from_")
        });
        let duration_literal = DURATION_CONSTRUCTORS
            .iter()
            .any(|n| literal_argument(line, n));
        if (unwrap_literal || duration_literal) && !in_cited_const(src, i + 1) {
            hits.push(Hit {
                line: i + 1,
                kind: KIND_LITERAL,
                text: src.docs[i].trim().to_string(),
            });
        }
    }
}

const PRESET_FN: &str = "fn for_profile(";

fn word_at(flat: &str, at: usize, len: usize) -> bool {
    let bytes = flat.as_bytes();
    let ident = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    !ident(at.checked_sub(1).and_then(|i| bytes.get(i))) && !ident(bytes.get(at + len))
}

/// Suffixes of the types whose `for_profile` builds a preset.
const PRESET_TYPE_SUFFIXES: &[&str] = &[
    "Limits",
    "Bounds",
    "Timings",
    "Config",
    "Schedule",
    "Timeouts",
    "Policy",
    "Tuning",
    "Leads",
    "Cadence",
    "Capacities",
];

/// The body of every `fn for_profile(` defined directly in an inherent
/// `impl <Name> {` block of a `*Limits` / `*Bounds` / `*Timings` / `*Config`
/// type, as `(open, close)` offsets into `src.flat`. Only `name`'s blocks
/// when `name` is given.
fn preset_bodies(src: &Source, name: Option<&str>) -> Vec<(usize, usize)> {
    let mut bodies = Vec::new();
    for (at, _) in src.flat.match_indices("impl ") {
        let line_start = src.flat[..at].rfind('\n').map_or(0, |n| n + 1);
        if !src.flat[line_start..at].trim().is_empty() {
            continue;
        }
        let Some(ty) = ident_after(&src.flat[at..], "impl ") else {
            continue;
        };
        let after = &src.flat[at + "impl ".len() + ty.len()..];
        if !after.trim_start().starts_with('{')
            || !ends_with_any(ty, PRESET_TYPE_SUFFIXES)
            || name.is_some_and(|n| n != ty)
        {
            continue;
        }
        let Some((open, close)) = src.body_after(at) else {
            continue;
        };
        for (fn_at, _) in src.flat[open..close].match_indices(PRESET_FN) {
            if let Some(body) = src.body_after(open + fn_at) {
                bodies.push(body);
            }
        }
    }
    bodies
}

/// Line spans of the constants this file names only inside `for_profile`
/// bodies: the documented values of a named preset.
fn preset_const_spans(src: &Source) -> Vec<(usize, usize)> {
    preset_const_named_spans(src)
        .into_iter()
        .map(|(first, last, _)| (first, last))
        .collect()
}

fn preset_const_named_spans(src: &Source) -> Vec<(usize, usize, &str)> {
    let bodies = preset_bodies(src, None);
    if bodies.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    for (i, line) in src.code.iter().enumerate() {
        let Some(name) = crate::magic_numbers::const_name(line.trim()) else {
            continue;
        };
        let first = i + 1;
        let last = src.code[i..]
            .iter()
            .position(|l| l.trim_end().ends_with(';'))
            .map_or(first, |n| first + n);
        let mut used = false;
        let mut elsewhere = false;
        for (at, _) in src.flat.match_indices(name) {
            if !word_at(&src.flat, at, name.len()) {
                continue;
            }
            let no = src.line_of(at);
            if (first..=last).contains(&no) {
                continue;
            }
            if bodies
                .iter()
                .any(|(open, close)| (*open..*close).contains(&at))
            {
                used = true;
            } else {
                elsewhere = true;
            }
        }
        if used && !elsewhere {
            spans.push((first, last, name));
        }
    }
    spans
}

const PROFILE_VARIANTS: &[&str] = &[
    "Profile::Embedded",
    "Profile::Device",
    "Profile::Server",
    "Profile::Headend",
];

/// A library that names a `broadcast_core::Profile` variant has chosen its
/// caller's deployment class: only an application chooses one. The file that
/// defines the enum is exempt.
fn detect_profile_choice(src: &Source, hits: &mut Vec<Hit>) {
    if src.flat.contains("pub enum Profile") {
        return;
    }
    for (i, line) in src.code.iter().enumerate() {
        let named = PROFILE_VARIANTS.iter().any(|v| {
            line.match_indices(v)
                .any(|(at, _)| word_at(line, at, v.len()))
        });
        if named {
            hits.push(Hit {
                line: i + 1,
                kind: KIND_PROFILE,
                text: src.docs[i].trim().to_string(),
            });
        }
    }
}

pub fn detect(text: &str) -> Vec<Hit> {
    let src = Source::new(text);
    let mut hits = detect_all(&src);
    let presets = preset_const_spans(&src);
    hits.retain(|h| {
        !(matches!(h.kind, KIND_CONST | KIND_LITERAL)
            && presets.iter().any(|(a, b)| (*a..=*b).contains(&h.line)))
    });
    let named = preset_const_named_spans(&src);
    hits.retain(|h| h.kind != KIND_PROFILE || !names_its_own_profile(&src, &named, h.line));
    hits
}

/// A preset constant for one profile (`*_EMBEDDED`, `*_DEVICE`, `*_SERVER`,
/// `*_HEADEND`, named only inside `fn for_profile` bodies) may start from that
/// same profile's preset of another type: it names no deployment class of its
/// own, and a field the other type gains later takes the matching value.
fn names_its_own_profile(src: &Source, named: &[(usize, usize, &str)], line: usize) -> bool {
    let Some((_, _, name)) = named.iter().find(|(a, b, _)| (*a..=*b).contains(&line)) else {
        return false;
    };
    let text = &src.code[line - 1];
    let mut variants = PROFILE_VARIANTS.iter().filter(|v| {
        text.match_indices(*v)
            .any(|(at, _)| word_at(text, at, v.len()))
    });
    variants.all(|v| {
        let suffix = v.trim_start_matches("Profile::").to_ascii_uppercase();
        name.ends_with(&format!("_{suffix}"))
    })
}

fn detect_all(src: &Source) -> Vec<Hit> {
    let mut hits = Vec::new();
    detect_defaults(src, &mut hits);
    detect_non_exhaustive_value_structs(src, &mut hits);
    detect_consts(src, &mut hits);
    detect_sentinels(src, &mut hits);
    detect_option_fields(src, &mut hits);
    detect_option_setters(src, &mut hits);
    detect_literal_timings(src, &mut hits);
    detect_profile_choice(src, &mut hits);
    detect_positional_policy_new(src, &mut hits);
    hits.sort_by_key(|h| (h.line, h.kind));
    hits.dedup();
    hits
}

fn is_application_path(rel: &str, c: &Crate) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    rel.contains("/bin/")
        || name == "main.rs"
        || name == "cli.rs"
        || rel.contains("/cli/")
        || c.app_paths.iter().any(|(p, _)| rel.starts_with(p))
}

pub fn problems_in(c: &Crate, files: &[(String, String)]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut used = vec![false; c.allow.len()];
    for (rel, text) in files {
        if crate::magic_numbers::is_test_file(rel) || is_application_path(rel, c) {
            continue;
        }
        for hit in detect(text) {
            let trimmed = hit.text.as_str();
            let pinned = c
                .allow
                .iter()
                .position(|(p, line, _)| *p == rel && *line == trimmed);
            match pinned {
                Some(i) => used[i] = true,
                None => problems.push(format!(
                    "{}: {rel}:{}: [{}] {trimmed}",
                    c.name, hit.line, hit.kind
                )),
            }
        }
    }
    for (i, u) in used.iter().enumerate() {
        if !*u {
            let (path, line, _) = c.allow[i];
            problems.push(format!("{}: stale allowlist entry: {path}: {line}", c.name));
        }
    }
    problems
}

#[test]
fn library_crates_choose_no_limit() {
    let mut problems = Vec::new();
    for c in crate::no_library_limits_data::TABLE {
        let files = workspace_guards::src_files(c.name);
        assert!(!files.is_empty(), "{}: no source files under src/", c.name);
        problems.extend(problems_in(c, &files));
    }
    assert!(
        problems.is_empty(),
        "library-chosen limit, timing or retry count (make it caller-supplied through a *Limits/*Timings/*Bounds value, cite the specification in the item's doc, or add a reasoned allowlist entry in no_library_limits_data.rs):\n{}",
        problems.join("\n")
    );
}

/// The public `*Limits` / `*Bounds` / `*Timings` structs of `files` that no
/// `impl` block gives a `for_profile`.
pub fn structs_without_presets(files: &[(String, String)]) -> Vec<String> {
    let sources: Vec<Source> = files
        .iter()
        .filter(|(rel, _)| !crate::magic_numbers::is_test_file(rel))
        .map(|(_, text)| Source::new(text))
        .collect();
    let mut missing = Vec::new();
    for src in &sources {
        for line in &src.code {
            let Some(name) = line
                .trim()
                .strip_prefix("pub struct ")
                .and_then(|rest| ident_after(rest, ""))
            else {
                continue;
            };
            if !ends_with_any(name, VALUE_STRUCT_SUFFIXES) {
                continue;
            }
            let offered = sources
                .iter()
                .any(|s| !preset_bodies(s, Some(name)).is_empty());
            if !offered {
                missing.push(name.to_string());
            }
        }
    }
    missing
}

#[test]
fn limit_structs_offer_presets() {
    let exempt = crate::no_library_limits_data::PRESET_EXEMPT;
    let mut problems = Vec::new();
    let mut used = vec![false; exempt.len()];
    for c in crate::no_library_limits_data::TABLE {
        let files = workspace_guards::src_files(c.name);
        for name in structs_without_presets(&files) {
            match exempt
                .iter()
                .position(|(krate, ty, _)| *krate == c.name && *ty == name)
            {
                Some(i) => used[i] = true,
                None => problems.push(format!(
                    "{}: `{name}` has no `for_profile` preset and no PRESET_EXEMPT entry",
                    c.name
                )),
            }
        }
    }
    for (i, (krate, ty, reason)) in exempt.iter().enumerate() {
        if !used[i] {
            problems.push(format!("stale PRESET_EXEMPT entry: {krate} {ty}"));
        }
        if reason.len() <= 20 {
            problems.push(format!("PRESET_EXEMPT {krate} {ty}: reason too thin"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn detector_preset_constants() {
    let preset = "/// Server: a reason.\nconst MAX_QUEUE_SERVER: usize = 64;\n/// Server: wait.\nconst WAIT_SERVER: Duration = Duration::from_secs(5);\nimpl QueueLimits {\n    pub fn for_profile(p: Profile) -> Self {\n        Self { q: MAX_QUEUE_SERVER, w: WAIT_SERVER }\n    }\n}\n";
    assert!(kinds(preset).is_empty());
    let leaked = format!("{preset}fn other() -> usize {{ MAX_QUEUE_SERVER }}\n");
    assert_eq!(kinds(&leaked), [KIND_CONST]);
    assert_eq!(
        kinds("const MAX_QUEUE_SERVER: usize = 64;\nfn new() -> usize { MAX_QUEUE_SERVER }\n"),
        [KIND_CONST]
    );
}

#[test]
fn detector_preset_allowance_needs_a_limit_type_impl() {
    let free_fn = "/// Our choice.\nconst WAIT_SERVER: Duration = Duration::from_secs(5);\nfn for_profile(p: Profile) -> Duration {\n    WAIT_SERVER\n}\n";
    assert_eq!(kinds(free_fn), [KIND_LITERAL]);
    let other_type = "/// Our choice.\nconst WAIT_SERVER: Duration = Duration::from_secs(5);\nimpl Session {\n    pub fn for_profile(p: Profile) -> Duration {\n        WAIT_SERVER\n    }\n}\n";
    assert_eq!(kinds(other_type), [KIND_LITERAL]);
    let config = "/// Our choice.\nconst WAIT_SERVER: Duration = Duration::from_secs(5);\nimpl IngestConfig {\n    pub fn for_profile(p: Profile) -> Duration {\n        WAIT_SERVER\n    }\n}\n";
    assert!(kinds(config).is_empty());
}

#[test]
fn detector_positional_policy_new() {
    assert_eq!(
        kinds(
            "impl RtmpServerConfig {\n    pub fn new(limits: ServerLimits, chunk_size: u32) -> Self {\n        todo()\n    }\n}\n"
        ),
        [KIND_POSITIONAL]
    );
    assert_eq!(
        kinds(
            "impl Timeouts {\n    pub const fn new(connect: core::time::Duration) -> Self {\n        todo()\n    }\n}\n"
        ),
        [KIND_POSITIONAL]
    );
    assert!(
        kinds("impl RtspServerConfig {\n    pub fn new(limits: RtspLimits, timeouts: Timeouts) -> Self {\n        todo()\n    }\n}\n")
            .is_empty(),
        "identity and whole value structs are allowed"
    );
    assert!(
        kinds("impl SiDemuxConfig {\n    pub(crate) fn new(gate: NonZeroUsize) -> Self {\n        todo()\n    }\n}\n")
            .is_empty(),
        "a crate-private constructor is the type's own"
    );
    assert!(
        kinds("impl Packet {\n    pub fn new(len: usize) -> Self {\n        todo()\n    }\n}\n")
            .is_empty(),
        "only configuration, limits, policy and timeouts types"
    );
}

#[test]
fn detector_profile_choice_in_library_code() {
    let preset = |variant: &str, suffix: &str| {
        format!(
            "/// Doc.\nconst AMF0_{suffix}: Amf0Limits =\n    Amf0Limits::for_profile(Profile::{variant}).with_max_depth(D);\nimpl FlvDemuxLimits {{\n    pub fn for_profile(profile: Profile) -> Self {{\n        Self {{ amf0: profile.select(AMF0_{suffix}, AMF0_{suffix}, AMF0_{suffix}, AMF0_{suffix}) }}\n    }}\n}}\n"
        )
    };
    assert_eq!(
        kinds(&preset("Device", "DEVICE")),
        Vec::<&str>::new(),
        "a profile's preset constant starts from the same profile"
    );
    assert_eq!(kinds(&preset("Headend", "DEVICE")), [KIND_PROFILE]);
    assert_eq!(
        kinds(
            "fn trunk() -> TrunkLimits {\n    TrunkLimits::for_profile(broadcast_core::Profile::Server)\n}\n"
        ),
        [KIND_PROFILE]
    );
    assert_eq!(kinds("let p = Profile::Headend;\n"), [KIND_PROFILE]);
    assert!(
        kinds("fn trunk(p: Profile) -> TrunkLimits {\n    TrunkLimits::for_profile(p)\n}\n")
            .is_empty()
    );
    assert!(
        kinds("// Profile::Server\nlet s = \"Profile::Server\";\nlet q = Profile::ServerLike;\n")
            .is_empty()
    );
    assert!(
        kinds("pub enum Profile {\n    Server,\n}\nconst A: [Profile; 1] = [Profile::Server];\n")
            .is_empty()
    );
    assert!(
        kinds("#[cfg(test)]\nmod tests {\n    fn f() { let p = Profile::Device; }\n}\n").is_empty()
    );
    let cli = Crate {
        name: "synthetic",
        app_paths: &[],
        allow: &[],
    };
    let files = vec![(
        "src/cli.rs".to_string(),
        "const PROFILE: Profile = Profile::Headend;\n".to_string(),
    )];
    assert!(
        problems_in(&cli, &files).is_empty(),
        "the CLI module is application code"
    );
}

#[test]
fn detector_structs_without_presets() {
    let files = vec![(
        "src/a.rs".to_string(),
        "pub struct ALimits {\n    pub a: usize,\n}\nimpl ALimits {\n    pub fn for_profile(p: Profile) -> Self { todo() }\n}\npub struct BLimits {\n    pub b: usize,\n}\nimpl BLimits {\n    pub fn new() -> Self { todo() }\n}\npub struct Stats {\n    pub c: usize,\n}\n".to_string(),
    )];
    assert_eq!(structs_without_presets(&files), ["BLimits"]);
    let hidden = vec![(
        "src/b.rs".to_string(),
        "struct S {\n    #[cfg(test)]\n    moved: usize,\n}\n\npub struct CLimits {\n    pub c: usize,\n}\n".to_string(),
    )];
    assert_eq!(
        structs_without_presets(&hidden),
        ["CLimits"],
        "a test-only last field must not hide the next struct"
    );
}

#[test]
fn table_covers_every_workspace_member() {
    let names: Vec<&str> = crate::no_library_limits_data::TABLE
        .iter()
        .map(|c| c.name)
        .collect();
    let exempt: Vec<&str> = crate::no_library_limits_data::EXEMPT
        .iter()
        .map(|(n, _)| *n)
        .collect();
    crate::common::assert_table_covers_members("no_library_limits", &names, &exempt);
}

#[test]
fn exempt_and_allow_entries_are_reasoned() {
    for (name, reason) in crate::no_library_limits_data::EXEMPT {
        assert!(reason.len() > 20, "{name}: exempt reason too thin");
    }
    for c in crate::no_library_limits_data::TABLE {
        for (path, line, reason) in c.allow {
            assert!(
                reason.len() > 20 && !line.is_empty(),
                "{}: {path}: allowlist entry needs a pinned line and a reason",
                c.name
            );
        }
        for (path, reason) in c.app_paths {
            assert!(
                reason.len() > 20,
                "{}: {path}: app path needs a reason",
                c.name
            );
        }
    }
}

fn kinds(src: &str) -> Vec<&'static str> {
    detect(src).into_iter().map(|h| h.kind).collect()
}

#[test]
fn detector_non_exhaustive_value_structs() {
    assert_eq!(
        kinds("#[derive(Clone)]\npub struct PsDemuxLimits {\n    pub a: usize,\n}\n"),
        [KIND_NON_EXHAUSTIVE]
    );
    assert_eq!(
        kinds("/// docs\npub struct SessionTimings {\n    pub a: u32,\n}\n"),
        [KIND_NON_EXHAUSTIVE]
    );
    assert!(
        kinds(
            "#[derive(Clone)]\n#[non_exhaustive]\npub struct PsDemuxLimits {\n    pub a: usize,\n}\n"
        )
        .is_empty()
    );
    assert!(
        kinds("pub struct PsDemuxLimits {\n    a: usize,\n}\n").is_empty(),
        "private fields cannot be built as a literal"
    );
    assert!(kinds("pub struct IngestConfig {\n    pub a: usize,\n}\n").is_empty());
    assert!(
        kinds("pub enum DemuxLimits {\n    A,\n}\n").is_empty(),
        "only a struct is a value struct"
    );
}

#[test]
fn detector_default_limits_type() {
    assert_eq!(
        kinds("impl Default for ChunkLimits {\n    fn default() -> Self { Self { a: x } }\n}\n"),
        [KIND_DEFAULT]
    );
    assert_eq!(
        kinds(
            "#[derive(Clone, Default)]\n#[non_exhaustive]\npub struct PsLimits {\n    pub a: usize,\n}\n"
        ),
        [KIND_DEFAULT]
    );
    assert!(
        kinds("#[derive(Clone, Default)]\npub struct Stats {\n    pub a: usize,\n}\n").is_empty()
    );
    assert!(
        kinds("impl Default for Stats {\n    fn default() -> Self { Self { a: 0 } }\n}\n")
            .is_empty()
    );
}

#[test]
fn detector_default_config_with_a_number() {
    assert_eq!(
        kinds(
            "impl Default for LinkConfig {\n    fn default() -> Self {\n        Self { mtu: 1500 }\n    }\n}\n"
        ),
        [KIND_DEFAULT]
    );
    assert_eq!(
        kinds(
            "impl Default for LinkConfig {\n    fn default() -> Self {\n        Self { wait: Duration::from_secs(0) }\n    }\n}\n"
        ),
        [KIND_DEFAULT]
    );
    assert!(kinds("impl Default for LinkConfig {\n    fn default() -> Self {\n        Self { on: false, first: 1, none: 0 }\n    }\n}\n").is_empty());
}

#[test]
fn detector_limit_named_const_needs_a_citation() {
    assert_eq!(kinds("pub const MAX_QUEUE: usize = 64;\n"), [KIND_CONST]);
    assert_eq!(
        kinds("/// the default\npub const DEFAULT_WAIT: u64 = 5;\n"),
        [KIND_CONST]
    );
    assert_eq!(kinds("const POLL_INTERVAL: u32 = 5;\n"), [KIND_CONST]);
    assert_eq!(kinds("const CATCH_UP_MAX_SECS: u64 = 3;\n"), [KIND_CONST]);
    assert_eq!(kinds("const DRIFT_MAX_US: i64 = 5_000;\n"), [KIND_CONST]);
    assert!(kinds("const ORBITAL_POSITION_MAX_DEG: f64 = 6_553.5;\n").is_empty());
    assert!(kinds("/// RFC 3550 §6.2: five seconds.\nconst RTCP_MAX_SECS: u64 = 5;\n").is_empty());
    assert!(
        kinds("/// RFC 6265 §6.1: at least 50 cookies.\npub const MAX_COOKIES: usize = 50;\n")
            .is_empty()
    );
    assert!(
        kinds("/// See `private/specs-verified/x/y.md`.\nconst MAX_SECTION: usize = 4096;\n")
            .is_empty()
    );
    assert!(kinds("pub const MAX_NAME: &str = \"max\";\n").is_empty());
    assert!(kinds("pub const WINDOW: usize = 64;\n").is_empty());
    assert!(
        kinds("const FLAGS_MAX: u32 = 0x00FF_FFFF;\nconst ID_MAX: u64 = (1 << 6) - 1;\n")
            .is_empty()
    );
    assert!(kinds("const MAX_MONTH: u8 = 12;\nconst GUARD_INTERVAL_SHIFT: u32 = 5;\n").is_empty());
    assert!(kinds("const MAX_BODY_LEN: usize = u8::MAX as usize;\n").is_empty());
    assert!(kinds("const DEFAULT_TRACK: u32 = 0;\nconst DEFAULT_ON: bool = true;\n").is_empty());
    assert_eq!(kinds("const MAX_ROUTE: usize =\n    64;\n"), [KIND_CONST]);
}

#[test]
fn detector_max_sentinel_but_not_a_saturating_conversion() {
    assert_eq!(kinds("let cap = usize::MAX;\n"), [KIND_SENTINEL]);
    assert!(kinds("Err(BufferTooShort::new(usize::MAX, have, \"x\"))\n").is_empty());
    assert!(
        kinds("Err(BufferTooShort::new(\n    usize::MAX,\n    have,\n    \"x\",\n))\n").is_empty()
    );
    assert_eq!(
        kinds("Err(BufferTooShort::new(need, usize::MAX, \"x\"))\n"),
        [KIND_SENTINEL]
    );
    assert_eq!(kinds("let cap = NonZeroU32::MAX;\n"), [KIND_SENTINEL]);
    assert_eq!(kinds("let cap = NonZeroUsize::MAX;\n"), [KIND_SENTINEL]);
    assert_eq!(kinds("f(u64::MAX);\n"), [KIND_SENTINEL]);
    assert!(kinds("let n = u32::try_from(len).unwrap_or(u32::MAX);\n").is_empty());
    assert!(kinds("let n = u32::try_from(len)\n    .ok()\n    .unwrap_or(u32::MAX);\n").is_empty());
    assert!(kinds("Err(E::Short { need: usize::MAX, have })\n").is_empty());
    assert!(kinds("self.data.notify(usize::MAX);\n").is_empty());
    assert!(kinds("let m = i64::MAX;\n").is_empty());
    assert!(kinds("let wide = u64::from(u32::MAX);\nlet big = n > u32::MAX as u64;\n").is_empty());
    assert_eq!(kinds("Limits { samples: usize::MAX }\n"), [KIND_SENTINEL]);
    assert_eq!(kinds("let n = r.unwrap_or(u64::MAX);\n"), [KIND_SENTINEL]);
}

#[test]
fn detector_optional_limit_field() {
    assert_eq!(
        kinds("pub struct C {\n    pub max_loops: Option<u32>,\n}\n"),
        [KIND_OPTION]
    );
    assert_eq!(
        kinds("pub struct C {\n    /// None is unlimited.\n    pub window: Option<u32>,\n}\n"),
        [KIND_OPTION]
    );
    assert!(
        kinds("pub struct C {\n    pub name: Option<String>,\n    pub window: u32,\n}\n")
            .is_empty()
    );
    assert!(kinds("fn f(max_loops: Option<u32>) {}\n").is_empty());
}

#[test]
fn detector_optional_limit_setter() {
    assert_eq!(
        kinds(
            "impl A {\n    pub fn with_max_resync_bytes(mut self, w: Option<NonZeroUsize>) -> Self {\n        self\n    }\n}\n"
        ),
        [KIND_OPTION]
    );
    assert_eq!(
        kinds(
            "impl A {\n    pub fn with_max_resync_bytes(\n        mut self,\n        w: Option<u64>,\n    ) -> Self {\n        self\n    }\n}\n"
        ),
        [KIND_OPTION]
    );
    assert!(
        kinds("impl A {\n    pub fn with_max_resync_bytes(mut self, w: NonZeroUsize) -> Self {\n        self\n    }\n}\n")
            .is_empty()
    );
    assert!(
        kinds("impl A {\n    pub fn with_name(mut self, n: Option<String>) -> Self {\n        self\n    }\n}\n")
            .is_empty()
    );
}

#[test]
fn detector_literal_timing_outside_a_cited_const() {
    assert_eq!(kinds("let t = Duration::from_secs(5);\n"), [KIND_LITERAL]);
    assert_eq!(kinds("let n = x.unwrap_or(64);\n"), [KIND_LITERAL]);
    assert_eq!(
        kinds("let d = x.unwrap_or(Duration::from_millis(7));\n"),
        [KIND_LITERAL]
    );
    assert!(
        kinds(
            "let t = Duration::from_secs(1);\nlet n = x.unwrap_or(0);\nlet m = x.unwrap_or(n);\n"
        )
        .is_empty()
    );
    assert!(kinds("/// RFC 2326 §12.37: default 60 s.\nconst SESSION: Duration = Duration::from_secs(60);\n").is_empty());
    assert_eq!(
        kinds("/// Our choice.\nconst SESSION: Duration = Duration::from_secs(60);\n"),
        [KIND_LITERAL]
    );
    assert!(kinds("#[cfg(any(test, feature = \"test-support\"))]\npub mod support {\n    pub const MAX_RING: usize = 64;\n}\n").is_empty());
    assert!(kinds("#[cfg(test)]\nmod tests {\n    fn f() { let t = Duration::from_secs(5); let c = usize::MAX; }\n}\n").is_empty());
    assert!(
        kinds("// Duration::from_secs(5) usize::MAX\nlet s = \"Duration::from_secs(5)\";\n")
            .is_empty()
    );
}

#[test]
fn citation_recogniser() {
    assert!(cites_a_specification("see private/specs/x.pdf"));
    assert!(cites_a_specification("ETSI EN 300 468 table 5"));
    assert!(cites_a_specification("RFC 8216"));
    assert!(cites_a_specification("clause §4.3"));
    assert!(!cites_a_specification("RFC compliant and ISO-ish"));
    assert!(!cites_a_specification("a sensible default"));
}

#[test]
fn allowlist_pin_and_stale_entry_are_enforced() {
    let files = vec![(
        "src/x.rs".to_string(),
        "pub const MAX_QUEUE: usize = 64;\n".to_string(),
    )];
    let pinned = Crate {
        name: "synthetic",
        app_paths: &[],
        allow: &[(
            "src/x.rs",
            "pub const MAX_QUEUE: usize = 64;",
            "a reason that is long enough",
        )],
    };
    assert!(problems_in(&pinned, &files).is_empty());
    let stale = Crate {
        name: "synthetic",
        app_paths: &[],
        allow: &[(
            "src/x.rs",
            "pub const MAX_OTHER: usize = 64;",
            "a reason that is long enough",
        )],
    };
    assert_eq!(problems_in(&stale, &files).len(), 2);
    let app = Crate {
        name: "synthetic",
        app_paths: &[("src/x.rs", "application module inside a library")],
        allow: &[],
    };
    assert!(problems_in(&app, &files).is_empty());
}
