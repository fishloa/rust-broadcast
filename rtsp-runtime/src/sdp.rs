//! The one SDP session builder (RFC 4566 §5).
//!
//! A session description is an RTSP concern: it is the `Content-Type:
//! application/sdp` body of the `DESCRIBE` reply (RFC 2326 §10.2) and the
//! `ANNOUNCE` request (RFC 2326 §10.3). RFC 4566 §5 fixes the field order
//! (`v=`, `o=`, `s=`, `i=`, `u=`, `e=`, `p=`, the optional `c=`, `b=`, the
//! time description, session attributes, then each media description), so it
//! lives in the crate that speaks RTSP: a crate owning a container's payload
//! formats builds only the per-track media descriptions (`m=` with its
//! `a=rtpmap`/`a=fmtp`) and hands them over here.
//!
//! The renderer is `sdp-types`' `Session::write`, so the bytes are that
//! library's: one CRLF-terminated line per field, each `a=` on its own line,
//! and a `t=0 0` when the time description is empty.

use std::net::IpAddr;

use broadcast_common::sdp::{SdpAttribute, SdpMedia, SdpMediaType};

/// The `o=` line of a session description (RFC 4566 §5.2): the originator's session identity.
///
/// The user name is `-` (no user), the network type `IN`, and the address type follows `address`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionOrigin {
    /// `<sess-id>`: with `session_version`, makes the originator unique.
    pub session_id: u64,
    /// `<sess-version>`.
    pub session_version: u64,
    /// `<unicast-address>`: where the session was created.
    pub address: IpAddr,
}

impl SessionOrigin {
    /// An origin at `address` with the given session id and version.
    #[must_use]
    pub fn new(session_id: u64, session_version: u64, address: IpAddr) -> Self {
        Self {
            session_id,
            session_version,
            address,
        }
    }
}

/// A parsed session description (RFC 4566 §5): its session-level attributes and its media
/// sections, in wire order.
///
/// This is a deliberately lossy **view**, not a round-trip model: it has no serializer
/// ([`session_description`] builds a description from typed parts instead) and keeps only
/// the `a=` attributes (their name, value, order and unknown ones included) and each section's
/// `m=` media type, port, protocol and format list. Every other line is dropped: at session
/// level the origin (`o=`), session name (`s=`), `i=`, `u=`, `e=`, `p=`, connection (`c=`),
/// bandwidth (`b=`), time (`t=`, `r=`), zone (`z=`) and key (`k=`) lines; in a section its
/// port count (`m=video 5000/2`), `i=`, `c=`, `b=` and `k=`. A multicast session's `c=` address is
/// therefore not reachable through this type.
///
/// The parsing is `sdp-types`'; nothing of that library is exposed.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdpDescription {
    /// The session-level `a=` attributes.
    pub attributes: Vec<SdpAttribute>,
    /// The media sections.
    pub medias: Vec<SdpMedia>,
}

impl SdpDescription {
    /// Parses `sdp`.
    ///
    /// # Errors
    ///
    /// [`crate::Error::InvalidSdp`] when `sdp` is not a session description.
    ///
    /// Takes no limit: for bytes from outside use [`parse_limited`](Self::parse_limited).
    pub fn parse(sdp: &str) -> crate::Result<Self> {
        let session = sdp_types::Session::parse(sdp.as_bytes()).map_err(|e| {
            crate::Error::InvalidSdp(crate::error::SdpParseError::Parse(e.to_string()))
        })?;
        Ok(Self {
            attributes: session.attributes.iter().map(attribute_from_wire).collect(),
            medias: session
                .medias
                .iter()
                .map(media_from_wire)
                .collect::<crate::Result<_>>()?,
        })
    }

