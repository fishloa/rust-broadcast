//! Sans-IO plan for pulling a stream: `DESCRIBE` body to `SETUP` list to `PLAY` URI
//! (RFC 2326 §10.2, §10.4, §10.5, Appendix C.1.1, §12.39).
//!
//! [`PlayPlan`] holds no socket and reads no clock. A driver (the tokio
//! `AsyncRtspClient::start_play`, or a
//! sans-IO host such as `broadcast-client`) plans from the `DESCRIBE` answer,
//! sends each [`PlannedSetup`] in order, hands every `SETUP` answer's
//! negotiated `Transport` to [`PlayPlan::accept_setup`], then sends `PLAY` to
//! [`PlayPlan::play_uri`].

use crate::sdp::SdpDescription;
use crate::transport::{LowerTransport, Transport, TransportSpec};
use crate::{Error, Result};
use broadcast_common::sdp::{SdpAttribute, SdpMedia};

/// SDP attribute naming a track's or the session's control URL (RFC 2326 Appendix C.1.1).
const CONTROL_ATTRIBUTE: &str = "control";

/// Interleaved channels one track consumes: RTP and RTCP (RFC 2326 §12.39).
const CHANNELS_PER_TRACK: u8 = 2;
const AGGREGATE_CONTROL: &str = "*";

/// A track negotiated by a play flow.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PlayTrack {
    /// The SETUP URI used for this track.
    pub control: String,
    /// The interleaved RTP channel negotiated for this track.
    pub channel: u8,
}

/// Result of a successful play flow.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PlaySession {
    /// The SDP body returned by `DESCRIBE` (RFC 2326 §10.2).
    pub sdp: String,
    /// The tracks negotiated by the flow.
    pub tracks: Vec<PlayTrack>,
    /// Control URLs left out of the plan: a section whose `a=control` crossed
    /// authorities, or whose `SETUP` the server refused.
    pub skipped: Vec<String>,
    /// One report per skipped section, for a caller that publishes the one
    /// damage vocabulary.
    pub damage: Vec<broadcast_core::damage::Damage>,
}

/// One `SETUP` the driver must send, in order.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PlannedSetup {
    /// Position of the media section among all `m=` lines of the SDP.
    pub media_index: usize,
    /// The absolute `SETUP` URI (RFC 2326 Appendix C.1.1).
    pub control: String,
    /// The `Transport` to offer: interleaved TCP on this track's channel pair (§12.39).
    pub transport: Transport,
}

/// A media section left out of the plan because its `a=control` resolved to another authority.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SkippedMedia {
    /// Position of the media section among all `m=` lines of the SDP.
    pub media_index: usize,
    /// The `a=control` value as written in the SDP.
    pub control: String,
}

impl SkippedMedia {
    /// The media section at `media_index` whose control URL was `control`.
    #[must_use]
    pub fn new(media_index: usize, control: impl Into<String>) -> Self {
        Self {
            media_index,
            control: control.into(),
        }
    }

    /// The one damage report for this dropped track: the viewer loses the
    /// whole stream a media section described, so the severity is degraded and
    /// the media section's own position is the location.
    #[must_use]
    pub fn damage(&self) -> broadcast_core::damage::Damage {
        broadcast_core::damage::Damage::new(
            broadcast_core::damage::DamageKind::TrackDropped,
            broadcast_core::damage::Severity::Degraded,
            "RTSP media section",
        )
        .with_ordinal(u64::try_from(self.media_index).unwrap_or(u64::MAX))
    }
}

impl From<&SkippedMedia> for broadcast_core::damage::Damage {
    fn from(media: &SkippedMedia) -> Self {
        media.damage()
    }
}

/// The `SETUP`/`PLAY` plan derived from one `DESCRIBE` answer, and the channel
/// bookkeeping of the `SETUP` answers.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PlayPlan {
    play_uri: String,
    setups: Vec<PlannedSetup>,
    skipped: Vec<SkippedMedia>,
    skipped_session_control: Option<String>,
    over_limit: Vec<usize>,
    channels: Vec<(u8, u8)>,
}

fn control_of(attributes: &[SdpAttribute]) -> Option<&str> {
    attributes
        .iter()
        .find(|a| a.name == CONTROL_ATTRIBUTE)
        .and_then(|a| a.value.as_deref())
}

