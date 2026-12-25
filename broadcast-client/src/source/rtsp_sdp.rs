//! DESCRIBE SDP to per-track init (RFC 4566 media sections, RFC 6184 / RFC 7798 / RFC 3640 fmtp).

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use broadcast_common::sdp::SdpMedia;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use rtsp_runtime::PlayPlan;
use rtsp_runtime::sdp::SdpDescription;
use transmux::pipeline::CodecConfig;
use transmux::rtp::RtpMediaKind;
use transmux::{
    SdpTrack, UnsupportedRtpMode, first_encoding_name, is_played_encoding, sdp_track,
    unsupported_rtp_mode,
};
use url::Url;

const FIRST_CHANNEL: u8 = 0;
/// Playable sections kept described: the `max_tracks` the plan sets up and as many again that can be
/// itemised as over the budget.
const PLAYABLE_DESCRIBED_FACTOR: usize = 2;

pub(crate) struct ParsedSdp {
    pub(crate) plan: PlayPlan,
    pub(crate) tracks: Vec<TrackInit>,
    pub(crate) skipped: Vec<SkippedMedia>,
    pub(crate) skipped_more: usize,
    pub(crate) unsupported_modes: Vec<UnsupportedMode>,
}

/// A skipped section of a played codec whose RTP mode is not read, by its position among all `m=`
/// lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnsupportedMode {
    pub(crate) media_index: usize,
    pub(crate) mode: UnsupportedRtpMode,
}

/// A media section the client does not play, by its position among all `m=` lines. `codec` is the
/// first listed payload's `a=rtpmap` encoding name; `codec_unsupported` is set when that names a
/// codec other than the ones played (as opposed to a played codec with an unusable `a=fmtp`, or a
/// section that names no codec).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkippedMedia {
    pub(crate) media_index: usize,
    pub(crate) codec: Option<String>,
    pub(crate) codec_unsupported: bool,
}

pub(crate) enum SdpError {
    Unparsable,
    TooLarge {
        limit: usize,
        size: usize,
    },
    NothingPlayable {
        skipped: Vec<SkippedMedia>,
        skipped_more: usize,
        unsupported_modes: Vec<UnsupportedMode>,
    },
}

pub(crate) struct TrackInit {
    pub(crate) track_id: TrackId,
    pub(crate) kind: RtpMediaKind,
    pub(crate) config: CodecConfig,
    pub(crate) clock_rate: Timescale,
    pub(crate) setup_uri: String,
    pub(crate) channel: u8,
    pub(crate) rtcp_channel: u8,
    /// The server refused this media section's `SETUP`: the track is dropped
    /// and the others play, so its channels are never routed.
    pub(crate) dropped: bool,
}

