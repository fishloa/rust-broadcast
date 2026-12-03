//! #4706: a tag the parser diagnoses and keeps out of the typed model rides
//! along verbatim, so `parse(render(parse(x))) == parse(x)` and the diagnostic
//! recurs on the re-parse.

use broadcast_hls::{MediaPlaylist, ParseOptions};

fn limits() -> broadcast_hls::limits::Limits {
    crate::support::limits()
}

fn assert_round_trips(input: &str) {
    let first = MediaPlaylist::parse(input, &limits()).expect("parses");
    let rendered = first.to_m3u8().expect("renders");
    let second = MediaPlaylist::parse(&rendered, &limits())
        .unwrap_or_else(|e| panic!("{e}\n---\n{rendered}"));
    let mut a = first.clone();
    let mut b = second.clone();
    for d in a.diagnostics.iter_mut().chain(b.diagnostics.iter_mut()) {
        d.line_no = 0;
    }
    a.version = a.computed_version().unwrap_or(0);
    b.version = b.computed_version().unwrap_or(0);
    assert_eq!(b, a, "input {input:?} rendered {rendered:?}");
    assert_eq!(
        second.to_m3u8().expect("re-render"),
        rendered,
        "input {input:?}"
    );
    let _ = ParseOptions::default();
}

#[test]
fn an_empty_program_date_time_round_trips_with_its_diagnostic() {
    let input = "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-PROGRAM-DATE-TIME:";
    assert_round_trips(input);
    let again = MediaPlaylist::parse(
        &MediaPlaylist::parse(input, &limits())
            .unwrap()
            .to_m3u8()
            .unwrap(),
        &limits(),
    )
    .unwrap();
    assert_eq!(again.diagnostics.len(), 1, "the diagnostic recurs");
}

#[test]
fn every_diagnose_and_continue_path_round_trips() {
    for input in [
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-PROGRAM-DATE-TIME:not-a-date\n#EXTINF:2.0,\ns.ts\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXTINF:2.0,\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-BYTERANGE:100@0\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXTINF:2.0,\n#EXTINF:3.0,\ns.ts\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-BYTERANGE:10@0\n#EXT-X-BYTERANGE:20@5\n#EXTINF:2.0,\ns.ts\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-DATERANGE:ID=\"a\",CLASS=\"x\"\n#EXTINF:2.0,\ns.ts\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=NO,PART-HOLD-BACK=3\n#EXT-X-PART-INF:PART-TARGET=1\n#EXT-X-PART:DURATION=1,URI=\"p.ts\"\n#EXT-X-PROGRAM-DATE-TIME:x\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXTINF:2,\n#EXTINF:2,\n#EXT-X-PROGRAM-DATE-TIME:x\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\n#EXT-X-BYTERANGE:2\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:1.0,\n",
    ] {
        assert_round_trips(input);
    }
}

#[test]
fn a_part_inf_without_part_target_keeps_its_unmodelled_attributes() {
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=3\n#EXT-X-PART-INF:X-A=1\n",
    );
}
