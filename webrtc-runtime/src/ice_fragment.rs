//! Trickle-ICE and ICE-restart SDP fragments (RFC 8840 §4.4, RFC 9725 §4.3):
//! the `application/trickle-ice-sdpfrag` body a `PATCH` carries, what a
//! session accepts from it, and the ICE-restart answer fragment.
//!
//! A fragment carries no session header lines (`v=`/`o=`/`s=`/`t=`), so
//! [`parse_fragment`] prepends the prelude [`crate::sdp::fragment_prelude`]
//! renders and parses the result as one session. A trickle PATCH adds
//! candidates or closes gathering ([`validate_trickle`]); a PATCH with
//! `If-Match: *` restarts ICE ([`validate_restart`]), and [`plan_restart`]
//! works out the whole change — the peer's new credentials, this side's new
//! ones and the answer fragment — before anything is applied.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use broadcast_common::sdp::{SdpMedia, SdpMediaType};

use crate::error::Error;
use crate::sdp::{
    AnswerCodec, AnswerTransport, Direction, LocalMediaIdentity, fragment_prelude, restart_answer,
};

/// The `m=` section a restart fragment carries describes no format: RFC 3264
/// §5.1's port for a stream that is not at its final address.
const HOLD_PORT: u16 = 9;

/// The payload type a restart fragment's `m=` section names, when the
/// fragment itself carries none (RFC 3264 §5.1's payload type for no media).
const HOLD_PAYLOAD_TYPE: u8 = 0;

/// A restart fragment carries no `a=fingerprint`, so this value never
/// reaches one; it is [`restart_answer`]'s own neutral placeholder.
const RESTART_FRAGMENT_FINGERPRINT: &str = "";

/// The transport-protocol token a restart fragment's `m=` section names
/// (RFC 8842 §9.2's SDP token for DTLS-SRTP).
const HOLD_TRANSPORT_PROTOCOL: &str = "UDP/TLS/RTP/SAVPF";

/// Length of a locally generated ICE `ufrag` (RFC 8445 §5.4 asks for at
/// least 24 bits of randomness) — what [`plan_restart`] asks its token
/// source for.
pub const ICE_UFRAG_LEN: usize = 8;

/// Length of a locally generated ICE `pwd` (RFC 8445 §5.4 asks for at least
/// 128 bits of randomness) — what [`plan_restart`] asks its token source for.
pub const ICE_PWD_LEN: usize = 24;

/// Longest `ice-ufrag` and longest `ice-pwd` a peer may signal
/// (RFC 8839 §5.4: `4*256ice-char` and `22*256ice-char`).
pub const MAX_ICE_CREDENTIAL_CHARS: usize = 256;

/// The ICE information of a fragment (RFC 8840 §4.4): the candidates to add,
/// the end-of-candidates marker, and the generation (the ICE credentials)
/// they belong to.
///
/// The default value names no generation and adds nothing — what a fragment
/// carrying only an `a=end-of-candidates` parses to.
#[derive(Default, Clone, PartialEq, Eq)]
pub struct IceFragment {
    /// The fragment's `a=ice-ufrag`, if it carries one.
    pub ufrag: Option<String>,
    /// The fragment's `a=ice-pwd`, if it carries one (never rendered by
    /// `Debug`).
    pub pwd: Option<String>,
    /// Every `a=candidate` attribute body, session level first, then each
    /// media section's, in the order they appear.
    pub candidates: Vec<String>,
    /// True when the fragment carries an `a=end-of-candidates`.
    pub end_of_candidates: bool,
}

/// Manual `Debug`: the ICE password never renders (#1142).
impl core::fmt::Debug for IceFragment {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("IceFragment")
            .field("ufrag", &self.ufrag)
            .field("pwd", &self.pwd.as_ref().map(|_| "<redacted>"))
            .field("candidates", &self.candidates)
            .field("end_of_candidates", &self.end_of_candidates)
            .finish()
    }
}

