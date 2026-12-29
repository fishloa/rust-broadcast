//! The answer to one request, RTSP 1.0 or 2.0 in one shape: status, body, headers the host acts
//! on, the negotiated transport, the RTP-Info and the control URIs.

use std::boxed::Box;
use std::string::String;
use std::vec::Vec;

use url::Url;

use super::version::RtspWithheld;

/// The aggregate control URI and the control URI of each setup of a description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoControls {
    /// The aggregate control URI.
    pub aggregate: Url,
    /// One per setup of the plan, in `setups()` order: `None` when the control is not on this
    /// server.
    pub streams: Vec<Option<Url>>,
}

/// The answer to the request that was out.
pub struct AutoAnswer {
    pub(super) method: crate::Method,
    pub(super) status: crate::StatusCode,
    pub(super) body: Vec<u8>,
    pub(super) location: Option<String>,
    pub(super) content_base: Option<String>,
    pub(super) challenge: Option<String>,
    pub(super) withheld: Option<RtspWithheld>,
    pub(super) rtp_info: Vec<crate::RtpInfoEntry>,
    pub(super) transport: Option<crate::Transport>,
    pub(super) v2: Option<Box<crate::v2::Answer>>,
}

impl AutoAnswer {
    /// The method that was asked.
    #[must_use]
    pub fn method(&self) -> crate::Method {
        self.method.clone()
    }

    /// The status.
    #[must_use]
    pub const fn status(&self) -> crate::StatusCode {
        self.status
    }

    /// The body.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The `Location` of a redirect.
    #[must_use]
    pub fn location(&self) -> Option<&str> {
        self.location.as_deref()
    }

    /// The `Content-Base` (1.0) or the control URI of the description (2.0).
    #[must_use]
    pub fn content_base(&self) -> Option<&str> {
        self.content_base.as_deref()
    }

    /// The `WWW-Authenticate` challenge of a 401.
    #[must_use]
    pub fn challenge(&self) -> Option<&str> {
        self.challenge.as_deref()
    }

    /// Why the 2.0 engine did not send credentials the pull holds, when it refused to.
    #[must_use]
    pub const fn withheld(&self) -> Option<RtspWithheld> {
        self.withheld
    }

    /// The `RTP-Info` of a `PLAY` answer, in the 1.0 form for both versions.
    #[must_use]
    pub fn rtp_info(&self) -> &[crate::RtpInfoEntry] {
        &self.rtp_info
    }

    /// The transport the server chose for a `SETUP` answer, as a 1.0 `Transport` for both versions.
    #[must_use]
    pub fn transport(&self) -> Option<crate::Transport> {
        if let Some(transport) = &self.transport {
            return Some(transport.clone());
        }
        let v2 = self.v2.as_ref()?;
        let Some(crate::v2::Route::Interleaved(channels)) =
            v2.transport().map(crate::v2::TransportSpec::route)
        else {
            return None;
        };
        let rtp = channels.rtp();
        let rtcp = channels.rtcp().unwrap_or_else(|| rtp.wrapping_add(1));
        let spec = crate::transport::TransportSpec {
            lower_transport: Some(crate::LowerTransport::Tcp),
            interleaved: Some((rtp, rtcp)),
            ..Default::default()
        };
        Some(crate::Transport::single(spec))
    }

    /// The aggregate control URI of the description and the control URI of each setup of `plan` (in
    /// its order); `None` for a media section whose control is not on this server.
    #[must_use]
    pub fn controls(
        &self,
        plan: &crate::PlayPlan,
        request_url: &Url,
        max_sdp_bytes: usize,
    ) -> Option<AutoControls> {
        if let Some(v2) = &self.v2 {
            let text = core::str::from_utf8(self.body()).ok()?;
            let description =
                crate::sdp::SdpDescription::parse_limited(text, max_sdp_bytes).ok()?;
            let aggregate = v2
                .control_uri(description.get_first_attribute_value("control").flatten())
                .unwrap_or_else(|| request_url.clone());
            let streams = plan
                .setups()
                .iter()
                .map(|setup| {
                    let control = description
                        .medias
                        .get(setup.media_index)
                        .and_then(|media| media.get_first_attribute_value("control").flatten());
                    v2.control_uri(control)
                })
                .collect();
            return Some(AutoControls { aggregate, streams });
        }
        let aggregate = Url::parse(plan.play_uri()).ok()?;
        let streams = plan
            .setups()
            .iter()
            .map(|setup| Url::parse(&setup.control).ok())
            .collect();
        Some(AutoControls { aggregate, streams })
    }
}

impl core::fmt::Debug for AutoAnswer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AutoAnswer")
            .field("method", &self.method)
            .field("status", &self.status)
            .field("body_len", &self.body.len())
            .field("is_2_0", &self.v2.is_some())
            .finish()
    }
}