/// `base` with the scheme, host and port of `request_url`: the path and query a server
/// announced, on the authority the caller actually connected to.
pub(crate) fn on_connected_authority(request_url: &url::Url, base: &url::Url) -> url::Url {
    let mut rebased = request_url.clone();
    rebased.set_path(base.path());
    rebased.set_query(base.query());
    rebased.set_fragment(None);
    rebased
}

impl PlayPlan {
    /// Plans every media section of `sdp`.
    ///
    /// Relative controls resolve against `content_base`, else
    /// `content_location`, else `request_url` kept with a trailing slash so a
    /// value appends rather than replaces the last path segment (Appendix
    /// C.1.1). Track `n` is offered the interleaved pair `first_channel + 2n` /
    /// `first_channel + 2n + 1`.
    ///
    /// Every request goes to the authority `request_url` names, the one the caller connected
    /// to, whatever form the control takes. A `Content-Base`/`Content-Location` on another
    /// authority (a camera behind NAT announcing its own address) supplies its path only, so
    /// relative controls and `*` still play against the connected host. An absolute control on
    /// another authority is never followed: a media one is listed in
    /// [`skipped`](Self::skipped) instead of set up, a session one in
    /// [`skipped_session_control`](Self::skipped_session_control). `PLAY` goes to the
    /// session-level control; `*` names the aggregate URL itself (the base, with no slash
    /// added), and a control that is absent, or skipped, leaves `PLAY` on `request_url`. The
    /// trailing slash on a request-URL base is an interop choice for relative media controls,
    /// not an RFC rule.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidSdp`] when `sdp` does not parse and
    /// [`Error::InterleavedChannelExhausted`] when the pairs no longer fit in a
    /// `u8`.
    pub fn from_describe(
        request_url: &url::Url,
        content_base: Option<&str>,
        content_location: Option<&str>,
        sdp: &str,
        first_channel: u8,
        max_setups: usize,
    ) -> Result<Self> {
        Self::from_describe_selecting(
            request_url,
            content_base,
            content_location,
            sdp,
            first_channel,
            max_setups,
            |_, _| true,
        )
    }

    /// Like [`from_describe`](Self::from_describe), but only media sections
    /// `select` accepts (called once per section with its position and
    /// description, in order) are planned, and at most `max_setups` sections
    /// are set up: an accepted section with a usable control beyond that
    /// budget is listed in [`over_limit`](Self::over_limit). A section
    /// `select` rejects appears nowhere in the plan.
    ///
    /// # Errors
    ///
    /// As for [`from_describe`](Self::from_describe).
    pub fn from_describe_selecting(
        request_url: &url::Url,
        content_base: Option<&str>,
        content_location: Option<&str>,
        sdp: &str,
        first_channel: u8,
        max_setups: usize,
        select: impl FnMut(usize, &SdpMedia) -> bool,
    ) -> Result<Self> {
        Self::plan(
            request_url,
            content_base,
            content_location,
            SdpDescription::parse(sdp)?,
            first_channel,
            max_setups,
            select,
        )
    }

    /// Like [`from_describe`](Self::from_describe) for an SDP from outside: one over `max_sdp_bytes`
    /// is [`Error::InvalidSdp`] ([`SdpParseError::TooLarge`](crate::error::SdpParseError::TooLarge))
    /// before any of it is read.
    ///
    /// # Errors
    ///
    /// As for [`from_describe`](Self::from_describe), and over the limit.
    pub fn from_describe_limited(
        request_url: &url::Url,
        content_base: Option<&str>,
        content_location: Option<&str>,
        sdp: &str,
        first_channel: u8,
        max_setups: usize,
        max_sdp_bytes: usize,
    ) -> Result<Self> {
        Self::plan(
            request_url,
            content_base,
            content_location,
            SdpDescription::parse_limited(sdp, max_sdp_bytes)?,
            first_channel,
            max_setups,
            |_, _| true,
        )
    }

    /// [`from_describe_selecting`](Self::from_describe_selecting) over an SDP already parsed, for one
    /// that came through [`SdpDescription::parse_limited`].
    ///
    /// # Errors
    ///
    /// [`Error::InterleavedChannelExhausted`] and the errors of the request URL.
    pub fn from_description(
        request_url: &url::Url,
        content_base: Option<&str>,
        content_location: Option<&str>,
        description: SdpDescription,
        first_channel: u8,
        max_setups: usize,
        select: impl FnMut(usize, &SdpMedia) -> bool,
    ) -> Result<Self> {
        Self::plan(
            request_url,
            content_base,
            content_location,
            description,
            first_channel,
            max_setups,
            select,
        )
    }

