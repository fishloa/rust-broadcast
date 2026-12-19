//! Tripwire: an outside oracle tool is named through
//! `test_fixtures::process::tool` (which honours `RUST_BROADCAST_<TOOL>`),
//! never spawned by its bare name, and - issue #4874 - is only ever started
//! through the test-fixtures process helpers (`output_bounded`,
//! `spawn_group`, `spawn_tied_to_parent`), never by a raw `Command::spawn`,
//! `.status()`, `.output()` or `.wait()` on the tool's own `Command`.
//!
//! A raw spawn does not put the tool in its own process group and does not
//! arm the parent-death watchdog, so a test process that nextest SIGKILLs on
//! timeout leaves the tool (and any shell grandchild) running forever (101
//! orphans were seen on one machine).
//!
//! **This is a lexical tripwire, not a proof.** A tool reached through a
//! stored variable or a renamed helper evades it; code review is the real
//! control. A reasoned allowlist names the remaining exceptions, line-pinned
//! so it only shrinks.

/// The outside tools the rule covers.
const TOOLS: &[&str] = &["ffmpeg", "ffprobe", "mediamtx", "srt-live-transmit"];
/// The one file allowed to spawn the tools directly.
const RESOLVER: &str = "test-fixtures/src/process/mod.rs";
/// The helpers a tool's `Command` may be handed to.
const WRAPPERS: &[&str] = &["output_bounded(", "spawn_group(", "spawn_tied_to_parent("];

/// `(file, exact trimmed line, reason)` for exceptions that only shrink.
const ALLOW: &[(&str, &str, &str)] = &[];

/// Lines after a `let var = Command::new(tool)` statement that are searched
/// for a spawn call on `var`.
const VARIABLE_USE_WINDOW: usize = 40;

/// The variable a `let [mut] <name> = Command::new(...)` statement binds,
/// when it is one.
fn bound_variable(statement: &str) -> Option<String> {
    let rest = statement.strip_prefix("let ")?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("mut ").unwrap_or(rest);
    let name: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() { None } else { Some(name) }
}

/// The end of the call expression (or statement) that starts at `from`:
/// the first `;` at bracket depth zero.
fn statement_end(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            b';' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// Offsets of `Command::new(` in `text` (`Command::new`, `process::Command::new`).
fn command_news(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let needle = "Command::new(";
    let mut at = 0;
    while let Some(found) = text[at..].find(needle) {
        let pos = at + found;
        let before = text[..pos].trim_end();
        // `XCommand::new` is not `Command::new`; `std::process::Command::new` is.
        if before
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
        {
            out.push(pos);
        }
        at = pos + needle.len();
    }
    out
}

/// `text` with `//` line comments and `/* */` block comments removed (string
/// literals kept as they are), so a comment that mentions a spawn is not one.
fn without_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            out.push('"');
            i += 1;
            while i < bytes.len() {
                let c = bytes[i] as char;
                out.push(c);
                i += 1;
                if c == '\\' && i < bytes.len() {
                    out.push(bytes[i] as char);
                    i += 1;
                } else if c == '"' {
                    break;
                }
            }
        } else if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i += 2;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

