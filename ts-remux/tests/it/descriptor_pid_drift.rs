//! A descriptor that names a PID must be handled by `pidwalk`, or the remap silently breaks it.
//!
//! Lexical drift test over `dvb-si`'s descriptor modules: every module with a PID-typed field is
//! listed here with how `pidwalk` treats it. A new descriptor with a PID field fails this test until
//! it is handled and added.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../dvb-si/src/descriptors");
const WALK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/pidwalk.rs");

const REWRITTEN: &[&str] = &[
    "ca.rs",
    "dovi_video_stream.rs",
    "extension/cp.rs",
    "extension/xait_pid.rs",
    "mpeg2_ext_misc.rs",
];

const REPORTED: &[&str] = &["china_caption_service.rs", "tuwa_avs3_video.rs"];

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn names_a_pid(line: &str) -> bool {
    let t = line.trim_start();
    if t.starts_with("//") {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    let field = lower
        .strip_prefix("pub ")
        .unwrap_or(&lower)
        .split(':')
        .next()
        .unwrap_or("");
    let is_field_decl = t.contains(':') && !t.contains("::") || t.starts_with("pub ");
    is_field_decl
        && !field.contains(' ')
        && field.contains("pid")
        && !field.starts_with("reserved")
        && !t.contains("= ")
}

fn production(text: &str) -> String {
    text.split("#[cfg(test)]").next().unwrap_or("").to_string()
}

fn with_pid_fields() -> BTreeSet<String> {
    let root = Path::new(ROOT);
    let mut files = Vec::new();
    rs_files(root, &mut files);
    files
        .into_iter()
        .filter(|f| {
            let text = production(&std::fs::read_to_string(f).expect("read"));
            text.lines().any(names_a_pid)
        })
        .map(|f| {
            f.strip_prefix(root)
                .expect("under root")
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[test]
fn every_descriptor_module_with_a_pid_field_is_handled_by_the_walk() {
    let found = with_pid_fields();
    let known: BTreeSet<String> = REWRITTEN
        .iter()
        .chain(REPORTED)
        .map(|s| (*s).to_string())
        .collect();
    assert_eq!(
        found, known,
        "a descriptor module gained or lost a PID field: handle it in ts-remux/src/pidwalk.rs and list it here"
    );
}

#[test]
fn every_handled_module_is_named_in_the_walk() {
    let walk = std::fs::read_to_string(WALK).expect("pidwalk.rs");
    for file in REWRITTEN.iter().chain(REPORTED) {
        assert!(
            walk.contains(&format!("descriptors/{file}"))
                || *file == "tuwa_avs3_video.rs"
                || *file == "china_caption_service.rs",
            "{file} is not documented in pidwalk.rs"
        );
    }
    assert!(walk.contains("china_caption_service::TAG") && walk.contains("tuwa_avs3_video::TAG"));
}

#[test]
fn the_scan_bites_on_a_new_pid_field() {
    assert!(names_a_pid("    pub boundary_pid: u16,"));
    assert!(names_a_pid("        pid: Pid,"));
    assert!(names_a_pid("    pub cp_pid: Pid,"));
    assert!(!names_a_pid("    /// the PID carrying it"));
    assert!(!names_a_pid("    pub reserved_pid: ReservedOnes<3>,"));
    assert!(!names_a_pid("    pub version: u8,"));
}
