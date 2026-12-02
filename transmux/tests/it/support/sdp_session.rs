//! The session description over a packetised media's SDP media sections.
//!
//! transmux describes payload formats only (RFC 6184 §8.1, RFC 3640 §4.1): the
//! session-level lines are the RTSP crate's job, so the tests that need the
//! whole document assemble it here with that one builder. `o=`/`c=` name the
//! loopback, the session name is `transmux RTP`.

use std::net::IpAddr;

use broadcast_common::sdp::SdpMedia;

/// `"transmux RTP"` — the session name the tests' session description carries.
pub const SESSION_NAME: &str = "transmux RTP";

/// Render `out`'s media sections as a session description whose `c=` names
/// `connection` (RFC 4566 §5.7).
pub fn session(medias: Vec<SdpMedia>, connection: IpAddr) -> String {
    let origin =
        rtsp_runtime::sdp::SessionOrigin::new(0, 0, IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    rtsp_runtime::sdp::session_description(SESSION_NAME, &origin, connection, &medias)
        .expect("render the SDP session description")
}

/// The media sections of the session description `text`.
pub fn medias(text: &str) -> Vec<SdpMedia> {
    rtsp_runtime::sdp::SdpDescription::parse(text)
        .expect("valid SDP")
        .medias
}

/// The media sections `wire` (an `sdp-types` parse, the oracle) holds.
pub fn medias_of_wire(wire: &sdp_types::Session) -> Vec<SdpMedia> {
    let mut text = Vec::new();
    wire.write(&mut text).expect("write the parsed session");
    medias(std::str::from_utf8(&text).expect("a written session is UTF-8"))
}

/// Render `out`'s media sections as a session description with the loopback
/// `c=` line, the shape every RTP test that inspects the document expects.
pub fn local_session(medias: Vec<SdpMedia>) -> String {
    session(medias, IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
}
