//! Guards the operator pages of `multimux` against the code they describe.
//!
//! Every JSON block in `multimux/docs/*.md`, `multimux/README.md` and
//! `docs/guides/camera-to-browser.md` is read by the same loader
//! `multimux --config <file>` uses, and must load and validate. A block whose
//! fence says `json fragment` is checked as the routes[] entry, input or
//! output object it is, inside a minimal route.
//!
//! The option tables of the pages against the key table are compared by the
//! unit test
//! `config::keys::tests::every_key_is_in_the_option_table_of_its_place_on_the_pages`,
//! beside the key table; the metric names on the production page by
//! `pages::tests::every_metric_of_the_code_is_on_the_production_page`.
//!
//! The pages live in the repository, not in the package: the test reads
//! them beside `CARGO_MANIFEST_DIR`.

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
