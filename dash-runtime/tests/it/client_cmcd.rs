//! CMCD reporting by the DASH client (ISO/IEC 23009-1:2026 Annex K.3.7,
//! Tables K.7, K.8, K.17; CTA-5004-B Request mode), on the public ffmpeg
//! fixture with a `ClientDataReporting` written into its MPD. Expected
//! payloads are derived from the fixture: video `@bandwidth` 58141 is 58 kbps,
//! audio 96013 is 96 kbps; the first video segment lasts 90000/90000 s =
//! 1000 ms and the first audio segment 41984/44100 s = 952 ms (floor).

use crate::common;

use common::loopback::{Drive, Origin, drive, mpd_text};
use dash_runtime::client::{Notice, Output};
use dash_runtime::cmcd::{CmcdKey, CmcdPayload, CmcdValue};

const DOC: &str = "http://dash.test/cmcd.mpd";

fn mpd_with(reporting: &str) -> Vec<u8> {
    mpd_text("manifest.mpd")
        .replace(
            "<ServiceDescription id=\"0\">\n\t</ServiceDescription>",
            &format!("<ServiceDescription id=\"0\">{reporting}</ServiceDescription>"),
        )
        .into_bytes()
}

fn reporting(params: &str, filters: &str) -> String {
    format!(
        "<ClientDataReporting schemeIdUri=\"urn:mpeg:dash:cta-5004:2023\" {filters}>\
         <CMCDParameters {params}/></ClientDataReporting>"
    )
}

fn run(mpd: Vec<u8>) -> common::loopback::Run {
    let mut origin = Origin::new().doc(DOC, mpd);
    let mut opts = Drive {
        hook: Some(Box::new(|c, step| {
            if step == 0 {
                c.set_cmcd_session("s-1".to_owned());
                let mut host = CmcdPayload::new();
                host.insert(CmcdKey::Mtp, CmcdValue::list(vec![(15000, None)]));
                host.insert(CmcdKey::Pr, CmcdValue::decimal_thousandths(1500));
                host.insert(CmcdKey::Br, CmcdValue::list(vec![(1, None)]));
                c.set_cmcd_values(host);
            }
        })),
        ..Drive::default()
    };
    drive(
        DOC,
        test_harness::dash::pull_limits(),
        &mut origin,
        &mut opts,
    )
}

/// The decoded CMCD payload of the request for `file`, if it carries one.
fn cmcd_of(run: &common::loopback::Run, file: &str) -> Option<String> {
    let req = run
        .requests
        .iter()
        .find(|r| url::Url::parse(&r.url).is_ok_and(|u| u.path().ends_with(file)))
        .unwrap_or_else(|| panic!("{file} never requested"));
    let url = url::Url::parse(&req.url).unwrap();
    url.query_pairs()
        .find(|(k, _)| k == "CMCD")
        .map(|(_, v)| v.into_owned())
}

const KEYS: &str = "keys=\"br d ot sf st sid cid v nor tb lb mtp\"";

#[test]
fn segments_and_inits_carry_the_values_the_client_knows() {
    let r = run(mpd_with(&reporting(
        &format!("version=\"2\" includeInRequests=\"segment init\" contentID=\"movie-1\" {KEYS}"),
        "",
    )));
    assert!(r.fatal.is_none() && r.ended, "{:?}", r.fatal);
    assert_eq!(
        cmcd_of(&r, "chunk-stream0-00001.m4s").as_deref(),
        Some(
            "br=(58;v),cid=\"movie-1\",d=1000,lb=(58;v),mtp=(15000),\
             nor=(\"chunk-stream0-00002.m4s\"),ot=v,sf=d,sid=\"s-1\",st=v,tb=(58;v),v=2"
        )
    );
    assert_eq!(
        cmcd_of(&r, "chunk-stream1-00001.m4s").as_deref(),
        Some(
            "br=(96;a),cid=\"movie-1\",d=952,lb=(96;a),mtp=(15000),\
             nor=(\"chunk-stream1-00002.m4s\"),ot=a,sf=d,sid=\"s-1\",st=v,tb=(96;a),v=2"
        )
    );
    assert_eq!(
        cmcd_of(&r, "chunk-stream1-00004.m4s").as_deref(),
        Some(
            "br=(96;a),cid=\"movie-1\",d=69,lb=(96;a),mtp=(15000),ot=a,sf=d,\
             sid=\"s-1\",st=v,tb=(96;a),v=2"
        ),
        "the last segment names no next object"
    );
    assert_eq!(
        cmcd_of(&r, "init-stream0.m4s").as_deref(),
        Some("br=(58;v),cid=\"movie-1\",mtp=(15000),ot=i,sf=d,sid=\"s-1\",st=v,v=2")
    );
}