/// Parses the SDP into the supported (H.264 and H.265 video, AAC audio) tracks in media order, at most
/// `max_tracks`, planned through [`PlayPlan`] (interleaved RTP channels 0, 2, 4, ..., RTCP the
/// RTP channel plus one, and the aggregate control URL of RFC 2326 C.1.1). A media section the
/// client cannot play (another codec or media type, a missing or unusable fmtp), whose
/// `a=control` is on another authority, or that does not fit the track budget is reported in
/// [`ParsedSdp::skipped`]; no playable section left is [`SdpError::NothingPlayable`], and an SDP
/// that does not parse is [`SdpError::Unparsable`]. At most `max_tracks` skipped sections (and
/// their modes) are described one by one; the others are only counted in
/// [`ParsedSdp::skipped_more`]. Of the payload types a media line lists, the
/// first one whose own `a=rtpmap` and `a=fmtp` describe a supported codec is the one played.
pub(crate) fn parse_tracks(
    sdp: &[u8],
    request_url: &Url,
    content_base: Option<&str>,
    max_tracks: usize,
    max_sdp_bytes: usize,
) -> Result<ParsedSdp, SdpError> {
    if sdp.len() > max_sdp_bytes {
        return Err(SdpError::TooLarge {
            limit: max_sdp_bytes,
            size: sdp.len(),
        });
    }
    let text = core::str::from_utf8(sdp).map_err(|_| SdpError::Unparsable)?;
    let description =
        SdpDescription::parse_limited(text, max_sdp_bytes).map_err(|_| SdpError::Unparsable)?;
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut described: Vec<SkippedMedia> = Vec::new();
    let mut skipped: Vec<SkippedMedia> = Vec::new();
    let mut skipped_more = 0usize;
    let mut unsupported_modes: Vec<UnsupportedMode> = Vec::new();
    let plan = PlayPlan::from_description(
        request_url,
        content_base,
        None,
        description,
        FIRST_CHANNEL,
        max_tracks,
        |media_index, media| {
            let verdict = sdp_track(media).filter(|track| track.payload_type.is_some());
            let described_room = verdict.is_some()
                && described.len() < max_tracks.saturating_mul(PLAYABLE_DESCRIBED_FACTOR);
            let skipped_room = verdict.is_none() && skipped.len() < max_tracks;
            if described_room || skipped_room {
                let info = skipped_media(media_index, media);
                if described_room {
                    described.push(info);
                } else {
                    skipped.push(info);
                }
                if unsupported_modes.len() < max_tracks
                    && let Some(mode) = unsupported_rtp_mode(media)
                {
                    unsupported_modes.push(UnsupportedMode { media_index, mode });
                }
            } else if verdict.is_none() {
                skipped_more = skipped_more.saturating_add(1);
            }
            match verdict {
                Some(track) => {
                    candidates.push(Candidate { media_index, track });
                    true
                }
                None => false,
            }
        },
    )
    .map_err(|_| SdpError::Unparsable)?;
    for index in plan
        .skipped()
        .iter()
        .map(|m| m.media_index)
        .chain(plan.over_limit().iter().copied())
    {
        let info = described
            .binary_search_by_key(&index, |m| m.media_index)
            .ok()
            .and_then(|at| described.get(at));
        match info {
            Some(info) if skipped.len() < max_tracks => skipped.push(info.clone()),
            _ => skipped_more = skipped_more.saturating_add(1),
        }
    }
    skipped.sort_by_key(|m| m.media_index);
    let mut tracks: Vec<TrackInit> = Vec::new();
    for (index, setup) in plan.setups().iter().enumerate() {
        let (Some(candidate), Some((channel, rtcp_channel))) = (
            candidates
                .iter()
                .find(|c| c.media_index == setup.media_index),
            plan.channels(index),
        ) else {
            continue;
        };
        let ordinal = u32::try_from(tracks.len().saturating_add(1)).unwrap_or(u32::MAX);
        tracks.push(TrackInit {
            track_id: TrackId::new(ordinal),
            kind: candidate.track.kind,
            config: candidate.track.config.clone(),
            clock_rate: candidate.track.clock_rate,
            setup_uri: crate::redirect::request_uri(&setup.control).into_owned(),
            dropped: false,
            channel,
            rtcp_channel,
        });
    }
    if tracks.is_empty() {
        return Err(SdpError::NothingPlayable {
            skipped,
            skipped_more,
            unsupported_modes,
        });
    }
    Ok(ParsedSdp {
        plan,
        tracks,
        skipped,
        skipped_more,
        unsupported_modes,
    })
}

struct Candidate {
    media_index: usize,
    track: SdpTrack,
}

fn skipped_media(media_index: usize, media: &SdpMedia) -> SkippedMedia {
    let codec = first_encoding_name(media).map(str::to_string);
    let codec_unsupported = codec
        .as_deref()
        .is_some_and(|name| !is_played_encoding(media.media_type.as_str(), name));
    SkippedMedia {
        media_index,
        codec,
        codec_unsupported,
    }
}

#[cfg(test)]
mod golden {
    use super::*;
    use core::fmt::Write;

    const GOLDEN: &str = "golden/sdp-tracks/broadcast-client.txt";
    const REGENERATE_ENV: &str = "REGENERATE_SDP_TRACKS_GOLDEN";
    const REQUEST_URL: &str = "rtsp://cam.test/live/";

    fn render(name: &str, sdp: &[u8]) -> String {
        let mut out = format!("== {name}\n");
        let request_url = Url::parse(REQUEST_URL).unwrap();
        match parse_tracks(
            sdp,
            &request_url,
            None,
            crate::test_support::DEFAULT_MAX_SDP_TRACKS,
            crate::test_support::DEFAULT_RTSP_LIMITS.max_sdp_bytes,
        ) {
            Err(SdpError::Unparsable) => out.push_str("unparsable\n"),
            Err(SdpError::TooLarge { .. }) => out.push_str("too large\n"),
            Err(SdpError::NothingPlayable { skipped, .. }) => {
                writeln!(out, "nothing-playable skipped={skipped:?}").unwrap();
            }
            Ok(parsed) => {
                for t in &parsed.tracks {
                    writeln!(
                        out,
                        "track id={} kind={:?} clock={} setup={} channels={}-{} config={}",
                        t.track_id.value(),
                        t.kind,
                        t.clock_rate,
                        t.setup_uri,
                        t.channel,
                        t.rtcp_channel,
                        test_fixtures::without_default_reserved_debug(&format!("{:?}", t.config))
                    )
                    .unwrap();
                }
                writeln!(out, "skipped={:?}", parsed.skipped).unwrap();
            }
        }
        out
    }

