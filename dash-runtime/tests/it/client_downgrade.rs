//! An `https` MPD never makes the client fetch an `http` URL unless the caller opts in.

use broadcast_core::stage::Instant;
use dash_runtime::client::{Action, DashClient, DashClientConfig};
use url::Url;

const DOC: &str = "https://dash.test/live/manifest.mpd";
const PLAIN: &str = "http://plain.test/";
const AST_UNIX_S: u64 = 1_767_225_600;
const SECOND: u64 = 1_000_000;

fn mpd(kind: &str, extra_mpd: &str, base: &str, media: &str) -> String {
    let duration = if kind == "static" {
        "mediaPresentationDuration=\"PT6S\" "
    } else {
        ""
    };
    format!(
        "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"{kind}\" \
         profiles=\"urn:mpeg:dash:profile:isoff-live:2011\" availabilityStartTime=\"2026-01-01T00:00:00Z\" \
         publishTime=\"2026-01-01T00:01:00Z\" minimumUpdatePeriod=\"PT2S\" {duration}minBufferTime=\"PT2S\" timeShiftBufferDepth=\"PT30S\">{extra_mpd}<Period id=\"0\" start=\"PT0S\">{base}\
         <AdaptationSet mimeType=\"video/mp4\" contentType=\"video\">\
         <SegmentTemplate timescale=\"1000\" duration=\"2000\" startNumber=\"1\" \
         initialization=\"init.mp4\" media=\"{media}\"/>\
         <Representation id=\"V\" bandwidth=\"1000\" codecs=\"avc1.4d400d\" width=\"320\" height=\"240\"/>\
         </AdaptationSet></Period></MPD>"
    )
}

fn fetched(allow_downgrade: bool, text: &str) -> Vec<String> {
    let mut dash = test_harness::dash::dash_config();
    dash.allow_scheme_downgrade = allow_downgrade;
    let mut client = DashClient::new(DashClientConfig::new(
        Url::parse(DOC).expect("URL"),
        dash,
        (test_harness::dash::pull_limits())
            .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    ));
    let at = Instant::from_micros(0);
    let unix =
        jiff::Timestamp::from_microsecond(i64::try_from((AST_UNIX_S + 60) * SECOND).expect("fits"))
            .expect("timestamp");
    client.set_wall_clock(unix, at);
    assert!(matches!(client.poll(at), Some(Action::FetchMpd { .. })));
    client.on_mpd(text.as_bytes(), at).expect("mpd");
    let mut urls = Vec::new();
    for round in 0..8u64 {
        let now = Instant::from_micros(round * 3 * SECOND);
        while let Some(action) = client.poll(now) {
            urls.push(action.url().to_string());
        }
    }
    urls
}

fn cases() -> Vec<(&'static str, String)> {
    vec![
        (
            "BaseURL",
            mpd(
                "static",
                "",
                &format!("<BaseURL>{PLAIN}</BaseURL>"),
                "seg$Number$.m4s",
            ),
        ),
        (
            "segment template",
            mpd("static", "", "", &format!("{PLAIN}seg$Number$.m4s")),
        ),
        (
            "Location",
            mpd(
                "dynamic",
                &format!("<Location>{PLAIN}manifest.mpd</Location>"),
                "",
                "seg$Number$.m4s",
            ),
        ),
        (
            "UTCTiming",
            mpd(
                "dynamic",
                &format!(
                    "<UTCTiming schemeIdUri=\"urn:mpeg:dash:utc:http-xsdate:2014\" value=\"{PLAIN}time\"/>"
                ),
                "",
                "seg$Number$.m4s",
            ),
        ),
    ]
}

#[test]
fn an_https_mpd_never_fetches_an_http_url() {
    for (what, text) in cases() {
        let urls = fetched(false, &text);
        assert!(
            urls.iter().all(|u| !u.starts_with("http://")),
            "{what}: {urls:?}"
        );
    }
}

#[test]
fn the_caller_can_opt_in_to_the_downgrade() {
    for (what, text) in cases() {
        let urls = fetched(true, &text);
        assert!(
            urls.iter().any(|u| u.starts_with("http://")),
            "{what}: {urls:?}"
        );
    }
}