    fn plan(
        request_url: &url::Url,
        content_base: Option<&str>,
        content_location: Option<&str>,
        description: SdpDescription,
        first_channel: u8,
        max_setups: usize,
        mut select: impl FnMut(usize, &SdpMedia) -> bool,
    ) -> Result<Self> {
        let request_url = broadcast_auth::strip_userinfo(request_url).map_err(Error::from)?;

        let aggregate = content_base
            .or(content_location)
            .and_then(|b| broadcast_net::url_ref::resolve(&request_url, b).ok())
            .map(|base| on_connected_authority(&request_url, &base));
        let relative_base = aggregate.clone().unwrap_or_else(|| {
            let mut base = request_url.clone();
            if !base.path().ends_with('/') {
                let slashed = format!("{}/", base.path());
                base.set_path(&slashed);
            }
            base
        });
        let aggregate = aggregate.unwrap_or_else(|| request_url.clone());
        let resolve = |control: Option<&str>| match control {
            None | Some(AGGREGATE_CONTROL) => Some(aggregate.to_string()),
            other => crate::sdp::resolve_control(&request_url, &relative_base, other),
        };

        let session_control = control_of(&description.attributes);
        let session_resolved = resolve(session_control);
        let skipped_session_control = session_control
            .filter(|_| session_resolved.is_none())
            .map(str::to_owned);
        let play_uri = session_resolved.unwrap_or_else(|| request_url.to_string());

        let mut setups: Vec<PlannedSetup> = Vec::new();
        let mut skipped: Vec<SkippedMedia> = Vec::new();
        let mut over_limit: Vec<usize> = Vec::new();
        let mut channels: Vec<(u8, u8)> = Vec::new();
        let mut next_low = Some(first_channel);
        for (media_index, media) in description.medias.iter().enumerate() {
            if !select(media_index, media) {
                continue;
            }
            let control = control_of(&media.attributes);
            let Some(resolved) = resolve(control) else {
                skipped.extend(control.map(|c| SkippedMedia {
                    media_index,
                    control: c.to_string(),
                }));
                continue;
            };
            if setups.len() >= max_setups {
                over_limit.push(media_index);
                continue;
            }
            let low = next_low.ok_or(Error::InterleavedChannelExhausted)?;
            let high = low
                .checked_add(1)
                .ok_or(Error::InterleavedChannelExhausted)?;
            next_low = low.checked_add(CHANNELS_PER_TRACK);
            channels.push((low, high));
            setups.push(PlannedSetup {
                media_index,
                control: resolved,
                transport: Transport::single(TransportSpec::rtp_avp_tcp_interleaved(low, high)),
            });
        }

        Ok(Self {
            play_uri,
            setups,
            skipped,
            skipped_session_control,
            over_limit,
            channels,
        })
    }

    /// The `SETUP` requests to send, in order.
    pub fn setups(&self) -> &[PlannedSetup] {
        &self.setups
    }

    /// Media sections left out because their `a=control` crossed authorities.
    pub fn skipped(&self) -> &[SkippedMedia] {
        &self.skipped
    }

    /// The session-level `a=control` value left out because it named another authority; `PLAY`
    /// then goes to the request URL.
    pub fn skipped_session_control(&self) -> Option<&str> {
        self.skipped_session_control.as_deref()
    }

    /// The URI `PLAY` is sent to (RFC 2326 §10.5).
    pub fn play_uri(&self) -> &str {
        &self.play_uri
    }

    /// Positions of accepted media sections with a usable control left out
    /// because `max_setups` sections were already planned.
    pub fn over_limit(&self) -> &[usize] {
        &self.over_limit
    }

    /// The interleaved `(RTP, RTCP)` channels of setup `index`: the offered
    /// pair until [`accept_setup`](Self::accept_setup) records the server's.
    pub fn channels(&self, index: usize) -> Option<(u8, u8)> {
        self.channels.get(index).copied()
    }

