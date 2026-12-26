//! Guards the operator pages of `multimux` against the code they describe.
//!
//! Three things are compared with the program itself rather than read:
//!
//! - every JSON block in `multimux/docs/*.md`, `multimux/README.md` and
//!   `docs/guides/camera-to-browser.md` is read by the same loader
//!   `multimux --config <file>` uses, and must load and validate. A block
//!   whose fence says `json fragment` is checked as the routes[] entry, input
//!   or output object it is, inside a minimal route;
//! - every option the configuration accepts (`config::keys`, which the
//!   loader walks) is named in the table of the object it belongs to, and no
//!   table names a key the configuration does not accept;
//! - every metric name `src/prometheus.rs` defines is named on the production
//!   page, and no `multimux_` name there is unknown.
//!
//! The pages live in the repository, not in the package: the test reads
//! them beside `CARGO_MANIFEST_DIR`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use multimux::config::Config;

/// The operator pages, by file name stem.
const PAGES: &[&str] = &[
    "GETTING-STARTED",
    "CONFIGURATION",
    "INPUTS",
    "OUTPUTS",
    "SECURITY",
    "ADMIN-API",
    "RECORDING",
    "PRODUCTION",
    "STANDARDS",
];

fn docs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("docs")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn page_files() -> Vec<PathBuf> {
    PAGES
        .iter()
        .map(|stem| docs_dir().join(format!("{stem}.md")))
        .collect()
}

/// Every Markdown file that carries configuration examples for the program.
fn documents() -> Vec<PathBuf> {
    let mut files = page_files();
    files.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md"));
    files.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("docs")
            .join("guides")
            .join("camera-to-browser.md"),
    );
    files
}

struct Block {
    document: String,
    line: usize,
    info: String,
    body: String,
}

impl Block {
    fn place(&self) -> String {
        format!("{}:{}", self.document, self.line)
    }
}

/// Every fenced block of one file whose info string names `json`.
fn json_blocks(path: &Path) -> Vec<Block> {
    let text = read(path);
    let document = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut blocks = Vec::new();
    let mut open: Option<(usize, String, String)> = None;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if let Some((start, info, body)) = open.as_mut() {
            if trimmed.starts_with("```") {
                blocks.push(Block {
                    document: document.clone(),
                    line: *start,
                    info: info.clone(),
                    body: std::mem::take(body),
                });
                open = None;
            } else {
                body.push_str(line);
                body.push('\n');
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("```")
            && rest.split_whitespace().next() == Some("json")
        {
            open = Some((index + 1, rest.trim().to_string(), String::new()));
        }
    }
    assert!(open.is_none(), "{document}: a json fence is not closed");
    blocks
}

/// Load `json` as `multimux --config <file>` does.
fn load(json: &str) -> Result<Config, String> {
    let scratch = test_fixtures::process::scratch_dir("multimux-docs");
    let path = scratch.path().join("config.json");
    std::fs::write(&path, json).expect("write config");
    Config::from_json_file(&path).map_err(|e| e.to_string())
}

#[test]
fn every_json_block_in_the_documents_loads_as_a_configuration() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for block in documents().iter().flat_map(|p| json_blocks(p)) {
        let info = block.info.split_whitespace().collect::<Vec<_>>();
        if info
            .iter()
            .any(|word| matches!(*word, "fragment" | "response"))
        {
            continue;
        }
        assert_eq!(
            info.as_slice(),
            ["json"],
            "{}: a whole configuration block says only `json`",
            block.place()
        );
        checked += 1;
        if let Err(e) = load(&block.body) {
            failures.push(format!("{}: {e}", block.place()));
        }
    }
    assert!(checked > 0, "no configuration block found in the documents");
    assert!(
        failures.is_empty(),
        "{} configuration block(s) do not load:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

const FRAGMENT_ROUTE: &str =
    r#"{"name": "frag", "input": {"type": "file", "path": "fixtures/ts/h264-aac.ts"}}"#;

/// The route a fragment could mean: a route has `name` and `input`; an
/// object with `type` is an input and is placed as one; anything else is an
/// output entry and is placed in `outputs`.
fn fragment_route(value: &serde_json::Value) -> Result<serde_json::Value, ()> {
    let object = value.as_object().ok_or(())?;
    if object.contains_key("input") {
        return Ok(value.clone());
    }
    if object.contains_key("type") {
        let mut route: serde_json::Value = serde_json::from_str(FRAGMENT_ROUTE).map_err(|_| ())?;
        route["input"] = value.clone();
        return Ok(route);
    }
    Ok(serde_json::json!({
        "name": "frag",
        "input": {"type": "file", "path": "fixtures/ts/h264-aac.ts"},
        "outputs": [value],
    }))
}

#[test]
fn every_json_fragment_is_an_object_a_minimal_configuration_accepts() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for block in documents().iter().flat_map(|p| json_blocks(p)) {
        let info = block.info.split_whitespace().collect::<Vec<_>>();
        if !info.contains(&"fragment") {
            continue;
        }
        checked += 1;
        let value: serde_json::Value = match serde_json::from_str(&block.body) {
            Ok(value) => value,
            Err(e) => {
                failures.push(format!("{}: not JSON: {e}", block.place()));
                continue;
            }
        };
        let Ok(route) = fragment_route(&value) else {
            failures.push(format!("{}: not a route, input or output", block.place()));
            continue;
        };
        let config = serde_json::json!({ "bind": "127.0.0.1:18080", "routes": [route] });
        if let Err(e) = load(&config.to_string()) {
            failures.push(format!("{}: {e}", block.place()));
        }
    }
    assert!(checked > 0, "no json fragment found in the documents");
    assert!(
        failures.is_empty(),
        "{} fragment(s) do not load:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// One option of the configuration, as `config::keys::dump` writes it:
/// owner, key, the input type or auth scheme it is for (`-` for any), shape,
/// details, place.
type OptionRow = (String, String, String, String, String, String);

fn options() -> Vec<OptionRow> {
    multimux::pages::keys()
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 6, "a key table line: {line}");
            (
                fields[0].to_string(),
                fields[1].to_string(),
                fields[2].to_string(),
                fields[3].to_string(),
                fields[4].to_string(),
                fields[5].to_string(),
            )
        })
        .collect()
}

