//! Source-level guard for the publish doc comments: the decoder-configuration
//! documentation describes `sequence_header`, not `color_info_message`.

const SOURCE: &str = include_str!("../../src/flv/publish.rs");

#[test]
fn the_sequence_header_doc_is_not_attached_to_color_info_message() {
    let doc = SOURCE
        .find("    /// This track's decoder-configuration tag body")
        .expect("the sequence-header documentation");
    let header = SOURCE
        .find("    fn sequence_header(")
        .expect("the sequence-header function");
    let between = &SOURCE[doc..header];
    assert!(
        !between.contains("fn color_info_message"),
        "the decoder-configuration doc must stay next to sequence_header"
    );
}