    /// Parses `sdp` when it is at most `max_bytes` long, before any of it is read.
    ///
    /// # Errors
    ///
    /// [`crate::Error::InvalidSdp`] with [`SdpParseError::TooLarge`](crate::error::SdpParseError::TooLarge)
    /// over the limit, and as for [`parse`](Self::parse).
    pub fn parse_limited(sdp: &str, max_bytes: usize) -> crate::Result<Self> {
        if sdp.len() > max_bytes {
            return Err(crate::Error::InvalidSdp(
                crate::error::SdpParseError::TooLarge {
                    limit: max_bytes,
                    size: sdp.len(),
                },
            ));
        }
        Self::parse(sdp)
    }

    /// The first session-level attribute called `name`: `Some(None)` for a property,
    /// `Some(Some(value))` for a valued one, `None` when absent.
    #[must_use]
    pub fn get_first_attribute_value(&self, name: &str) -> Option<Option<&str>> {
        self.attributes
            .iter()
            .find(|attribute| attribute.name == name)
            .map(|attribute| attribute.value.as_deref())
    }
}

fn attribute_from_wire(attribute: &sdp_types::Attribute) -> SdpAttribute {
    match &attribute.value {
        Some(value) => SdpAttribute::with_value(attribute.attribute.clone(), value.clone()),
        None => SdpAttribute::property(attribute.attribute.clone()),
    }
}

fn media_from_wire(media: &sdp_types::Media) -> crate::Result<SdpMedia> {
    let media_type = SdpMediaType::parse(&media.media)
        .map_err(|e| crate::Error::InvalidSdp(crate::error::SdpParseError::Parse(e.to_string())))?;
    let mut out = SdpMedia::rtp_avp(media_type, media.fmt.clone());
    out.port = media.port;
    out.protocol = media.proto.clone();
    out.attributes = media.attributes.iter().map(attribute_from_wire).collect();
    Ok(out)
}

fn media_to_wire(media: &SdpMedia) -> sdp_types::Media {
    let mut out = sdp_types::Media::new(
        sdp_types::MediaType::Video,
        media.port,
        sdp_types::TransportProto::RtpAvp,
        media.formats.clone(),
    );
    out.media = media.media_type.as_str().to_owned();
    out.proto = media.protocol.clone();
    for attribute in &media.attributes {
        out.add_attribute(match &attribute.value {
            Some(value) => sdp_types::Attribute::with_value(attribute.name.clone(), value.clone()),
            None => sdp_types::Attribute::new(attribute.name.clone()),
        });
    }
    out
}

/// Render a session description (RFC 4566 §5) over `medias`.
///
/// `origin` is the `o=` line, `connection` the address of the session-level `c=` line and `name`
/// the session name (`s=`). A caller that transmits elsewhere passes the address it transmits
/// to, so the address family is derived from the typed address and no CR, LF or space can reach
/// the line.
///
/// Fails only if the writer reports an IO error, or the bytes it produced are not UTF-8; the
/// latter is checked, never assumed lossily.
pub fn session_description(
    name: &str,
    origin: &SessionOrigin,
    connection: IpAddr,
    medias: &[SdpMedia],
) -> crate::Result<String> {
    let mut session = sdp_types::Session::new(
        sdp_types::Origin::with_ip_addr(origin.session_id, origin.session_version, origin.address),
        name,
    );
    session.set_connection(sdp_types::Connection::from_ip_addr(connection));
    session.medias = medias.iter().map(media_to_wire).collect();

    let mut out = Vec::new();
    session
        .write(&mut out)
        .map_err(|source| crate::Error::SdpWrite {
            what: "write",
            source,
        })?;
    String::from_utf8(out).map_err(|source| crate::Error::SdpWrite {
        what: "utf-8",
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, source),
    })
}
/// The `control` attribute value naming a session-less presentation's one
/// track: `trackID=0` (RFC 2326 Appendix C.1.1's `trackID` form).
pub const TRACK_CONTROL: &str = "trackID=0";

