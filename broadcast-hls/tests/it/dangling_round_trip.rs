use broadcast_hls::{MediaPlaylist, ParseDiagnosticKind};

fn assert_round_trips(text: &str) {
    let limits = crate::support::limits();
    let first = MediaPlaylist::parse(text, &limits).expect("parse");
    let dangling = first
        .diagnostics
        .iter()
        .filter(|d| d.kind == ParseDiagnosticKind::DanglingSegmentTags)
        .count();
    assert!(dangling > 0, "the input must produce a dangling tag");
    let rendered = first.to_m3u8().unwrap();
    let second = MediaPlaylist::parse(&rendered, &limits).expect("re-parse");
    let kinds = |p: &MediaPlaylist| -> Vec<(ParseDiagnosticKind, String)> {
        p.diagnostics
            .iter()
            .map(|d| (d.kind, d.line.clone()))
            .collect()
    };
    assert_eq!(kinds(&second), kinds(&first), "{rendered}");
    assert_eq!(second.segments, first.segments);
    assert_eq!(second.to_m3u8().unwrap(), rendered);
}

#[test]
fn an_extinf_with_no_uri_before_the_next_extinf_round_trips() {
    assert_round_trips(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:10\n#EXTINF:9.009,\x08seg1.ts\n#EXTINF:3.003,\nseg2.ts\n#EXT-X-ENDLIST\n",
    );
}

#[test]
fn an_extinf_with_no_uri_at_the_end_round_trips() {
    assert_round_trips("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#E\n#EXTINF:1.0,");
}

#[test]
fn a_byterange_with_no_uri_round_trips() {
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-BYTERANGE:10@0\n#EXT-X-BYTERANGE:20@10\n#EXTINF:4,\ns.ts\n",
    );
}
