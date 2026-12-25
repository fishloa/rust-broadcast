//! Issue #5152: a server offering `qop="auth,auth-int"` (RFC 7616 §3.3) must be answered with a
//! response the server can verify, whether or not the request carries a body.
//!
//! The oracle below is written from RFC 7616 §3.4.2-§3.4.3 and RFC 2617 §3.2.2.1 and shares no
//! code with `http-auth`; its constants were produced independently with python's `hashlib`.

use broadcast_auth::{Authenticator, Credentials, Error, RequestContext};
use http_auth::ChallengeParser;
use md5::Md5;
use sha2::{Digest, Sha256, Sha512_256};

const USER: &str = "Mufasa";
const PASSWORD: &str = "Circle of Life";
const REALM: &str = "r@example.org";
const NONCE: &str = "n0nce";

#[derive(Clone, Copy)]
enum Alg {
    Md5,
    Sha256,
    Sha512Trunc256,
}

impl Alg {
    fn token(self) -> &'static str {
        match self {
            Alg::Md5 => "MD5",
            Alg::Sha256 => "SHA-256",
            Alg::Sha512Trunc256 => "SHA-512-256",
        }
    }

    fn h(self, data: &[u8]) -> String {
        match self {
            Alg::Md5 => hex(&Md5::digest(data)),
            Alg::Sha256 => hex(&Sha256::digest(data)),
            Alg::Sha512Trunc256 => hex(&Sha512_256::digest(data)),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn digest_response(
    alg: Alg,
    qop: &str,
    body: &[u8],
    method: &str,
    uri: &str,
    nc: &str,
    cnonce: &str,
) -> String {
    let a1 = alg.h(format!("{USER}:{REALM}:{PASSWORD}").as_bytes());
    let mut a2_input = format!("{method}:{uri}").into_bytes();
    if qop == "auth-int" {
        a2_input.extend_from_slice(format!(":{}", alg.h(body)).as_bytes());
    }
    let a2 = alg.h(&a2_input);
    alg.h(format!("{a1}:{NONCE}:{nc}:{cnonce}:{qop}:{a2}").as_bytes())
}

const SDP: &[u8] = b"v=0\r\ns=x\r\n";

struct Vector {
    alg: Alg,
    qop: &'static str,
    body: &'static [u8],
    response: &'static str,
}

const VECTORS: &[Vector] = &[
    Vector {
        alg: Alg::Md5,
        qop: "auth",
        body: b"",
        response: "5729516d1f53f27bb530d7c2b636c09c",
    },
    Vector {
        alg: Alg::Md5,
        qop: "auth-int",
        body: b"",
        response: "8963a58c29b5ca2d2e0356b42075f49c",
    },
    Vector {
        alg: Alg::Md5,
        qop: "auth-int",
        body: SDP,
        response: "01b8251f092de3647b658f57b78b81b5",
    },
    Vector {
        alg: Alg::Sha256,
        qop: "auth",
        body: b"",
        response: "507ef1e0dd163e982d5988ac89776e885f87383e4f803b942c6dc1436f630921",
    },
    Vector {
        alg: Alg::Sha256,
        qop: "auth-int",
        body: b"",
        response: "885a2f52cd4ff7cbf13e6e423bb2e763daa45e3a103868abdfbfc51c48884936",
    },
    Vector {
        alg: Alg::Sha256,
        qop: "auth-int",
        body: SDP,
        response: "4d77485339537d1bb81a714e86260edf1893bcebffbd896c7aab3afc76bed12b",
    },
    Vector {
        alg: Alg::Sha512Trunc256,
        qop: "auth-int",
        body: b"",
        response: "150c0411ea8cc2ffe99f657577920d00fa8f2b9163dc87d71dcfaafbb60a688f",
    },
    Vector {
        alg: Alg::Sha512Trunc256,
        qop: "auth-int",
        body: SDP,
        response: "c9a339872aa5c330f7da75e37360e888f90168c3d0dfeb7b974b99a061f40224",
    },
];

#[test]
fn oracle_matches_independent_python_values() {
    for v in VECTORS {
        assert_eq!(
            digest_response(v.alg, v.qop, v.body, "POST", "/a", "00000001", "cnonce1"),
            v.response,
            "{} {} body {:?}",
            v.alg.token(),
            v.qop,
            v.body
        );
    }
}

fn challenge(alg: Alg, qop: &str) -> String {
    format!(
        "Digest realm=\"{REALM}\", nonce=\"{NONCE}\", qop=\"{qop}\", algorithm={}",
        alg.token()
    )
}

fn answer(alg: Alg, qop_offer: &str, ctx: &RequestContext<'_>) -> Result<Answer, Error> {
    let mut auth = Authenticator::from_challenge(
        &challenge(alg, qop_offer),
        Credentials::Digest {
            username: USER.into(),
            password: PASSWORD.into(),
        },
    )?;
    let header = auth.authorization(ctx)?;
    let parsed = ChallengeParser::new(&header)
        .next()
        .expect("one challenge-shaped list")
        .expect("parses");
    let get = |name: &str| {
        parsed
            .params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.to_unescaped())
            .unwrap_or_else(|| panic!("{name} missing in {header}"))
    };
    Ok(Answer {
        qop: get("qop"),
        nc: get("nc"),
        cnonce: get("cnonce"),
        response: get("response"),
    })
}

struct Answer {
    qop: String,
    nc: String,
    cnonce: String,
    response: String,
}

fn verifies(alg: Alg, a: &Answer, body: &[u8], method: &str, uri: &str) -> bool {
    digest_response(alg, &a.qop, body, method, uri, &a.nc, &a.cnonce) == a.response
}

const ALGS: [Alg; 3] = [Alg::Md5, Alg::Sha256, Alg::Sha512Trunc256];

#[test]
fn auth_is_answered_when_auth_and_auth_int_are_offered_without_a_body() {
    for alg in ALGS {
        let ctx = RequestContext::new("DESCRIBE", "rtsp://c/live");
        let a = answer(alg, "auth,auth-int", &ctx).unwrap();
        assert_eq!(a.qop, "auth", "{}", alg.token());
        assert!(
            verifies(alg, &a, b"", "DESCRIBE", "rtsp://c/live"),
            "{}",
            alg.token()
        );
    }
}

#[test]
fn auth_is_answered_when_auth_and_auth_int_are_offered_with_a_body() {
    for alg in ALGS {
        let ctx = RequestContext::new("ANNOUNCE", "rtsp://c/live").with_body(SDP);
        let a = answer(alg, "auth,auth-int", &ctx).unwrap();
        assert_eq!(a.qop, "auth", "{}", alg.token());
        assert!(
            verifies(alg, &a, SDP, "ANNOUNCE", "rtsp://c/live"),
            "{}",
            alg.token()
        );
    }
}

#[test]
fn auth_int_alone_is_answered_correctly_for_an_empty_and_a_non_empty_body() {
    for alg in ALGS {
        for body in [&b""[..], SDP] {
            let ctx = RequestContext::new("PUT", "/seg").with_body(body);
            let a = answer(alg, "auth-int", &ctx).unwrap();
            assert_eq!(a.qop, "auth-int");
            assert!(
                verifies(alg, &a, body, "PUT", "/seg"),
                "{} {body:?}",
                alg.token()
            );
        }
    }
}

#[test]
fn auth_int_alone_treats_an_absent_body_as_empty() {
    for alg in ALGS {
        let mut ctx = RequestContext::new("GET", "/x");
        ctx.body = None;
        let a = answer(alg, "auth-int", &ctx).unwrap();
        assert!(verifies(alg, &a, b"", "GET", "/x"), "{}", alg.token());
    }
}

#[test]
fn auth_alone_ignores_the_body() {
    for alg in ALGS {
        let ctx = RequestContext::new("POST", "/a").with_body(SDP);
        let a = answer(alg, "auth", &ctx).unwrap();
        assert_eq!(a.qop, "auth");
        assert!(verifies(alg, &a, b"", "POST", "/a"), "{}", alg.token());
    }
}
