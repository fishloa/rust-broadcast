//! The spec numbers `broadcast-bitstream`, `mpeg-pes` and `mpeg-ts` own are
//! not declared again in this crate's sources.

use std::path::Path;

const REDECLARED: [&str; 8] = [
    "H264_NAL_",
    "HEVC_NAL_SPS",
    "HEVC_NAL_PPS",
    "STREAM_ID_PRIVATE_STREAM_1",
    "STREAM_ID_AUDIO_",
    "PES_START_CODE",
    "NULL_PID",
    "from_const(0x1FFF)",
];

fn rust_sources(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("source directory") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            rust_sources(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn no_owned_spec_number_is_declared_again() {
    let mut sources = Vec::new();
    rust_sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut sources,
    );
    assert!(!sources.is_empty());
    for path in sources {
        let text = std::fs::read_to_string(&path).expect("readable source");
        for needle in REDECLARED {
            assert!(
                !text.contains(needle),
                "{} declares {needle} again",
                path.display()
            );
        }
    }
}