/// Parses a Trickle ICE SDP fragment (RFC 8840 §4.4) with `sdp-types`. The
/// first `a=ice-ufrag`/`a=ice-pwd` anywhere in the fragment wins (a later
/// media-level duplicate names the same generation, never replaces it).
pub fn parse_fragment(body: &[u8]) -> Result<IceFragment, Error> {
    let text = core::str::from_utf8(body).map_err(|_| invalid("fragment is not UTF-8"))?;
    let mut doc = fragment_prelude()?.into_bytes();
    for line in text.lines().filter(|line| !line.is_empty()) {
        doc.extend_from_slice(line.as_bytes());
        doc.extend_from_slice(b"\r\n");
    }
    let session =
        sdp_types::Session::parse(&doc).map_err(|e| invalid(&format!("parse fragment: {e}")))?;
    let mut out = IceFragment::default();
    let attributes = session
        .attributes
        .iter()
        .chain(session.medias.iter().flat_map(|m| m.attributes.iter()));
    for a in attributes {
        match (a.attribute.as_str(), a.value.as_deref()) {
            ("candidate", Some(v)) => out.candidates.push(v.to_string()),
            ("ice-ufrag", Some(v)) if out.ufrag.is_none() => out.ufrag = Some(v.to_string()),
            ("ice-pwd", Some(v)) if out.pwd.is_none() => out.pwd = Some(v.to_string()),
            ("end-of-candidates", _) => out.end_of_candidates = true,
            _ => {}
        }
    }
    Ok(out)
}

/// Whether `fragment` is an acceptable trickle update for a session whose
/// ICE generation is `remote_ufrag` (RFC 9725 §4.3): it must name that
/// generation (or none) and carry at least one candidate or close gathering.
pub fn validate_trickle(fragment: &IceFragment, remote_ufrag: &str) -> Result<(), Error> {
    if let Some(u) = &fragment.ufrag
        && u != remote_ufrag
    {
        return Err(invalid(&format!(
            "fragment ice-ufrag {u:?} is not this session's ICE generation"
        )));
    }
    if fragment.candidates.is_empty() && !fragment.end_of_candidates {
        return Err(invalid(
            "fragment carries no candidate and no end-of-candidates",
        ));
    }
    Ok(())
}

/// The credentials an ICE-restart fragment (RFC 9725 §4.3.2) must carry: the
/// peer's new `(ice-ufrag, ice-pwd)`, which must differ from its current
/// ufrag — otherwise nothing restarted. An empty credential, or one over
/// [`MAX_ICE_CREDENTIAL_CHARS`], is refused
/// because the transport would refuse it after the `200` has gone out
/// (RFC 9725 §4.3.3: an unsatisfiable restart is an error, never an
/// acknowledgement the media task then drops).
pub fn validate_restart(
    fragment: &IceFragment,
    current_remote_ufrag: &str,
) -> Result<(String, String), Error> {
    match (&fragment.ufrag, &fragment.pwd) {
        (Some(u), Some(p)) if u.is_empty() || p.is_empty() => Err(invalid(
            "restart fragment has an empty ice-ufrag or ice-pwd",
        )),
        (Some(u), Some(p))
            if u.len() > MAX_ICE_CREDENTIAL_CHARS || p.len() > MAX_ICE_CREDENTIAL_CHARS =>
        {
            Err(invalid(
                "restart fragment has an ice-ufrag or ice-pwd over 256 characters (RFC 8839 section 5.4)",
            ))
        }
        (Some(u), Some(p)) if u != current_remote_ufrag => Ok((u.clone(), p.clone())),
        (Some(_), Some(_)) => Err(invalid("restart fragment reuses the current ice-ufrag")),
        _ => Err(invalid("restart fragment needs both ice-ufrag and ice-pwd")),
    }
}

/// Renders the ICE-restart answer fragment (RFC 9725 §4.3.2: this side's new
/// credentials and its candidates, as an RFC 8840 §4.4
/// `application/trickle-ice-sdpfrag` body), through
/// [`crate::sdp::restart_answer`].
pub fn render_restart_fragment(
    ufrag: &str,
    pwd: &str,
    candidates: &[String],
) -> Result<String, Error> {
    let codec = AnswerCodec {
        direction: Direction::Send,
        transport: AnswerTransport {
            offer: {
                let mut media = SdpMedia::rtp_avp(SdpMediaType::Video, "");
                media.port = HOLD_PORT;
                media.protocol = HOLD_TRANSPORT_PROTOCOL.to_string();
                media
            },
            payload_type: HOLD_PAYLOAD_TYPE,
        },
        codec_attributes: Vec::new(),
    };
    restart_answer(
        LocalMediaIdentity {
            ice_ufrag: ufrag,
            ice_pwd: pwd,
            fingerprint: RESTART_FRAGMENT_FINGERPRINT,
        },
        &codec,
        candidates,
    )
}

/// The four credentials of an ICE restart: this side's new pair and the
/// peer's new pair.
#[derive(Clone, PartialEq, Eq)]
pub struct IceRestart {
    /// This side's new `ice-ufrag`.
    pub local_ufrag: String,
    /// This side's new `ice-pwd`.
    local_pwd: String,
    /// The peer's new `ice-ufrag`.
    pub remote_ufrag: String,
    /// The peer's new `ice-pwd`.
    remote_pwd: String,
}

