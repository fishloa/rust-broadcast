//! `ServiceDescription` (ISO/IEC 23009-1:2026 Annex K): every child and
//! attribute the sixth edition defines is read and written back. The vectors
//! are the edition's own K.6.4 example, loaded from the private transcription
//! at run time, and a document built to carry every child.

use broadcast_core::ParseWith;
use broadcast_dash::{Mpd, ServiceDescription};
use std::time::Duration;

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";
const ANNEX_K: &str = "dash/23009-1-2026/annex-k-service-description.md";
const EVENT_SCOPE: &str = "urn:mpeg:dash:event:service-description:2024";
const CMCD_SCHEME: &str = "urn:mpeg:dash:cta-5004:2023";

fn parse(xml: &str) -> Mpd {
    Mpd::parse_with(xml.as_bytes(), &crate::support::limits())
        .unwrap_or_else(|e| panic!("{e}\n{xml}"))
}

fn round_trip(xml: &str) -> (Mpd, Mpd) {
    let mpd = parse(xml);
    let written = mpd.to_xml().expect("the model writes");
    let again = parse(&written);
    (mpd, again)
}

fn validates(who: &str, mpd: &Mpd) {
    let Some(schema) = test_fixtures::process::xsd::dash_mpd_schema(who) else {
        return;
    };
    let xml = mpd.to_xml().expect("the model writes");
    if let Err(e) = test_fixtures::process::xsd::validate(&schema, who, &xml) {
        panic!("{e}\n{xml}");
    }
}

fn spec_example() -> Option<String> {
    let text = test_fixtures::spec_string(ANNEX_K, "service_description")?;
    let start = text.find("<MPD xmlns:xsi").expect("the K.6.4 example");
    let end = start + text[start..].find("</MPD>").expect("its end") + "</MPD>".len();
    let example: String = text[start..end]
        .chars()
        .filter(|c| *c != '\u{fffe}')
        .collect();
    Some(example)
}

#[test]
fn the_specifications_example_is_read_in_full_and_written_back() {
    let Some(xml) = spec_example() else {
        return;
    };
    let (mpd, again) = round_trip(&xml);
    assert_eq!(again, mpd);

    let [first, second] = &mpd.service_descriptions[..] else {
        panic!("two service descriptions: {:?}", mpd.service_descriptions);
    };
    assert_eq!(first.id, Some(1250));
    assert_eq!(second.id, Some(2500));
    assert_eq!(first.scopes.len(), 1);
    assert_eq!(first.scopes[0].scheme_id_uri, EVENT_SCOPE);
    let latency = &first.latencies[0];
    assert_eq!(
        (
            latency.min,
            latency.max,
            latency.target,
            latency.reference_id
        ),
        (Some(750), Some(4200), Some(1250), Some(7))
    );
    assert_eq!(first.playback_rates[0].min.as_deref(), Some("0.96"));
    let reporting = &first.client_data_reportings[0];
    assert_eq!(reporting.descriptor.scheme_id_uri, CMCD_SCHEME);
    assert_eq!(reporting.service_locations, Some(vec!["beta".to_owned()]));
    assert_eq!(reporting.adaptation_sets, Some(vec![1]));
    let cmcd = &reporting.cmcd_parameters[0];
    assert_eq!(cmcd.mode.as_deref(), Some("header"));
    assert_eq!(cmcd.include_in_requests, Some(vec!["segment".to_owned()]));
    assert_eq!(
        cmcd.keys,
        ["br", "bl", "cid", "dl", "mtp", "nor", "ot", "sf", "v"]
    );

    let events = &mpd.periods[0].event_streams[0].events;
    assert_eq!(events.len(), 3);
    let inline = &events[2].service_descriptions[0];
    assert_eq!(inline.id, Some(2000));
    assert_eq!(inline.latencies[0].target, Some(2000));
    assert_eq!(
        inline.client_data_reportings[0].cmcd_parameters[0].keys,
        ["br", "bl", "cid", "dl", "mtp"]
    );
}