    #[test]
    fn accepted_media_indices_match_shared_golden() {
        let mut expected = std::collections::BTreeMap::new();
        let raw = std::fs::read_to_string(test_fixtures::path(
            "golden/sdp-tracks/accepted-indices.txt",
        ))
        .unwrap();
        for line in raw.lines() {
            if let Some((name, idx)) = line.split_once(": ") {
                expected.insert(name.to_string(), idx.to_string());
            }
        }
        let request_url = url::Url::parse("rtsp://cam.test/live/").unwrap();
        for (name, body) in test_fixtures::sdp_track_fixtures() {
            let media_count = std::str::from_utf8(&body)
                .ok()
                .and_then(|text| rtsp_runtime::sdp::SdpDescription::parse(text).ok())
                .map_or(0, |description| description.medias.len());
            let mut skipped_indices = std::collections::BTreeSet::new();
            let got = match parse_tracks(
                &body,
                &request_url,
                None,
                crate::test_support::DEFAULT_MAX_SDP_TRACKS,
                crate::test_support::DEFAULT_RTSP_LIMITS.max_sdp_bytes,
            ) {
                Ok(parsed) => {
                    for s in &parsed.skipped {
                        skipped_indices.insert(s.media_index);
                    }
                    (0..media_count)
                        .filter(|i| !skipped_indices.contains(i))
                        .map(|i| i.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                }
                Err(SdpError::NothingPlayable { skipped, .. }) => {
                    for s in &skipped {
                        skipped_indices.insert(s.media_index);
                    }
                    "NONE".to_string()
                }
                Err(_) => "NONE".to_string(),
            };
            let got = if got.is_empty() {
                "NONE".to_string()
            } else {
                got
            };
            let exp = expected.get(&name).cloned().unwrap_or_default();
            assert_eq!(got, exp, "{name}: accepted indices differ");
        }
    }

    #[test]
    fn every_sdp_fixture_matches_the_recorded_interpretation() {
        let rendered: String = test_fixtures::sdp_track_fixtures()
            .iter()
            .map(|(name, body)| render(name, body))
            .collect();
        let path = test_fixtures::path(GOLDEN);
        if std::env::var(REGENERATE_ENV).ok().as_deref() == Some("1") {
            assert!(std::env::var("CI").is_err(), "refuse to regenerate in CI");
            std::fs::write(&path, &rendered).unwrap();
            return;
        }
        let expected = std::fs::read_to_string(&path).unwrap();
        assert_eq!(rendered, expected, "{GOLDEN} differs");
    }
}

#[cfg(test)]
mod plan {
    use super::*;

    const SESSION: &str = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n";
    const H264_MEDIA: &str = "m=video 0 RTP/AVP 96\r\n\
a=rtpmap:96 H264/90000\r\n\
a=fmtp:96 packetization-mode=1; sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n\
a=control:streamid=0\r\n";
    const REQUEST: &str = "rtsp://cam.example/test";
    const H264_CLOCK: u32 = 90_000;

    fn sdp(media: &str) -> String {
        format!("{SESSION}{media}")
    }

    fn plan_for(sdp: &str, content_base: Option<&str>) -> Result<ParsedSdp, SdpError> {
        parse_tracks(
            sdp.as_bytes(),
            &Url::parse(REQUEST).unwrap(),
            content_base,
            crate::test_support::DEFAULT_MAX_SDP_TRACKS,
            crate::test_support::DEFAULT_RTSP_LIMITS.max_sdp_bytes,
        )
    }

    fn planned(sdp: &str, content_base: Option<&str>) -> ParsedSdp {
        match plan_for(sdp, content_base) {
            Ok(parsed) => parsed,
            Err(_) => panic!("the SDP must plan"),
        }
    }

    #[test]
    fn an_h264_media_section_becomes_the_first_track_on_channel_zero() {
        let parsed = planned(&sdp(H264_MEDIA), None);
        assert_eq!(parsed.tracks.len(), 1);
        let track = &parsed.tracks[0];
        assert_eq!(track.kind, RtpMediaKind::H264);
        assert_eq!(track.clock_rate, Timescale::try_new(H264_CLOCK).unwrap());
        assert_eq!(track.channel, 0);
        assert_eq!(track.rtcp_channel, 1);
        assert_eq!(track.track_id, TrackId::new(1));
        assert!(parsed.skipped.is_empty());
    }

    #[test]
    fn an_sdp_without_media_has_nothing_playable() {
        assert!(matches!(
            plan_for(SESSION, None),
            Err(SdpError::NothingPlayable { .. })
        ));
    }