/// One row of a Markdown table with a column headed `Key`: the heading of its
/// section, and the key it names.
struct Row {
    page: String,
    heading: String,
    key: String,
}

fn backticked(cell: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = cell;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else { break };
        out.push(after[..end].to_string());
        rest = &after[end + 1..];
    }
    out
}

/// The keys the pages' tables name, each with the heading it is tabled under.
fn keyed_tables() -> Vec<Row> {
    let mut rows = Vec::new();
    for path in page_files() {
        let text = read(&path);
        let page = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut heading = String::new();
        let mut in_table = false;
        let mut key_column = None;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                heading = trimmed.trim_start_matches('#').trim().to_string();
                in_table = false;
                continue;
            }
            if !trimmed.starts_with('|') {
                in_table = false;
                continue;
            }
            let cells: Vec<&str> = trimmed
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim())
                .collect();
            if !in_table {
                in_table = true;
                key_column = cells
                    .iter()
                    .position(|c| c.trim_matches('*').eq_ignore_ascii_case("key"));
                continue;
            }
            if cells
                .iter()
                .all(|c| c.chars().all(|ch| ch == '-' || ch == ':'))
            {
                continue;
            }
            let Some(column) = key_column else { continue };
            let Some(cell) = cells.get(column) else {
                continue;
            };
            for key in backticked(cell) {
                rows.push(Row {
                    page: page.clone(),
                    heading: heading.clone(),
                    key,
                });
            }
        }
    }
    rows
}

/// Whether a heading is `name`, or starts with it as a word.
fn names(heading: &str, name: &str) -> bool {
    let heading = heading.trim().trim_matches('`');
    heading == name
        || heading
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with([':', ' ', '(', '`']))
}