fn every_child() -> String {
    format!(
        r#"<MPD xmlns="{NS}" profiles="urn:mpeg:dash:profile:isoff-live:2011" minBufferTime="PT2S"><ServiceDescription id="9">
        <Scope schemeIdUri="urn:example:scope" value="a" id="s1"/>
        <Scope schemeIdUri="urn:example:scope2"/>
        <Latency target="3000" min="1000" max="6000" referenceId="2">
          <QualityLatency type="urn:example:quality">1000 10 3000 90</QualityLatency>
          <QualityLatency>2000 50</QualityLatency>
        </Latency>
        <Latency target="500"/>
        <PlaybackRate min="0.9" max="1.1"/>
        <PlaybackRate max="1.5"/>
        <OperatingQuality mediaType="video" min="1" max="9" target="5" type="urn:example:ranking" maxDifference="2"/>
        <OperatingQuality target="3"/>
        <OperatingBandwidth mediaType="all" min="100" max="900" target="500"/>
        <OperatingBandwidth/>
        <ContentSteering defaultServiceLocation="alpha" queryBeforeStart="true" clientRequirement="false">https://steer.example.com/dcsm</ContentSteering>
        <ClientDataReporting schemeIdUri="{CMCD_SCHEME}" value="2" id="c" serviceLocations="alpha beta" adaptationSets="1 2">
          <CMCDParameters version="2" mode="query" includeInRequests="segment mpd" keys="br bl" contentID="movie" sessionID="s"/>
          <CMCDParameters keys="v"/>
        </ClientDataReporting>
        <PlaybackRestrictions skipAfter="PT30S"/>
        <PlaybackRestrictions/>
        </ServiceDescription><Period id="1"/></MPD>"#
    )
}

#[test]
fn every_child_and_attribute_the_schema_allows_is_modelled() {
    let (mpd, again) = round_trip(&every_child());
    assert_eq!(again, mpd);
    let sd: &ServiceDescription = &mpd.service_descriptions[0];
    assert_eq!(sd.scopes.len(), 2);
    assert_eq!(sd.scopes[0].value.as_deref(), Some("a"));
    assert_eq!(sd.latencies.len(), 2);
    let quality = &sd.latencies[0].quality_latencies;
    assert_eq!(quality[0].values, [1000, 10, 3000, 90]);
    assert_eq!(quality[0].kind.as_deref(), Some("urn:example:quality"));
    assert_eq!(quality[1].values, [2000, 50]);
    assert_eq!(sd.playback_rates.len(), 2);
    assert_eq!(sd.operating_qualities[0].quality_difference, Some(2));
    assert_eq!(sd.operating_qualities[1].target, Some(3));
    assert_eq!(
        sd.operating_bandwidths[0].media_type.as_deref(),
        Some("all")
    );
    assert_eq!(sd.operating_bandwidths.len(), 2);
    let steering = &sd.content_steerings[0];
    assert_eq!(steering.url, "https://steer.example.com/dcsm");
    assert_eq!(steering.default_service_location.as_deref(), Some("alpha"));
    assert!(steering.query_before_start);
    assert_eq!(steering.client_requirement, Some(false));
    let reporting = &sd.client_data_reportings[0];
    assert_eq!(reporting.descriptor.value.as_deref(), Some("2"));
    assert_eq!(reporting.adaptation_sets, Some(vec![1, 2]));
    assert_eq!(reporting.cmcd_parameters.len(), 2);
    let cmcd = &reporting.cmcd_parameters[0];
    assert_eq!(
        (
            cmcd.version,
            cmcd.content_id.as_deref(),
            cmcd.session_id.as_deref()
        ),
        (Some(2), Some("movie"), Some("s"))
    );
    assert_eq!(
        sd.playback_restrictions[0].skip_after,
        Some(Duration::from_secs(30))
    );
    assert_eq!(sd.playback_restrictions[1].skip_after, None);
    validates("service_description_every_child", &mpd);
}

#[test]
fn the_specifications_example_validates_against_the_schema_when_written() {
    let Some(xml) = spec_example() else {
        return;
    };
    validates("service_description_example", &parse(&xml));
}
