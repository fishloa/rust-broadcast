//! `PlaylistKind::of`, `PlaylistSignature` and `PlaylistLines`: what a text
//! declares about itself, read without parsing it (issue #4451).

use broadcast_hls::{PlaylistKind, PlaylistLines, PlaylistSignature};

const I_FRAME_ONLY_MASTER: &str =
    "#EXTM3U\n#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1,URI=\"iframes.m3u8\"\n";

#[test]
fn an_i_frame_stream_inf_alone_makes_a_multivariant_playlist() {
    assert_eq!(
        PlaylistKind::of(I_FRAME_ONLY_MASTER),
        PlaylistKind::Multivariant
    );
    assert_eq!(
        PlaylistSignature::of(I_FRAME_ONLY_MASTER),
        PlaylistSignature::Multivariant
    );
}

#[test]
fn the_signature_names_all_four_cases() {
    let media = "#EXTM3U\n#EXTINF:4.0,\ns.ts\n";
    let both = "#EXTM3U\n#EXTINF:4.0,\n#EXT-X-STREAM-INF:BANDWIDTH=1\n";
    let neither = "#EXTM3U\n#EXT-X-ENDLIST\n";
    assert_eq!(PlaylistSignature::of(media), PlaylistSignature::Media);
    assert_eq!(PlaylistSignature::of(both), PlaylistSignature::Both);
    assert_eq!(
        PlaylistSignature::of(neither),
        PlaylistSignature::Undetermined
    );
    assert_eq!(PlaylistSignature::of(""), PlaylistSignature::Undetermined);
    assert_eq!(PlaylistKind::of(both), PlaylistKind::Multivariant);
    assert_eq!(PlaylistKind::of(neither), PlaylistKind::Media);
}

#[test]
fn a_tag_must_carry_its_attribute_separator() {
    assert_eq!(
        PlaylistSignature::of("#EXTINFO\n#EXT-X-STREAM-INFO\n"),
        PlaylistSignature::Undetermined
    );
}

#[test]
fn the_lines_of_a_playlist_that_does_not_parse_are_still_read() {
    let text = "\n#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:3.5,title\n#EXTINF:oops,\n\
                #EXT-X-TARGETDURATION:six\n  #EXTINF:9\n";
    let lines = PlaylistLines::scan(text);
    assert!(lines.extm3u_first());
    assert!(lines.target_duration_declared());
    assert_eq!(lines.target_duration(), None);
    let extinf: Vec<(usize, Option<f64>)> = lines
        .extinf()
        .iter()
        .map(|line| (line.line_no(), line.duration()))
        .collect();
    assert_eq!(extinf, [(4, Some(3.5)), (5, None), (7, Some(9.0))]);
}

#[test]
fn the_last_target_duration_wins_and_a_text_without_one_declares_none() {
    let lines = PlaylistLines::scan("#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-TARGETDURATION:6\n");
    assert_eq!(lines.target_duration(), Some(6));
    let none = PlaylistLines::scan("#EXTM3U\n#EXTINF:4,\n");
    assert!(!none.target_duration_declared());
    assert_eq!(none.target_duration(), None);
}

#[test]
fn extm3u_must_be_the_first_non_empty_line() {
    assert!(!PlaylistLines::scan("#EXT-X-VERSION:3\n#EXTM3U\n").extm3u_first());
    assert!(!PlaylistLines::scan("").extm3u_first());
    assert!(PlaylistLines::scan("  \n#EXTM3U  \n").extm3u_first());
}
