//! Guard: the engine verbs of the contract in `docs/ENGINES.md` (#5315).
//!
//! `docs/API-CONVENTIONS.md` ("Engine verbs") names one vocabulary across the engines of the
//! workspace: a deadline is `next_deadline` / `on_deadline`, and a closed connection is
//! `on_closed`. The contract then says that a timer and a closed connection cannot be refused:
//! `on_deadline` and `on_closed` return nothing (`docs/ENGINES.md` rule 3), and a `Result` they do
//! return is about a caller's mistake only (an unknown connection id).
//!
//! Scans the runtime crates (the ones the API-CONVENTIONS list names) outside `#[cfg(test)]` items
//! and fails on:
//!
//! - a `pub fn` named `handle_timeout`, `poll_timeout`, `next_wake` or `next_timeout` (the older
//!   names for the same two verbs); and
//! - a `pub fn on_deadline` or `pub fn on_closed` that returns anything but `()`, in
//!   `rtsp-runtime/src/v2` (the engines on the contract) and in the older engines that have yet to
//!   move to it.
//!
//! **This is a lexical tripwire, not a proof.** A renamed function, a type alias or a macro can
//! evade it; code review is the real control. Every `ALLOW` entry is line-pinned, cites #5315 and
//! states why the hit is not a violation of the rule; a stale entry (no longer matching) fails.

use workspace_guards::src_files;

/// The crates `docs/API-CONVENTIONS.md` ("Engine verbs") names, and `broadcast-client`, the
/// engine surface a host drives.
pub const RUNTIMES: &[&str] = &[
    "broadcast-client",
    "dash-runtime",
    "hls-runtime",
    "rtmp-runtime",
    "rtsp-runtime",
    "smooth-runtime",
    "srt-runtime",
    "webrtc-runtime",
];

/// The engines that implement the contract of `docs/ENGINES.md`. Their `on_deadline` and
/// `on_closed` return nothing; no allow-list.
pub const CONTRACT_PREFIX: &str = "src/v2/";

/// An older name for `on_deadline` / `next_deadline` (or a timeout query), banned everywhere.
pub const BANNED_NAMES: &[&str] = &[
    "handle_timeout",
    "poll_timeout",
    "next_wake",
    "next_timeout",
];

/// The two verbs that cannot be refused (rule 3 of `docs/ENGINES.md`).
pub const END_VERBS: &[&str] = &["on_deadline", "on_closed"];

/// `(crate, path suffix, line, needle, reason)` — reviewed, line-pinned exceptions. A hit is
/// `path suffix:line` of a `pub fn` named `needle`.
pub struct Allow {
    pub crate_name: &'static str,
    pub path: &'static str,
    pub line: usize,
    pub needle: &'static str,
    pub reason: &'static str,
}

/// A `pub fn <name>` in a line of code, with the name. `pub const fn` and `pub async fn` count.
fn public_fn(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let mut rest = trimmed.strip_prefix("pub ")?;
    loop {
        rest = rest.trim_start();
        let qualifier = ["const ", "async ", "unsafe "]
            .into_iter()
            .find_map(|word| rest.strip_prefix(word));
        match qualifier {
            Some(after) => rest = after,
            None => break,
        }
    }
    let rest = rest.strip_prefix("fn ")?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// The return type of a `pub fn` that starts on `line` and continues on the lines after it, up
/// to the `{` of its body or the `;` of its declaration (whichever is first). `None` when there
/// is no `->`.
fn return_type(after_signature: &str, following: &[&str]) -> Option<String> {
    let mut text = after_signature.to_owned();
    for next in following {
        if text.contains('{') || text.contains(';') {
            break;
        }
        text.push(' ');
        text.push_str(next);
    }
    let arrow = text.find("->")?;
    let mut depth = 0usize;
    let mut out = String::new();
    for c in text[arrow + 2..].chars() {
        match c {
            '(' | '[' | '<' => depth += 1,
            ')' | ']' | '>' if depth > 0 => depth -= 1,
            '{' | ';' if depth == 0 => break,
            _ => {}
        }
        out.push(c);
    }
    Some(out.trim().to_owned())
}

/// The text of `line` after the name of its `pub fn`.
fn after_fn_name(line: &str) -> &str {
    let Some(open) = line.find('(') else {
        return "";
    };
    // Skip the parameter list: up to its matching `)`.
    let mut depth = 0usize;
    for (i, c) in line[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &line[open + i + 1..];
                }
            }
            _ => {}
        }
    }
    &line[open..]
}

/// What one `pub fn` of a scanned file is, for the tests: `(path, line, name)`.
fn public_fns(files: &[(String, String)]) -> Vec<(String, usize, String)> {
    let mut out = Vec::new();
    for (path, text) in files {
        let source = workspace_guards::scan::non_test_source(text);
        let lines: Vec<&str> = source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if let Some(name) = public_fn(line) {
                out.push((path.clone(), index + 1, name));
            }
        }
    }
    out
}