impl IceRestart {
    /// This side's new `ice-pwd`.
    #[must_use]
    pub fn local_pwd(&self) -> &str {
        &self.local_pwd
    }

    /// The peer's new `ice-pwd`.
    #[must_use]
    pub fn remote_pwd(&self) -> &str {
        &self.remote_pwd
    }
}

/// Manual `Debug`: the ICE passwords never render (#1142).
impl core::fmt::Debug for IceRestart {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("IceRestart")
            .field("local_ufrag", &self.local_ufrag)
            .field("local_pwd", &"<redacted>")
            .field("remote_ufrag", &self.remote_ufrag)
            .field("remote_pwd", &"<redacted>")
            .finish()
    }
}

/// An ICE restart worked out from a `PATCH`, not yet applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartPlan {
    /// The credentials to install once the answer is sent.
    pub restart: IceRestart,
    /// The peer's candidates the same fragment carried, to add after the
    /// new credentials are in force.
    pub candidates: Vec<String>,
    /// The `200` body: this side's new credentials and candidates.
    pub answer: String,
}

/// Plans an ICE restart from the client's fragment: validates it, takes
/// this side's new `ice-ufrag`/`ice-pwd` from `token` (a random-token source
/// of the given length) and renders the answer fragment.
pub fn plan_restart(
    fragment: &[u8],
    current_remote_ufrag: &str,
    local_candidates: &[String],
    token: impl Fn(usize) -> String,
) -> Result<RestartPlan, Error> {
    let parsed = parse_fragment(fragment)?;
    let (remote_ufrag, remote_pwd) = validate_restart(&parsed, current_remote_ufrag)?;
    let local_ufrag = token(ICE_UFRAG_LEN);
    let local_pwd = token(ICE_PWD_LEN);
    let answer = render_restart_fragment(&local_ufrag, &local_pwd, local_candidates)?;
    Ok(RestartPlan {
        restart: IceRestart {
            local_ufrag,
            local_pwd,
            remote_ufrag,
            remote_pwd,
        },
        candidates: parsed.candidates,
        answer,
    })
}

