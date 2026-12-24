//! `rtsp_types::Message::parse` has one call site outside tests, in the shared framer, so a
//! second reader of the byte stream cannot grow back beside it.

use workspace_guards::scan::non_test_source;
use workspace_guards::src_files;

#[test]
fn message_parse_is_called_in_exactly_one_place() {
    let mut sites = Vec::new();
    for (file, text) in src_files("rtsp-runtime") {
        for line in non_test_source(&text).lines() {
            let code = line.split("//").next().unwrap_or_default();
            if code.contains("Message::") && code.contains("::parse(") {
                sites.push(format!("{file}: {}", line.trim()));
            }
        }
    }
    assert_eq!(sites.len(), 1, "{sites:#?}");
    assert!(sites[0].starts_with("src/framer.rs"), "{sites:#?}");
}