fn problems_in(allow: &[Allow], crates: &[&str]) -> Vec<String> {
    let mut hits = Vec::new();
    let mut used = vec![false; allow.len()];
    for crate_name in crates {
        let files = src_files(crate_name);
        assert!(
            !files.is_empty(),
            "{crate_name}: no source files under src/"
        );
        for (path, text) in &files {
            let source = workspace_guards::scan::non_test_source(text);
            let lines: Vec<&str> = source.lines().collect();
            for (index, line) in lines.iter().enumerate() {
                let Some(name) = public_fn(line) else {
                    continue;
                };
                let number = index + 1;
                let is_banned = BANNED_NAMES.contains(&name.as_str());
                let is_contract_end =
                    CONTRACT_PREFIX.starts_with("src/") && path.starts_with(CONTRACT_PREFIX);
                let is_end = is_contract_end && END_VERBS.contains(&name.as_str());
                let is_old_end = !is_contract_end && END_VERBS.contains(&name.as_str());
                if !is_banned && !is_end && !is_old_end {
                    continue;
                }
                if let Some(i) = allow.iter().position(|a| {
                    a.crate_name == *crate_name
                        && path.ends_with(a.path)
                        && a.line == number
                        && a.needle == name
                }) {
                    used[i] = true;
                    continue;
                }
                if is_banned {
                    hits.push(format!(
                        "{crate_name}: {path}:{number}: `{name}` is an older name for the engine verbs: use `next_deadline` / `on_deadline` (docs/API-CONVENTIONS.md, #5315): {}",
                        line.trim()
                    ));
                    continue;
                }
                let Some(returned) = return_type(after_fn_name(line), &lines[index + 1..]) else {
                    continue;
                };
                if returned.is_empty() || returned == "()" {
                    continue;
                }
                if is_end {
                    hits.push(format!(
                        "{crate_name}: {path}:{number}: `{name}` returns `{returned}`: a timer or a closed connection cannot be refused (docs/ENGINES.md rule 3, #5315). Return nothing, or a `Result` about an unknown connections id only: {}",
                        line.trim()
                    ));
                    continue;
                }
                hits.push(format!(
                    "{crate_name}: {path}:{number}: `{name}` returns `{returned}`: the older engines keep it, allow-listed in engine_verbs_data.rs until they move to the contract (#5315): {}",
                    line.trim()
                ));
            }
        }
    }
    for (index, entry) in allow.iter().enumerate() {
        if !used[index] {
            hits.push(format!(
                "stale ALLOW entry: ({}, {}:{} {}) for: {}",
                entry.crate_name, entry.path, entry.line, entry.needle, entry.reason
            ));
        }
    }
    hits
}

#[test]
fn runtime_verbs_are_named_and_return_as_the_contract_says() {
    let hits = problems_in(crate::engine_verbs_data::ALLOW, RUNTIMES);
    assert!(
        hits.is_empty(),
        "engine verb(s) off the contract (docs/ENGINES.md, #5315):\n{}\n\n\
         Keep the older engines as an ALLOW entry in engine_verbs_data.rs with a reason citing #5315; a new engine implements the contract.",
        hits.join("\n")
    );
}

#[test]
fn runtime_table_names_are_workspace_members() {
    crate::common::assert_names_are_members("engine_verbs", RUNTIMES);
    let crates: Vec<&str> = crate::engine_verbs_data::ALLOW
        .iter()
        .map(|a| a.crate_name)
        .collect();
    crate::common::assert_names_are_members("engine_verbs", &crates);
}

/// The scanner itself: a banned name is found, a `pub fn on_deadline` that returns `Result<(), X>`
/// in a contract engine is found, a plain `()` is not, and test code is skipped.
#[test]
fn scanner_catches_the_verb_shapes_and_skips_test_code() {
    let files = |source: &str| vec![("src/v2/engine.rs".to_owned(), source.to_owned())];
    let source = "impl Engine {\n    pub fn on_deadline(&mut self, now: Instant) -> Vec<Event> {}\n    pub fn on_closed(&mut self, now: Instant) {}\n    pub fn next_deadline(&self) -> Option<Instant> {}\n}\n";
    let found: Vec<String> = public_fns(&files(source))
        .into_iter()
        .map(|(_, _, name)| name)
        .collect();
    assert_eq!(found, ["on_deadline", "on_closed", "next_deadline"]);
    let lines: Vec<&str> = source.lines().collect();
    assert_eq!(
        return_type(after_fn_name(lines[1]), &lines[2..]).as_deref(),
        Some("Vec<Event>")
    );
    assert_eq!(
        return_type(after_fn_name(lines[2]), &lines[3..]),
        None,
        "no return type: returns nothing"
    );
    assert_eq!(
        return_type(after_fn_name(lines[3]), &lines[4..]).as_deref(),
        Some("Option<Instant>")
    );

    let banned = "impl Engine {\n    pub const fn poll_timeout(&self) -> Option<Instant> {}\n}\n";
    let names: Vec<String> = public_fns(&files(banned))
        .into_iter()
        .map(|(_, _, name)| name)
        .collect();
    assert!(names.contains(&"poll_timeout".to_owned()));

    let test_only = "#[cfg(test)]\nmod tests {\n    pub fn on_deadline(&mut self, now: Instant) -> u32 { 0 }\n}\n";
    assert!(public_fns(&files(test_only)).is_empty());
}