fn invalid(reason: &str) -> Error {
    Error::InvalidSdpFragment {
        reason: reason.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PWD: &str = "newpwd0123456789abcdefghijk";

    fn fragment_of(candidates: &[&str], end: bool) -> IceFragment {
        IceFragment {
            candidates: candidates.iter().map(|c| c.to_string()).collect(),
            end_of_candidates: end,
            ..Default::default()
        }
    }

    /// A real RFC 8840 §4.4 fragment (session-level credentials, a media
    /// section, two candidates and the end marker) yields its candidates,
    /// generation and marker; another generation and an empty fragment are
    /// refused, and a non-UTF-8 body never parses.
    #[test]
    fn a_trickle_fragment_yields_its_candidates_generation_and_end_marker() {
        let body = b"a=ice-ufrag:EsAw\r\na=ice-pwd:P2uYro0UCOQ4zxjKXaWCBui1\r\n\
            m=audio 9 RTP/AVP 0\r\na=mid:0\r\n\
            a=candidate:1 1 udp 2130706431 192.0.2.1 5000 typ host\r\n\
            a=candidate:2 1 udp 1694498815 198.51.100.7 6000 typ srflx raddr 192.0.2.1 rport 5000\r\n\
            a=end-of-candidates\r\n";
        let f = parse_fragment(body).expect("an RFC 8840 section 4.4 fragment parses");
        assert_eq!(f.ufrag.as_deref(), Some("EsAw"));
        assert_eq!(f.pwd.as_deref(), Some("P2uYro0UCOQ4zxjKXaWCBui1"));
        assert_eq!(f.candidates.len(), 2);
        assert!(f.candidates[0].starts_with("1 1 udp 2130706431 192.0.2.1 5000"));
        assert!(f.end_of_candidates);
        assert!(validate_trickle(&f, "EsAw").is_ok());
        assert!(validate_trickle(&f, "other").is_err());
        let empty =
            parse_fragment(b"a=ice-pwd:x\r\n").expect("a fragment naming no candidate parses");
        assert!(validate_trickle(&empty, "x").is_err());
        assert!(parse_fragment(&[0xff, 0xfe]).is_err());
    }

    /// Session-level credentials come first; a later media-level duplicate
    /// must not replace them (RFC 8840 §4.4: the first generation wins).
    #[test]
    fn a_fragment_keeps_the_first_ice_credentials() {
        let body = b"a=ice-ufrag:first\r\na=ice-pwd:firstpwd\r\n\
            m=video 9 UDP/TLS/RTP/SAVPF 96\r\na=ice-ufrag:second\r\na=ice-pwd:secondpwd\r\n";
        let parsed = parse_fragment(body).expect("a fragment parses");
        assert_eq!(parsed.ufrag.as_deref(), Some("first"));
        assert_eq!(parsed.pwd.as_deref(), Some("firstpwd"));
    }

    /// A trickle update needs a candidate or an end-of-candidates marker, and
    /// either alone is valid (RFC 8840 §4.4).
    #[test]
    fn validate_trickle_accepts_a_candidate_or_an_end_marker() {
        let candidate = fragment_of(&["1 1 udp 2130706431 192.0.2.1 5000 typ host"], false);
        assert!(validate_trickle(&candidate, "gen").is_ok());
        assert!(validate_trickle(&fragment_of(&[], true), "gen").is_ok());
        assert!(validate_trickle(&fragment_of(&[], false), "gen").is_err());
    }

    /// The transport refuses an empty remote credential, so the restart is
    /// refused up front; the local credentials are long enough that the ICE
    /// agent never refuses them (RFC 8445 §5.4).
    #[test]
    fn restart_validation_rejects_what_the_transport_would_refuse() {
        let frag = |u: &str, p: &str| IceFragment {
            ufrag: Some(u.to_string()),
            pwd: Some(p.to_string()),
            ..Default::default()
        };
        let pwd = "pwdpwdpwdpwdpwdpwdpwdp";
        assert!(validate_restart(&frag("", pwd), "old").is_err());
        assert!(validate_restart(&frag("new", ""), "old").is_err());
        assert_eq!(
            validate_restart(&frag("new", pwd), "old").expect("a real restart"),
            ("new".to_string(), pwd.to_string())
        );
        const { assert!(ICE_UFRAG_LEN * 8 >= 24 && ICE_PWD_LEN * 8 >= 128) };
        assert!(
            validate_restart(&frag("old", pwd), "old").is_err(),
            "reusing the current ufrag restarts nothing"
        );
    }

    /// A planned restart carries the peer's new credentials, its candidates
    /// and this side's answer fragment, and neither password reaches `Debug`.
    #[test]
    fn plan_restart_renders_the_answer_and_hides_the_passwords() {
        let fragment = format!(
            "a=ice-ufrag:newufrag\r\na=ice-pwd:{PWD}\r\n\
             a=candidate:1 1 udp 2130706431 192.0.2.1 5000 typ host\r\n"
        );
        let local = ["0 1 udp 1694498815 127.0.0.1 54321 typ srflx".to_string()];
        let plan = plan_restart(fragment.as_bytes(), "oldufrag", &local, |len| {
            "k".repeat(len)
        })
        .expect("a valid restart plans");
        assert_eq!(plan.restart.remote_ufrag, "newufrag");
        assert_eq!(plan.restart.remote_pwd(), PWD);
        assert_eq!(plan.restart.local_ufrag, "k".repeat(ICE_UFRAG_LEN));
        assert_eq!(plan.restart.local_pwd(), "k".repeat(ICE_PWD_LEN));
        assert_eq!(plan.candidates.len(), 1);
        assert!(plan.answer.contains("a=ice-ufrag:kkkkkkkk\r\n"));
        assert!(plan.answer.contains(&local[0]));
        assert!(
            !plan.answer.contains("v=0"),
            "a fragment carries no prelude"
        );
        assert!(!plan.restart.local_pwd().contains('<'));
        let text = format!("{:?}{:?}", plan.restart, fragment_of(&[], false));
        assert!(!text.contains("k".repeat(ICE_PWD_LEN).as_str()), "{text}");
    }

    /// A restart naming the session's current generation, or missing a
    /// credential, is refused before any answer is rendered.
    #[test]
    fn plan_restart_refuses_a_stale_or_incomplete_fragment() {
        let same = format!("a=ice-ufrag:oldufrag\r\na=ice-pwd:{PWD}\r\n");
        let token = |len: usize| "k".repeat(len);
        assert!(plan_restart(same.as_bytes(), "oldufrag", &[], token).is_err());
        assert!(plan_restart(b"a=ice-ufrag:new\r\n", "old", &[], token).is_err());
    }

    #[test]
    fn a_restart_credential_over_256_characters_is_refused() {
        let restart = |ufrag: usize, pwd: usize| {
            let fragment = IceFragment {
                ufrag: Some("u".repeat(ufrag)),
                pwd: Some("p".repeat(pwd)),
                ..IceFragment::default()
            };
            validate_restart(&fragment, "old")
        };
        assert!(restart(256, 256).is_ok());
        assert!(restart(257, 24).is_err());
        assert!(restart(4, 257).is_err());
    }
}