    /// Records the answer to setup `index`. `negotiated` is the `Transport`
    /// the server answered with; a 2xx `SETUP` reply must carry one (RFC 2326
    /// §12.39), so `None` is [`Error::MissingTransport`] and the offered pair
    /// is never assumed.
    ///
    /// # Errors
    ///
    /// [`Error::MissingTransport`] when `negotiated` is `None`,
    /// [`Error::UnusableTransport`] when the answer is not interleaved TCP with
    /// two distinct channels, and [`Error::InterleavedChannelCollision`] when
    /// either channel is already taken by an earlier setup. `index` out of
    /// range is [`Error::UnusableTransport`] too.
    pub fn accept_setup(&mut self, index: usize, negotiated: Option<&Transport>) -> Result<()> {
        if index >= self.channels.len() {
            return Err(Error::UnusableTransport);
        }
        let transport = negotiated.ok_or(Error::MissingTransport)?;
        let spec = transport
            .first()
            .filter(|spec| spec.lower_transport == Some(LowerTransport::Tcp))
            .ok_or(Error::UnusableTransport)?;
        let (channel, rtcp_channel) = match spec.interleaved {
            Some((rtp, _)) if spec.interleaved_single => {
                // One channel named: RTCP takes the first channel higher than
                // the RTP channel that the earlier setups do not use (§10.12).
                let taken = |c: u8| {
                    self.channels
                        .iter()
                        .take(index)
                        .any(|(r, s)| *r == c || *s == c)
                };
                let mut rtcp = rtp.checked_add(1).ok_or(Error::UnusableTransport)?;
                while taken(rtcp) {
                    rtcp = rtcp.checked_add(1).ok_or(Error::UnusableTransport)?;
                }
                (rtp, rtcp)
            }
            Some((rtp, rtcp)) if rtp != rtcp => (rtp, rtcp),
            _ => return Err(Error::UnusableTransport),
        };
        let taken = self.channels.iter().take(index).find(|(rtp, rtcp)| {
            [rtp, rtcp]
                .iter()
                .any(|c| **c == channel || **c == rtcp_channel)
        });
        if taken.is_some() {
            return Err(Error::InterleavedChannelCollision { channel });
        }
        self.channels[index] = (channel, rtcp_channel);
        Ok(())
    }

    /// Leave media section `index` out of the plan: the server refused its
    /// `SETUP`, so the track is dropped and the sections after it still play.
    /// The skipped section is reported (see [`PlaySession::damage`]).
    ///
    /// # Errors
    /// [`Error::UnusableTransport`] when `index` is not a planned section.
    pub fn refuse_setup(&mut self, index: usize) -> Result<()> {
        if index >= self.setups.len() {
            return Err(Error::UnusableTransport);
        }
        let setup = self.setups.remove(index);
        self.channels.remove(index);
        self.skipped
            .push(SkippedMedia::new(setup.media_index, setup.control));
        Ok(())
    }