/// The page and the headings under which the table of each owner object
/// stands. A key of a route also appears under the sections of the route's
/// own nested objects (`damage_policy`, `audio_profiles`, ...).
fn in_owner(row: &Row, owner: &str) -> bool {
    match owner {
        "config" => row.page == "CONFIGURATION" && names(&row.heading, "Server"),
        "route" => {
            row.page == "CONFIGURATION"
                && !matches!(
                    row.heading.trim_matches('`'),
                    "Server" | "admin" | "output_auth"
                )
        }
        "route-key" => {
            row.page == "CONFIGURATION"
                && (names(&row.heading, "Route")
                    || backticked(&row.heading).iter().any(|name| {
                        matches!(
                            name.as_str(),
                            "audio_renditions"
                                | "audio_rendition_sources"
                                | "audio_profiles"
                                | "audio_profiles[].track"
                                | "closed_caption_overrides"
                        )
                    }))
        }
        "input" => row.page == "INPUTS",
        "output" => row.page == "OUTPUTS",
        "auth" => row.page == "ADMIN-API" || row.heading.trim_matches('`') == "admin",
        "auth-key" => row.heading.trim_matches('`') == "output_auth",
        "dvr" => row.page == "RECORDING",
        _ => false,
    }
}

#[test]
fn every_option_of_the_configuration_is_in_the_table_of_its_object() {
    let rows = keyed_tables();
    let mut problems = Vec::new();
    for (owner, key, variant, shape, details, place) in options() {
        if shape == "tag" || shape == "choice" {
            continue;
        }
        let found = match owner.as_str() {
            "input" => {
                let in_table = rows
                    .iter()
                    .any(|row| row.key == key && in_owner(row, "input"));
                let typed = variant == "-"
                    || variant.split(',').all(|kind| {
                        rows.iter().any(|row| {
                            row.key == key && backticked(&row.heading).iter().any(|k| k == kind)
                        })
                    });
                in_table && typed
            }
            other => rows
                .iter()
                .any(|row| row.key == key && in_owner(row, other)),
        };
        if !found {
            problems.push(format!(
                "`{key}` of {owner} ({place}, variant {variant}, shape {shape} {details}) is not in the table of its object"
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_option_tables_name_no_key_the_configuration_does_not_have() {
    let rows = keyed_tables();
    let options = options();
    let known: BTreeSet<&str> = options.iter().map(|(_, key, ..)| key.as_str()).collect();
    // `type` and `scheme` pick the form of an object and are in the key table
    // as the tag of its variants, not as keys themselves.
    let tags = ["type", "scheme"];
    let mut unknown = Vec::new();
    for row in &rows {
        if !known.contains(row.key.as_str()) && !tags.contains(&row.key.as_str()) {
            unknown.push(format!("`{}` under `{}`", row.key, row.heading));
        }
    }
    assert!(
        unknown.is_empty(),
        "names no option of the configuration has: {}",
        unknown.join(", ")
    );
}

#[test]
fn every_metric_the_code_defines_is_on_the_metrics_page() {
    let page = read(&docs_dir().join("PRODUCTION.md"));
    let defined: BTreeSet<String> = multimux::pages::metrics().into_iter().collect();
    assert!(!defined.is_empty(), "no metric was read from prometheus.rs");
    let named: BTreeSet<String> = page
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| word.starts_with("multimux_"))
        .map(str::to_string)
        .collect();
    let missing: Vec<&String> = defined.difference(&named).collect();
    let extra: Vec<&String> = named.difference(&defined).collect();
    assert!(
        missing.is_empty(),
        "metrics the code defines that PRODUCTION.md does not name: {missing:?}"
    );
    assert!(
        extra.is_empty(),
        "multimux_ names on PRODUCTION.md that the code does not define: {extra:?}"
    );
}

#[test]
fn a_broken_example_is_caught() {
    let good = r#"{ "bind": "127.0.0.1:18080", "routes": [
        { "name": "slate", "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" } } ] }"#;
    assert!(load(good).is_ok());
    let unknown = good.replace("\"routes\"", "\"route\"");
    let error = load(&unknown).unwrap_err();
    assert!(error.contains("route"), "{error}");
    let invalid = good.replace("\"type\": \"file\"", "\"type\": \"rtmp\"");
    assert!(
        load(&invalid).is_err(),
        "a listener without a listen address is refused"
    );
}