/// Report direct spawns in `text` (one file's contents): every `Command::new`
/// whose statement names one of [`TOOLS`] and calls `.spawn(`, `.status(`,
/// `.output(` or `.wait(` on it, outside a wrapper call.
fn violations(rel: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    // Code only: a comment mentioning `Command::new(...)` is not a spawn.
    let code = without_comments(text);
    for start in command_news(&code) {
        let end = statement_end(&code, start);
        let statement = &code[start..end];
        let names_tool = TOOLS.iter().any(|tool| {
            statement.contains(&format!("tool(\"{tool}\")"))
                || statement.contains(&format!("tool_path(\"{tool}\")"))
                || statement.contains(&format!("\"{tool}\""))
        });
        if !names_tool {
            continue;
        }
        let spawns = [".spawn(", ".status(", ".output(", ".wait("]
            .iter()
            .any(|call| statement.contains(call));
        let bound_var = bound_variable(statement);
        let spawns_later = bound_var.as_deref().is_some_and(|var| {
            // A command built on one statement and spawned on a later one
            // (`let mut cmd = ...; cmd.args(...).status()`): look at the
            // next few statements of the same function.
            let after = &code[end..];
            let window: String = after
                .split('\n')
                .take(VARIABLE_USE_WINDOW)
                .collect::<Vec<_>>()
                .join("\n");
            let call = format!("{var}.");
            window.contains(&format!("{call}spawn("))
                || window.contains(&format!("{call}status("))
                || window.contains(&format!("{call}output("))
                || window.contains(&format!("{call}wait("))
                || window.contains(&format!("{call}try_wait("))
        });
        if !spawns && !spawns_later {
            continue;
        }
        // Wrapped: the statement hands the command to a helper.
        let before = &code[..start];
        let wrapped = WRAPPERS.iter().any(|wrapper| {
            let Some(at) = before.rfind(wrapper) else {
                return false;
            };
            // The Command sits inside the wrapper's still-open parentheses:
            // no unmatched `)` between the wrapper's `(` and the Command.
            let between = &code[at + wrapper.len()..start];
            let mut depth = 1i32;
            for c in between.chars() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            return false;
                        }
                    }
                    _ => {}
                }
            }
            depth > 0
        });
        if wrapped {
            continue;
        }
        let line_no = code[..start].matches('\n').count() + 1;
        let trimmed = text
            .lines()
            .nth(line_no.saturating_sub(1))
            .unwrap_or_default()
            .trim()
            .to_string();
        if ALLOW
            .iter()
            .any(|(f, line, _)| *f == rel && *line == trimmed)
        {
            continue;
        }
        out.push(format!("{rel}:{line_no}: {trimmed}"));
    }
    out
}

/// Every `.rs` of the workspace's members, as `(relative path, contents)`.
fn member_files() -> Vec<(String, String)> {
    let root = workspace_guards::workspace_root();
    let mut files = Vec::new();
    for member in workspace_guards::workspace_members() {
        for path in workspace_guards::rs_files(&workspace_guards::crate_dir(&member)) {
            let rel = path
                .strip_prefix(&root)
                .expect("under workspace root")
                .to_string_lossy()
                .replace('\\', "/");
            if rel == RESOLVER {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read source");
            files.push((rel, text));
        }
    }
    files
}

#[test]
fn no_direct_oracle_tool_command_outside_the_resolver() {
    let needles: Vec<String> = TOOLS
        .iter()
        .map(|tool| format!("Command::new(\"{tool}\")"))
        .collect();
    let mut bad = Vec::new();
    for (rel, text) in member_files() {
        if needles.iter().any(|needle| text.contains(needle)) {
            bad.push(rel);
        }
    }
    assert!(
        bad.is_empty(),
        "direct oracle Command::new(\"<tool>\") outside test_fixtures::process::tool: {}",
        bad.join(", ")
    );
}

#[test]
fn oracle_tools_are_spawned_only_through_the_process_helpers() {
    let mut bad: Vec<String> = Vec::new();
    for (rel, text) in member_files() {
        bad.extend(violations(&rel, &text));
    }
    assert!(
        bad.is_empty(),
        "oracle tools spawned without test_fixtures::process ({{output_bounded, spawn_group, \
         spawn_tied_to_parent}}), so a SIGKILLed test leaks them; migrate the spawn or add a \
         reasoned, line-pinned allowlist entry:\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_oracle_spawn_guard_bites() {
    let raw = "fn f() {\n    Command::new(test_fixtures::process::tool(\"ffmpeg\")).arg(\"-i\").status();\n}\n";
    assert_eq!(
        violations("x/tests/it/x.rs", raw).len(),
        1,
        "{:?}",
        violations("x/tests/it/x.rs", raw)
    );
    let wrapped = "fn f() {\n    let out = output_bounded(Command::new(tool(\"ffprobe\")), D).expect(\"run\");\n}\n";
    assert!(violations("x/tests/it/x.rs", wrapped).is_empty());
    let comment = "// Command::new(tool(\"ffmpeg\")).status();\nfn f() {}\n";
    assert!(violations("x/tests/it/x.rs", comment).is_empty());
    let other = "fn f() {\n    Command::new(\"rustc\").status();\n}\n";
    assert!(violations("x/tests/it/x.rs", other).is_empty());
}