#[test]
fn the_default_include_in_requests_is_segment_only() {
    let r = run(mpd_with(&reporting(&format!("version=\"2\" {KEYS}"), "")));
    assert!(cmcd_of(&r, "init-stream0.m4s").is_none());
    assert!(cmcd_of(&r, "chunk-stream0-00001.m4s").is_some());
}

#[test]
fn only_the_listed_keys_are_reported() {
    let r = run(mpd_with(&reporting("version=\"2\" keys=\"ot v\"", "")));
    assert_eq!(
        cmcd_of(&r, "chunk-stream0-00002.m4s").as_deref(),
        Some("ot=v,v=2")
    );
}

#[test]
fn the_adaptation_set_filter_selects_the_sets_that_report() {
    let r = run(mpd_with(&reporting(
        &format!("version=\"2\" {KEYS}"),
        "adaptationSets=\"1\"",
    )));
    assert!(cmcd_of(&r, "chunk-stream0-00001.m4s").is_none());
    assert!(cmcd_of(&r, "chunk-stream1-00001.m4s").is_some());
}

#[test]
fn a_service_location_filter_excludes_requests_without_that_location() {
    let r = run(mpd_with(&reporting(
        &format!("version=\"2\" {KEYS}"),
        "serviceLocations=\"beta\"",
    )));
    assert!(cmcd_of(&r, "chunk-stream0-00001.m4s").is_none());
}

#[test]
fn header_mode_leaves_the_url_alone() {
    let r = run(mpd_with(&reporting(
        &format!("version=\"2\" mode=\"header\" {KEYS}"),
        "",
    )));
    assert!(cmcd_of(&r, "chunk-stream0-00001.m4s").is_none());
}

/// Owner decision 2026-12-11: `@version` 1 (the schema default) is answered
/// with version 2 data carrying `v=2` (CTA-5004-B mixed-version support),
/// and a Notice says so. The parameters are those of the Annex K.6.4
/// example (header mode, no `@version`).
#[test]
fn version_1_parameters_get_version_2_data_with_a_notice() {
    let r = run(mpd_with(&reporting(
        "mode=\"header\" includeInRequests=\"segment\" keys=\"br bl cid dl mtp nor ot sf v\"",
        "",
    )));
    assert!(
        r.outputs
            .iter()
            .any(|o| matches!(o, Output::Notice(Notice::CmcdVersion1AnsweredWithVersion2)))
    );
    let q = run(mpd_with(&reporting(KEYS, "")));
    assert!(cmcd_of(&q, "chunk-stream0-00001.m4s").is_some_and(|c| c.ends_with(",v=2")));
}

/// A payload of `v` alone says nothing: the request goes out bare.
#[test]
fn a_payload_of_only_the_version_is_not_sent() {
    let r = run(mpd_with(&reporting("version=\"2\" keys=\"rtp\"", "")));
    assert!(cmcd_of(&r, "chunk-stream0-00002.m4s").is_none());
}

#[test]
fn a_scoped_service_description_is_not_applied() {
    let scoped = mpd_text("manifest.mpd")
        .replace(
            "<ServiceDescription id=\"0\">\n\t</ServiceDescription>",
            &format!(
                "<ServiceDescription id=\"0\"><Scope schemeIdUri=\"urn:mpeg:dash:event:service-description:2024\"/>{}</ServiceDescription>",
                reporting(&format!("version=\"2\" {KEYS}"), "")
            ),
        )
        .into_bytes();
    let r = run(scoped);
    assert!(cmcd_of(&r, "chunk-stream0-00001.m4s").is_none());
}

#[test]
fn an_mpd_session_id_wins_over_the_hosts() {
    let r = run(mpd_with(&reporting(
        "version=\"2\" sessionID=\"from-mpd\" keys=\"sid\"",
        "",
    )));
    assert_eq!(
        cmcd_of(&r, "chunk-stream0-00001.m4s").as_deref(),
        Some("sid=\"from-mpd\",v=2")
    );
}

/// CTA-5004-B section 4.1 rule 9: `v` is required from version 2, so it is
/// sent even when `@keys` leaves it out (as the Annex K.6.4 example's lists
/// do).
#[test]
fn the_version_is_sent_even_when_keys_omit_it() {
    let r = run(mpd_with(&reporting("version=\"2\" keys=\"ot\"", "")));
    assert_eq!(
        cmcd_of(&r, "chunk-stream0-00002.m4s").as_deref(),
        Some("ot=v,v=2")
    );
}