    #[test]
    fn controls_resolve_beneath_the_request_url() {
        let parsed = planned(&sdp(H264_MEDIA), None);
        assert_eq!(
            parsed.tracks[0].setup_uri,
            "rtsp://cam.example/test/streamid=0"
        );
        assert_eq!(parsed.plan.play_uri(), REQUEST);
    }

    #[test]
    fn controls_resolve_against_the_content_base() {
        let parsed = planned(&sdp(H264_MEDIA), Some("rtsp://cam.example/base/"));
        assert_eq!(
            parsed.tracks[0].setup_uri,
            "rtsp://cam.example/base/streamid=0"
        );
    }

    #[test]
    fn a_control_on_another_authority_is_skipped_and_reported() {
        let foreign = H264_MEDIA.replace("streamid=0", "rtsp://other.example/x");
        match plan_for(&sdp(&foreign), None) {
            Err(SdpError::NothingPlayable { skipped, .. }) => {
                assert_eq!(skipped.len(), 1);
                assert_eq!(skipped[0].media_index, 0);
            }
            _ => panic!("a foreign control leaves nothing playable"),
        }
    }

    #[test]
    fn an_unsupported_media_is_skipped_instead_of_failing_the_call() {
        let text = sdp(&H264_MEDIA.replace("m=video", "m=text"));
        assert!(matches!(
            plan_for(&text, None),
            Err(SdpError::NothingPlayable { .. })
        ));
    }

    #[test]
    fn a_leading_unsupported_media_is_skipped_and_h264_is_planned() {
        let text = sdp(&format!(
            "m=text 0 RTP/AVP 96\r\na=control:streamid=meta\r\n{H264_MEDIA}"
        ));
        let parsed = planned(&text, None);
        assert_eq!(parsed.tracks.len(), 1);
        assert_eq!(parsed.tracks[0].kind, RtpMediaKind::H264);
        assert_eq!(parsed.tracks[0].channel, 0);
        assert_eq!(parsed.plan.setups().len(), 1);
        assert_eq!(parsed.skipped.len(), 1);
        assert_eq!(parsed.skipped[0].media_index, 0);
    }
}

#[cfg(test)]
mod itemised {
    use super::*;

    const LIMIT: usize = crate::test_support::DEFAULT_MAX_SDP_TRACKS;

    fn section(control: &str) -> String {
        format!("m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:{control}\r\n")
    }

    fn parse(sections: &[String]) -> ParsedSdp {
        let sdp = format!(
            "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n{}",
            sections.concat()
        );
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        match parse_tracks(
            sdp.as_bytes(),
            &url,
            None,
            LIMIT,
            crate::test_support::DEFAULT_RTSP_LIMITS.max_sdp_bytes,
        ) {
            Ok(parsed) => parsed,
            Err(_) => panic!("playable"),
        }
    }

    #[test]
    fn playable_sections_over_the_track_budget_are_itemised_with_position_and_codec() {
        let sections: Vec<String> = (0..LIMIT + 2)
            .map(|n| section(&format!("trackID={n}")))
            .collect();
        let parsed = parse(&sections);
        assert_eq!(parsed.tracks.len(), LIMIT);
        let positions: Vec<usize> = parsed.skipped.iter().map(|m| m.media_index).collect();
        assert_eq!(positions, [LIMIT, LIMIT + 1]);
        assert!(
            parsed
                .skipped
                .iter()
                .all(|m| m.codec.as_deref() == Some("H264"))
        );
        assert_eq!(parsed.skipped_more, 0);
    }

    #[test]
    fn a_section_on_another_authority_is_itemised_with_position_and_codec() {
        let mut sections = vec![section("rtsp://other.example/x")];
        sections.extend((0..LIMIT).map(|n| section(&format!("trackID={n}"))));
        let parsed = parse(&sections);
        let positions: Vec<usize> = parsed.skipped.iter().map(|m| m.media_index).collect();
        assert_eq!(positions, [0]);
        assert_eq!(parsed.skipped[0].codec.as_deref(), Some("H264"));
        assert_eq!((parsed.tracks.len(), parsed.skipped_more), (LIMIT, 0));
    }

    #[test]
    fn itemised_reports_stop_at_the_limit_and_the_rest_is_counted() {
        let sections: Vec<String> = (0..LIMIT * 4)
            .map(|n| section(&format!("trackID={n}")))
            .collect();
        let parsed = parse(&sections);
        assert_eq!(parsed.skipped.len(), LIMIT);
        assert_eq!(parsed.skipped_more, LIMIT * 4 - LIMIT - LIMIT);
    }
}
