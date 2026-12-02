//! Tripwire: an outside oracle tool is named through
//! `test_fixtures::process::tool` (which honours `RUST_BROADCAST_<TOOL>`), never
//! spawned by its bare name, so one machine can hold two builds of a tool and
//! say which test gets which (issue #4610).

const TOOLS: &[&str] = &["ffmpeg", "ffprobe", "mediamtx", "srt-live-transmit"];
const RESOLVER: &str = "test-fixtures/src/process/mod.rs";

#[test]
fn no_direct_oracle_tool_command_outside_the_resolver() {
    let needles: Vec<String> = TOOLS
        .iter()
        .map(|tool| format!("Command::new(\"{tool}\")"))
        .collect();
    let mut bad = Vec::new();
    for member in workspace_guards::workspace_members() {
        let root = workspace_guards::crate_dir(&member);
        for path in workspace_guards::rs_files(&root) {
            let rel = path
                .strip_prefix(workspace_guards::workspace_root())
                .expect("under workspace root")
                .to_string_lossy()
                .replace('\\', "/");
            if rel == RESOLVER {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read source");
            if needles.iter().any(|needle| text.contains(needle)) {
                bad.push(rel);
            }
        }
    }
    assert!(
        bad.is_empty(),
        "direct oracle Command::new(\"<tool>\") outside test_fixtures::process::tool: {}",
        bad.join(", ")
    );
}
