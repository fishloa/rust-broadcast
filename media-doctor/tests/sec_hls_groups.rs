use broadcast_core::Profile;
use test_harness::growth::assert_linear;

const REPORT_CAP: usize = 1000;

fn playlist(groups: usize) -> String {
    let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-INDEPENDENT-SEGMENTS\n");
    for index in 0..groups {
        text.push_str(&format!(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g{index}\",NAME=\"a\",LANGUAGE=\"en\",URI=\"a.m3u8\"\n"
        ));
    }
    text.push_str("#EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS=\"mp4a.40.2\",AUDIO=\"g0\"\nv.m3u8\n");
    text
}

#[test]
fn check_hls_playlist_groups_are_linear() {
    let limits = broadcast_hls::limits::Limits::for_profile(Profile::Server);
    assert_linear(
        "checking n rendition groups",
        250,
        playlist,
        |text| {
            let mut report = media_doctor::Report::with_cap(REPORT_CAP);
            media_doctor::check_hls_playlist(&text, &mut report, &limits);
            assert!(report.findings().is_empty(), "{:#?}", report.findings());
        },
    );
}

#[test]
fn check_hls_playlist_group_shapes_preserve_findings() {
    let text = concat!(
        "#EXTM3U\n",
        "#EXT-X-VERSION:6\n",
        "#EXT-X-INDEPENDENT-SEGMENTS\n",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g0\",NAME=\"a\",LANGUAGE=\"en\",URI=\"a.m3u8\"\n",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g1\",NAME=\"a\",LANGUAGE=\"en\",URI=\"a.m3u8\"\n",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g2\",NAME=\"a\",LANGUAGE=\"en\",URI=\"a.m3u8\"\n",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g2\",NAME=\"b\",LANGUAGE=\"en\",URI=\"b.m3u8\"\n",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g3\",NAME=\"a\",LANGUAGE=\"en\",URI=\"a.m3u8\"\n",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g3\",NAME=\"b\",LANGUAGE=\"en\",URI=\"b.m3u8\"\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS=\"mp4a.40.2\",AUDIO=\"g0\"\n",
        "v.m3u8\n",
    );
    let limits = broadcast_hls::limits::Limits::for_profile(Profile::Server);
    let mut report = media_doctor::Report::with_cap(1000);
    media_doctor::check_hls_playlist(text, &mut report, &limits);
    let differ = report
        .findings()
        .iter()
        .filter(|finding| finding.rule_id == "hls-media-group-members-differ")
        .count();
    assert_eq!(differ, 4, "{:#?}", report.findings());
}
