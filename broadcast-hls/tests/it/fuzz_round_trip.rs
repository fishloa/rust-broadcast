//! Inputs the `hls_playlist` fuzz target found where
//! `parse(render(parse(x))) != parse(x)`, each fed back verbatim.

use broadcast_hls::{CustomTagName, MediaPlaylist, ParseOptions};

pub fn assert_round_trips(text: &str) {
    let name = CustomTagName::new("EXT-X-RUSTBROADCAST-TIMING").expect("tag name");
    let options = ParseOptions::default().with_segment_scoped_tag(name);
    let limits = crate::support::limits();
    let first = MediaPlaylist::parse_with_options(text, &limits, &options).expect("parse");
    let Ok(rendered) = first.to_m3u8() else {
        return;
    };
    let second = MediaPlaylist::parse_with_options(&rendered, &limits, &options).expect("re-parse");
    assert_eq!(
        second.to_m3u8().expect("re-render"),
        rendered,
        "render(parse(render(x))) must equal render(x)"
    );
    let mut again = first.clone();
    let mut back = second;
    again.version = again.computed_version().unwrap_or(0);
    back.version = back.computed_version().unwrap_or(0);
    for diagnostic in again.diagnostics.iter_mut().chain(&mut back.diagnostics) {
        diagnostic.line_no = 0;
    }
    assert_eq!(back, again, "{rendered:?}");
}

#[test]
fn dangling_extinf_lines_keep_their_place_among_segment_scoped_tags() {
    assert_round_trips(
        "#EXTM3U\n#\n#EXT-X-TARGETDURATION:3\n#\n#EXTINF:9\n#EXTINF:9.90\n#EXT-X-RUSTBROADCAST-TIMING",
    );
}

#[test]
fn a_map_before_any_segment_or_part_is_dropped_by_both_parses() {
    assert_round_trips("#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-MAP:URI=,0\n#EXT-X-KEY:\n");
}

#[test]
fn part_inf_attributes_survive_without_a_part_target() {
    assert_round_trips("#EXTM3U\n#EXT-X-TARGETDURATION:0\n#EXT-X-PART-INF:T=");
}

#[test]
fn a_part_target_without_hold_back_parses_to_the_value_a_render_states() {
    assert_round_trips("#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PART-INF:PART-TARGET=05\n#a");
}

#[test]
fn unmodelled_attributes_keep_file_order_across_repeated_tags() {
    assert_round_trips(
        "#EXTM3U\n#5\n#EXT-X-TARGETDURATION:3\n\n#EXT-X-SERVER-CONTROL:CANE=-I8\n#EXT-X-SERVER-CONTROL:C=\"2\"",
    );
}

#[test]
fn a_repeated_server_control_states_each_unmodelled_attribute_once() {
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EX\n#EXT-X-SERVER-CONTROL:CN=Y,P)RT-HOLD-BACK=\n#EXT-X-SERVER-CONTROL:AD=Y,P)RT-HOLD-BACK=4ce",
    );
}

#[test]
fn a_repeated_preload_hint_states_each_unmodelled_attribute_once() {
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#El\"\n#EXT-X-PRELOAD-HINT:\u{1}\0\0\0\0\0\0\u{6}TYPE=E,URI=\"m27p4\"\n#EXT-X-PRELOAD-HINT:\u{1}\0\0\0\0\0\0\u{6}TYPE=PART,URI=\"\0\0\0\08\",LA1\n",
    );
}

#[test]
fn a_repeated_part_inf_states_each_unmodelled_attribute_once() {
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PART-INF:PART-TARGET=1,X=1\n#EXT-X-PART-INF:Y=2,X=3\n",
    );
}

#[test]
fn diagnostics_are_reported_in_wire_order() {
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#ET\n#EXTINF:2,\n#EXTINF:2,\n#EXT-X-PROGRAM-DATE-TIME:2240\np4",
    );
}

#[test]
fn two_dangling_lines_at_the_end_keep_their_wire_order() {
    assert_round_trips("#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXT-X-BYTERANGE:1\n#EXTINF:2,");
}

#[test]
fn dangling_lines_on_one_position_keep_the_order_they_had() {
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXTINF:2\n#EXT-X-BYTERANGE:5\n\n#EXT-X-BYTERANGE:6\n#S",
    );
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#2,\n#EXT-X-BYTERANGE:821\n#EXTINF:2\n#EXTINF:2,",
    );
}

#[test]
fn a_dangling_extinf_after_a_part_stays_after_the_part() {
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PART:DURATION=00,URI=E4\n#EXT-X-RUSTBROADCAST-TIMING:\n#EXTINF:2",
    );
    assert_round_trips(
        "#EXTM3U\n#EXS\n#EXT-X-TARGETDURATION:4\n#EXT-X-PART:DURATION=2,EN=YES,URI=\"70Z\"\n#EXT-X-RUSTBROADCAST-TIMING:Z\n#EXTINF:2\n",
    );
}

#[test]
fn an_absent_part_hold_back_parses_as_absent_and_a_low_one_is_raised() {
    let limits = crate::support::limits();
    let absent = MediaPlaylist::parse(
        "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES\n#EXT-X-PART-INF:PART-TARGET=0.5\n",
        &limits,
    )
    .expect("parse");
    assert_eq!(
        absent.low_latency.expect("low latency").part_hold_back,
        None
    );
    let low = MediaPlaylist::parse(
        "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-SERVER-CONTROL:PART-HOLD-BACK=1\n#EXT-X-PART-INF:PART-TARGET=2\n",
        &limits,
    )
    .expect("parse");
    let held = low.low_latency.expect("low latency").part_hold_back;
    assert_eq!(held.map(|h| h.get()), Some(6.0));
}