/// The track's own control URL: `base` with [`TRACK_CONTROL`] appended as a
/// final path segment (RFC 2326 §12.39 `control`, Appendix C.1.1).
///
/// Built with [`url::Url::path_segments_mut`], so a trailing slash never
/// doubles, an IPv6 host stays bracketed and the query is preserved. Fails for
/// a URL with no authority the segments can be set on — a cannot-be-a-base
/// URL such as `rtsp:cam`, which `Url::parse` accepts but which names no host
/// to dial.
pub fn control_url(base: &url::Url) -> crate::Result<String> {
    let mut url = base.clone();
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|()| crate::Error::InvalidUrl {
                what: "rtsp URL has no authority (expected rtsp://host[:port]/path)",
            })?;
        segments.pop_if_empty();
        segments.push(TRACK_CONTROL);
    }
    Ok(url.to_string())
}

/// Whether two URLs name the same server: scheme, host and port, a port left out being the
/// scheme's own.
pub(crate) fn same_authority(a: &url::Url, b: &url::Url) -> bool {
    fn port(url: &url::Url) -> u16 {
        url.port().unwrap_or(if url.scheme() == "rtsps" {
            crate::RTSPS_DEFAULT_PORT
        } else {
            crate::RTSP_DEFAULT_PORT
        })
    }
    a.scheme() == b.scheme() && a.host() == b.host() && port(a) == port(b)
}