    /// The finished session: one [`PlayTrack`] per setup on its accepted
    /// channel, plus the `sdp` the plan came from.
    pub fn into_session(self, sdp: String) -> PlaySession {
        let tracks = self
            .setups
            .into_iter()
            .zip(self.channels)
            .map(|(setup, (channel, _))| PlayTrack {
                control: setup.control,
                channel,
            })
            .collect();
        let mut damage: Vec<broadcast_core::damage::Damage> =
            self.skipped.iter().map(SkippedMedia::damage).collect();
        if self.skipped_session_control.is_some() {
            damage.push(broadcast_core::damage::Damage::new(
                broadcast_core::damage::DamageKind::MetadataSkipped,
                broadcast_core::damage::Severity::Informational,
                "RTSP session control",
            ));
        }
        PlaySession {
            sdp,
            tracks,
            skipped: self
                .skipped
                .into_iter()
                .map(|m| m.control)
                .chain(self.skipped_session_control)
                .collect(),
            damage,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUEST: &str = "rtsp://cam.example/live/key";

    fn sdp(session_control: Option<&str>, controls: &[&str]) -> String {
        let mut sdp = String::from("v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n");
        if let Some(control) = session_control {
            sdp.push_str(&format!("a=control:{control}\r\n"));
        }
        for control in controls {
            sdp.push_str(&format!("m=video 0 RTP/AVP 96\r\na=control:{control}\r\n"));
        }
        sdp
    }

    fn plan(
        content_base: Option<&str>,
        session_control: Option<&str>,
        controls: &[&str],
        first_channel: u8,
    ) -> Result<PlayPlan> {
        PlayPlan::from_describe(
            &url::Url::parse(REQUEST).unwrap(),
            content_base,
            None,
            &sdp(session_control, controls),
            first_channel,
            usize::MAX,
        )
    }

    fn interleaved(transport: &str) -> Transport {
        Transport::parse(transport).unwrap()
    }

    #[test]
    fn two_media_get_consecutive_channel_pairs_and_the_aggregate_play_uri() {
        let plan = plan(None, None, &["trackID=0", "trackID=1"], 0).unwrap();
        let setups: Vec<(&str, Option<(u8, u8)>)> = plan
            .setups()
            .iter()
            .map(|s| (s.control.as_str(), s.transport.first().unwrap().interleaved))
            .collect();
        assert_eq!(
            setups,
            vec![
                ("rtsp://cam.example/live/key/trackID=0", Some((0, 1))),
                ("rtsp://cam.example/live/key/trackID=1", Some((2, 3))),
            ]
        );
        assert_eq!(plan.play_uri(), REQUEST);
        let session = plan.into_session(String::new());
        let channels: Vec<u8> = session.tracks.iter().map(|t| t.channel).collect();
        assert_eq!(channels, vec![0, 2]);
    }

    #[test]
    fn a_media_without_control_is_set_up_at_the_content_base_not_the_request_url() {
        let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\n";
        let plan = PlayPlan::from_describe(
            &url::Url::parse(REQUEST).unwrap(),
            Some("rtsp://cam.example/real/base"),
            None,
            sdp,
            0,
            usize::MAX,
        )
        .unwrap();
        assert_eq!(plan.setups()[0].control, "rtsp://cam.example/real/base");
    }

    #[test]
    fn a_foreign_media_control_is_skipped_not_planned() {
        let plan = plan(None, None, &["trackID=0", "rtsp://other.example/x"], 0).unwrap();
        assert_eq!(plan.setups().len(), 1);
        assert_eq!(
            plan.skipped(),
            [SkippedMedia {
                media_index: 1,
                control: "rtsp://other.example/x".into()
            }]
        );
        assert_eq!(
            plan.into_session(String::new()).skipped,
            vec!["rtsp://other.example/x".to_string()]
        );
    }

    #[test]
    fn a_setup_answer_without_transport_is_an_error() {
        let mut plan = plan(None, None, &["trackID=0"], 0).unwrap();
        assert!(matches!(
            plan.accept_setup(0, None),
            Err(Error::MissingTransport)
        ));
    }

    #[test]
    fn a_repeated_channel_is_a_collision() {
        let mut plan = plan(None, None, &["trackID=0", "trackID=1"], 0).unwrap();
        let answer = interleaved("RTP/AVP/TCP;unicast;interleaved=0-1");
        plan.accept_setup(0, Some(&answer)).unwrap();
        assert!(matches!(
            plan.accept_setup(1, Some(&answer)),
            Err(Error::InterleavedChannelCollision { channel: 0 })
        ));
    }

    #[test]
    fn an_overlapping_rtcp_channel_is_a_collision() {
        let mut plan = plan(None, None, &["trackID=0", "trackID=1"], 0).unwrap();
        plan.accept_setup(0, Some(&interleaved("RTP/AVP/TCP;interleaved=0-1")))
            .unwrap();
        assert!(matches!(
            plan.accept_setup(1, Some(&interleaved("RTP/AVP/TCP;interleaved=1-4"))),
            Err(Error::InterleavedChannelCollision { channel: 1 })
        ));
    }

    #[test]
    fn a_non_interleaved_answer_is_unusable() {
        let mut plan = plan(None, None, &["trackID=0"], 0).unwrap();
        let udp = interleaved("RTP/AVP;unicast;client_port=5000-5001");
        assert!(matches!(
            plan.accept_setup(0, Some(&udp)),
            Err(Error::UnusableTransport)
        ));
    }

    /// RFC 2326 §10.12: a server that answers `interleaved=6` names one channel
    /// for RTP; RTCP is taken on the first available channel higher than it.
    #[test]
    fn a_one_channel_answer_takes_the_next_free_channel_for_rtcp() {
        let mut first = plan(None, None, &["trackID=0", "trackID=1"], 0).unwrap();
        first
            .accept_setup(0, Some(&interleaved("RTP/AVP/TCP;interleaved=0-1")))
            .unwrap();
        let single = interleaved("RTP/AVP/TCP;interleaved=2");
        first.accept_setup(1, Some(&single)).unwrap();
        assert_eq!(
            first.channels(1),
            Some((2, 3)),
            "RTCP on the first free channel higher than 2"
        );
        // With 3 and 4 already taken by an earlier track, RTCP skips them.
        let mut second = plan(None, None, &["trackID=0", "trackID=1"], 0).unwrap();
        second
            .accept_setup(0, Some(&interleaved("RTP/AVP/TCP;interleaved=3-4")))
            .unwrap();
        second
            .accept_setup(1, Some(&interleaved("RTP/AVP/TCP;interleaved=2")))
            .unwrap();
        assert_eq!(second.channels(1), Some((2, 5)));
    }

    #[test]
    fn identical_rtp_and_rtcp_channels_are_unusable() {
        let mut plan = plan(None, None, &["trackID=0"], 0).unwrap();
        let same = interleaved("RTP/AVP/TCP;interleaved=3-3");
        assert!(matches!(
            plan.accept_setup(0, Some(&same)),
            Err(Error::UnusableTransport)
        ));
    }

    #[test]
    fn an_interleaved_answer_over_udp_is_unusable() {
        let mut plan = plan(None, None, &["trackID=0"], 0).unwrap();
        let udp = interleaved("RTP/AVP/UDP;interleaved=0-1");
        assert!(matches!(
            plan.accept_setup(0, Some(&udp)),
            Err(Error::UnusableTransport)
        ));
    }

    #[test]
    fn content_base_is_the_base_for_relative_controls() {
        let plan = plan(Some("rtsp://cam.example/base/"), None, &["trackID=0"], 0).unwrap();
        assert_eq!(
            plan.setups()[0].control,
            "rtsp://cam.example/base/trackID=0"
        );
    }

    /// RFC 3986 §2: a Content-Base carrying a control character names no URL;
    /// it must not be repaired by the WHATWG join (which deletes a LF) into
    /// `rtsp://cam.example/base/`.
    #[test]
    fn a_content_base_with_a_control_character_is_not_used() {
        let plan = plan(Some("rtsp://cam.example/ba\nse/"), None, &["trackID=0"], 0).unwrap();
        assert!(
            !plan.setups()[0].control.contains("/base/"),
            "{}",
            plan.setups()[0].control
        );
    }

    #[test]
    fn a_nat_style_foreign_content_base_still_plays_against_the_connected_host() {
        let plan = plan(
            Some("rtsp://192.168.1.64/live/"),
            None,
            &["trackID=0", "trackID=1"],
            0,
        )
        .unwrap();
        let controls: Vec<&str> = plan.setups().iter().map(|s| s.control.as_str()).collect();
        assert_eq!(
            controls,
            [
                "rtsp://cam.example/live/trackID=0",
                "rtsp://cam.example/live/trackID=1"
            ]
        );
        assert!(plan.skipped().is_empty());
    }

    #[test]
    fn the_aggregate_control_on_a_foreign_content_base_goes_to_the_connected_host() {
        let plan = plan(Some("rtsp://192.168.1.64/live/"), Some("*"), &["*"], 0).unwrap();
        assert_eq!(plan.play_uri(), "rtsp://cam.example/live/");
        assert_eq!(plan.setups()[0].control, "rtsp://cam.example/live/");
    }

    #[test]
    fn an_absolute_control_on_another_host_is_skipped_and_reported_for_every_form() {
        let plan = plan(
            Some("rtsp://192.168.1.64/live/"),
            Some("rtsp://elsewhere.example/agg"),
            &["rtsp://elsewhere.example/t0", "trackID=1"],
            0,
        )
        .unwrap();
        assert_eq!(plan.play_uri(), REQUEST);
        assert_eq!(plan.setups().len(), 1);
        assert_eq!(plan.skipped().len(), 1);
        assert_eq!(
            plan.skipped_session_control(),
            Some("rtsp://elsewhere.example/agg")
        );
        let session = plan.into_session(String::new());
        assert_eq!(session.damage.len(), 2);
    }

    #[test]
    fn content_location_is_used_when_there_is_no_content_base() {
        let request = url::Url::parse(REQUEST).unwrap();
        let plan = PlayPlan::from_describe(
            &request,
            None,
            Some("rtsp://cam.example/loc/"),
            &sdp(None, &["trackID=0"]),
            0,
            usize::MAX,
        )
        .unwrap();
        assert_eq!(plan.setups()[0].control, "rtsp://cam.example/loc/trackID=0");
    }

    #[test]
    fn running_out_of_channels_is_an_error() {
        assert!(matches!(
            plan(None, None, &["trackID=0", "trackID=1"], 254),
            Err(Error::InterleavedChannelExhausted)
        ));
        assert!(matches!(
            plan(None, None, &["trackID=0"], 255),
            Err(Error::InterleavedChannelExhausted)
        ));
    }

    #[test]
    fn the_session_control_names_the_play_uri() {
        let aggregate = plan(None, Some("*"), &["trackID=0"], 0).unwrap();
        assert_eq!(aggregate.play_uri(), REQUEST);
        let based = plan(
            Some("rtsp://cam.example/base/"),
            Some("*"),
            &["trackID=0"],
            0,
        )
        .unwrap();
        assert_eq!(based.play_uri(), "rtsp://cam.example/base/");
        let named = plan(None, Some("agg"), &["trackID=0"], 0).unwrap();
        assert_eq!(named.play_uri(), "rtsp://cam.example/live/key/agg");
    }

    #[test]
    fn a_foreign_session_control_leaves_play_on_the_request_url() {
        let plan = plan(None, Some("rtsp://other.example/agg"), &["trackID=0"], 0).unwrap();
        assert_eq!(plan.play_uri(), REQUEST);
        assert_eq!(plan.setups().len(), 1);
    }

    #[test]
    fn the_setup_budget_counts_only_planned_tracks() {
        let controls: Vec<String> = (0..17).map(|n| format!("trackID={n}")).collect();
        let mut all: Vec<&str> = vec!["rtsp://other.example/x"];
        all.extend(controls.iter().map(String::as_str));
        let request = url::Url::parse(REQUEST).unwrap();
        let plan = PlayPlan::from_describe_selecting(
            &request,
            None,
            None,
            &sdp(None, &all),
            0,
            16,
            |_, _| true,
        )
        .unwrap();
        assert_eq!(plan.setups().len(), 16);
        assert_eq!(plan.setups()[0].media_index, 1);
        assert_eq!(plan.skipped().len(), 1);
        assert_eq!(plan.over_limit(), [17]);
    }

    #[test]
    fn a_rejected_media_is_neither_planned_nor_skipped() {
        let request = url::Url::parse(REQUEST).unwrap();
        let plan = PlayPlan::from_describe_selecting(
            &request,
            None,
            None,
            &sdp(None, &["trackID=0", "trackID=1"]),
            0,
            usize::MAX,
            |index, _| index == 1,
        )
        .unwrap();
        assert_eq!(plan.setups().len(), 1);
        assert_eq!(plan.setups()[0].media_index, 1);
        assert_eq!(plan.channels(0), Some((0, 1)));
        assert!(plan.skipped().is_empty());
    }

    #[test]
    fn a_body_that_is_not_an_sdp_is_invalid() {
        let request = url::Url::parse(REQUEST).unwrap();
        assert!(matches!(
            PlayPlan::from_describe(&request, None, None, "not an sdp", 0, usize::MAX),
            Err(Error::InvalidSdp(_))
        ));
    }

    #[test]
    fn channels_reports_each_setups_pair_and_none_past_the_end() {
        let plan = plan(None, None, &["trackID=0", "trackID=1"], 0).unwrap();
        assert_eq!(plan.channels(0), Some((0, 1)));
        assert_eq!(plan.channels(1), Some((2, 3)));
        assert_eq!(plan.channels(2), None);
    }

    #[test]
    fn channels_reports_the_pair_the_server_chose() {
        let mut plan = plan(None, None, &["trackID=0", "trackID=1"], 0).unwrap();
        plan.accept_setup(0, Some(&interleaved("RTP/AVP/TCP;interleaved=0-1")))
            .unwrap();
        plan.accept_setup(1, Some(&interleaved("RTP/AVP/TCP;interleaved=6-7")))
            .unwrap();
        assert_eq!(plan.channels(0), Some((0, 1)));
        assert_eq!(plan.channels(1), Some((6, 7)));
    }
}