#[test]
fn diagnostics_of_a_bad_report_and_a_dangling_tag_round_trip_in_one_order() {
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:2,\n#EXT-X-PRELOAD-HINT:TYPE=PART\n",
    );
    assert_round_trips(
        "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:2,\n#EXT-X-RENDITION-REPORT:URI=\"x\",LAST-MSN=x\n",
    );
}

/// The `hls_playlist` fuzz target's artifact, verbatim: a broken rendition
/// report is kept in `extra_tags` and reported, while a dangling `#EXTINF`
/// stays with the open segment; rendering moves the kept report into the
/// header, so the two diagnostics' wire order swaps.
#[test]
fn the_hls_playlist_fuzz_artifact_round_trips() {
    let bytes: &[u8] = b"#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:4\n#EXT-X-ME271.mp4\n#EXT-X-PART:DURATION=2.00004,INDEPENDENT=YES,URI=\"filePart272.0.mp4DURATION=0.50001,URI=\"filePart272.1.mp4\"\n#EXTINF:2.50005,\x01\x00\x00\x00\x00\x00\x00\x00uence272.mp4\n#ON=2.00004,I\x01\x00\x00\x00\x00\x00\x00\x0fNDEPENDENT=Y\x00\x00\x00\x00\x00\x00\x00\x1ami\x05Roll274.0.mp4\"\n#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"midRoll274.1.mp4\"\n#EXT-X-RENDITION-REPORT:URI\x01-=\"/1M/LL-HLS.m3u8\",LAST-MSN=274,LAST-PART=1\n";
    let text = core::str::from_utf8(bytes).expect("artifact is UTF-8");
    assert_round_trips(text);
}

/// The `hls_playlist` fuzz target's artifact, verbatim: before one segment a
/// map, a key, then a second map that repeats the first. Only the last map
/// counts (RFC 8216bis §4.4.4.5), and the key stands before it, so the map
/// stays after the key and the earlier line is not written (#5294).
#[test]
fn a_map_key_map_artifact_round_trips() {
    let bytes: &[u8] = b"#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:3\n#EXT-X-EMEDI692440934523353036:00:04.00:SEQ=120,DTS=240000000000,DUR=200000/000,TIMESCALE=IMING00\n#EXT-X-DISCONTINUI\n#EXT-X-KEY:METHOD=AES-128,URI=\"https://example.com/a.key\"\n#EXT-X00,TIMESCALE=1000000000\n#EXT-X-MAP:URI=\"p4.m4s\",BYTERANGE=\"812@0\"\n#EXT-X-PROGRAM-DATE-TIME:1012-05-18T18:00:02.0-8,URI=\"https://example.com/a.key\"\n#EXT-X00,TIMESCALE=1000000000\n#EXT-X-MAP:URI=\"p4.m4s\",BYTERANGE=\"812@0\"\n#EXT-X-PROGRAM-DATE-TIME:1012.000Z\n#EXTINF:2,\n#EXT-X-BYTERANGE:48211@812\np4.m4s\n#EXT-X-DATERANGE:ID=\"mid\",CLASS=\"io.gith010=0000000\n#EXT2@0\"\n#EXT0X-PROGRAM-DATE-TIME:2024-05-18T222222222222222222222222222222222200,DUR=2000000000,TIMESCALE010=0000ASS=\"io.github.fishloa.rust-broadcast.programme\",START-DATE=\"2024-ERANGE=\"812@0\"\n#EXT-X-PROGRAM-DATE-TIME:1012-05-18T18:00:02.0-8,URI=\"https://example.com/a.key\"\n#EXT-X00,TIMESCALE=1000000000\n#EXT-X-MAP:URI=\"p4.m4s\",B:SEQ=121,DTS=242000000000,DUR=PEVE:NET\n#EXT-X-KEY:METHOD=AES-128,URI=\"https://example.com/a.key\"\n#EXT-X00,TIMESCALE=1000000000\n#EXT-X-MAP:URI=\"p4.m4s\",BYTERANGE=\"812@0\"\n#EXT-X-PROGRAM-DATE-TIME:1012-05-18T18:00:02.0-8,URI=\"https://example.com/a.key\"\n#EXT-X00,TIMESCALE=1000000000\n#EXT-X-MAP:URI=\"p4.m4s\",BYTERANGE=\"812@0\"\n#EXT-X-PROGRAM-DATE-TIME:1012-05-18T18:00:02.000Z\n#EXTINF:2,\n#EXT-X-BYTERANGE:48211@812\np4.m4s\n#EXT-X-DATERANGE:ID=\"mid\",CLASS=\"io.gith010=0000000\n#EXT2@0\"\n#EXT0X-PROGRAM-DATE-TIME:2024-05-18T22222222222222222222222222222\x01\x00\x00\x00\x00\x00\x00 2222200,DUR=200000000:02.000Z\n#EXTINF:2,\n#EXT-X-BYTERANOE:@8412iiiiiiiiiii\x0b\x00\x00\x00\x00\x00\x00\x00iiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiii1812\np4.m4s\n#EXT-X-RUSTBROADCAST-TIMING:SEQ=121,DTS=242000000000,DUR=2000000000,TIMESCALE=1000000000\n#EXT-X-DISCONTINUITY\n#EXT-X-PROGRAM-DATE-TIME:2024-05-18T18:001#0E";
    let text = core::str::from_utf8(bytes).expect("artifact is UTF-8");
    assert_round_trips(text);
}