/// Resolve a per-media / session `a=control` value to a SETUP URI (RFC 2326
/// §C.1.1): an aggregate control value (`"*"`) is an empty embedded URL that
/// inherits the whole base, and a missing value takes the base too (the RFC
/// names no other source for it); `base` is the Content-Base, else the
/// Content-Location, else the request URL, as the caller resolved it. Any other value is
/// joined onto `base` and kept only when it shares `request_url`'s authority
/// (scheme/host/port). Returns `None` when the joined URL crosses authorities.
pub fn resolve_control(
    request_url: &url::Url,
    base: &url::Url,
    control: Option<&str>,
) -> Option<String> {
    match control {
        None | Some("*") => Some(base.to_string()),
        Some(c) => base
            .join(c)
            .ok()
            .filter(|u| same_authority(request_url, u))
            .map(|u| u.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_limited_refuses_an_sdp_over_the_limit_before_reading_it() {
        let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\n";
        assert!(SdpDescription::parse_limited(sdp, sdp.len()).is_ok());
        assert!(matches!(
            SdpDescription::parse_limited(sdp, sdp.len() - 1),
            Err(crate::Error::InvalidSdp(
                crate::error::SdpParseError::TooLarge { limit, size }
            )) if limit == sdp.len() - 1 && size == sdp.len()
        ));
    }

    #[test]
    fn each_profile_allows_at_least_twenty_times_the_largest_real_sdp() {
        const LARGEST_FIXTURE: usize = 502;
        for profile in [
            broadcast_core::Profile::Embedded,
            broadcast_core::Profile::Device,
            broadcast_core::Profile::Server,
            broadcast_core::Profile::Headend,
        ] {
            let limit = crate::RtspLimits::for_profile(profile).max_sdp_bytes;
            assert!(limit >= 20 * LARGEST_FIXTURE, "{profile:?}");
        }
    }
    use url::Url;

    /// A media description built from a payload format's own attributes
    /// renders as one RTP/AVP section with those attributes in order, and the
    /// session it is announced in parses back to them.
    #[test]
    fn a_media_description_renders_its_attributes_in_wire_order() {
        let mut media = SdpMedia::rtp_avp(SdpMediaType::Video, "33");
        media.add_attribute_with_value("rtpmap", "33 MP2T/90000");
        media.add_attribute_with_value("control", TRACK_CONTROL);
        let sdp = session_description(
            "push",
            &SessionOrigin::new(0, 0, IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            &[media],
        )
        .expect("rendered");
        assert!(
            sdp.contains(
                "m=video 0 RTP/AVP 33\r\na=rtpmap:33 MP2T/90000\r\na=control:trackID=0\r\n"
            ),
            "{sdp}"
        );
        let parsed = SdpDescription::parse(&sdp).expect("parses back");
        assert_eq!(parsed.medias.len(), 1);
        assert_eq!(parsed.medias[0].formats, "33");
        assert_eq!(
            parsed.medias[0].get_first_attribute_value("control"),
            Some(Some(TRACK_CONTROL))
        );
    }

    #[test]
    fn a_missing_or_aggregate_control_takes_the_base_not_the_request_url() {
        let request = Url::parse("rtsp://cam/redirecting").unwrap();
        let base = Url::parse("rtsp://cam/real/base/").unwrap();
        assert_eq!(
            resolve_control(&request, &base, None).unwrap(),
            base.to_string()
        );
        assert_eq!(
            resolve_control(&request, &base, Some("*")).unwrap(),
            base.to_string()
        );
        assert_eq!(
            resolve_control(&request, &base, Some("trackID=1")).unwrap(),
            "rtsp://cam/real/base/trackID=1"
        );
    }

    #[test]
    fn control_helper_aggregate_or_missing() {
        let base = Url::parse("rtsp://cam/base").unwrap();
        assert_eq!(
            resolve_control(&base, &base, None).unwrap(),
            base.to_string()
        );
        assert_eq!(
            resolve_control(&base, &base, Some("*")).unwrap(),
            base.to_string()
        );
    }

    fn video() -> SdpMedia {
        let mut media = SdpMedia::rtp_avp(SdpMediaType::Video, "96");
        media.add_attribute_with_value("control", "streamid=0");
        media.add_attribute_with_value("rtpmap", "96 H264/90000");
        media.add_attribute_with_value("fmtp", "96 packetization-mode=1");
        media
    }

    fn audio() -> SdpMedia {
        let mut media = SdpMedia::rtp_avp(SdpMediaType::Audio, "97");
        media.add_attribute_with_value("control", "streamid=1");
        media.add_attribute_with_value("rtpmap", "97 MPEG4-GENERIC/48000/2");
        media
    }

    #[test]
    fn a_built_session_description_carries_every_field_and_parses_back() {
        let sdp = session_description(
            "cam",
            &SessionOrigin::new(0, 0, IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            &[video(), audio()],
        )
        .expect("rendered");

        let expected = "v=0\r\n\
                        o=- 0 0 IN IP4 127.0.0.1\r\n\
                        s=cam\r\n\
                        c=IN IP4 127.0.0.1\r\n\
                        t=0 0\r\n\
                        m=video 0 RTP/AVP 96\r\n\
                        a=control:streamid=0\r\n\
                        a=rtpmap:96 H264/90000\r\n\
                        a=fmtp:96 packetization-mode=1\r\n\
                        m=audio 0 RTP/AVP 97\r\n\
                        a=control:streamid=1\r\n\
                        a=rtpmap:97 MPEG4-GENERIC/48000/2\r\n";
        assert_eq!(sdp, expected);

        let parsed = SdpDescription::parse(&sdp).expect("the rendered SDP parses back");
        assert_eq!(parsed.medias, vec![video(), audio()]);
    }

    #[test]
    fn an_explicit_default_port_on_a_control_url_stays_on_the_request_authority() {
        let request = Url::parse("rtsp://h/a").unwrap();
        assert_eq!(
            resolve_control(&request, &request, Some("rtsp://h:554/b")).as_deref(),
            Some("rtsp://h:554/b")
        );
        let request = Url::parse("rtsps://h/a").unwrap();
        assert_eq!(
            resolve_control(&request, &request, Some("rtsps://h:322/b")).as_deref(),
            Some("rtsps://h:322/b")
        );
    }

    #[test]
    fn a_control_url_on_the_other_schemes_default_port_crosses_authority() {
        let request = Url::parse("rtsp://h/a").unwrap();
        assert_eq!(
            resolve_control(&request, &request, Some("rtsp://h:322/b")),
            None
        );
        let request = Url::parse("rtsps://h/a").unwrap();
        assert_eq!(
            resolve_control(&request, &request, Some("rtsps://h:554/b")),
            None
        );
    }
}
