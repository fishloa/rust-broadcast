//! A response before it is written.

use broadcast_auth::AuthResult;
use rtsp_types::headers::{self, HeaderName as WireName};
use rtsp_types::{Message, Response, Version};

use super::answer::{Body, Headers};
use super::connection::Echo;
use super::event::SessionHandle;
use crate::v2::value::Unprinted;
use crate::v2::{Date, HeaderError, LastModified, Refusal, SessionState, Validators};
use crate::{Method, StatusCode};

const TEXT_PLAIN: &str = "text/plain";
const LIST_JOINT: &str = ", ";

/// Every method a client may send (§13, Table 7).
const METHODS: [Method; 8] = [
    Method::Describe,
    Method::GetParameter,
    Method::Options,
    Method::Pause,
    Method::Play,
    Method::SetParameter,
    Method::Setup,
    Method::Teardown,
];

pub(super) fn is_implemented(method: &Method) -> bool {
    METHODS.contains(method)
}

fn list(methods: impl IntoIterator<Item = Method>) -> String {
    let names: Vec<_> = methods.into_iter().map(|m| m.to_string()).collect();
    names.join(LIST_JOINT)
}

pub(super) fn public() -> String {
    list(METHODS)
}

/// A final response, but for what every response has.
pub(super) struct Reply {
    pub(super) status: StatusCode,
    /// The session to name, if there still is one when the reply is written.
    pub(super) session: Option<SessionHandle>,
    /// Whether `Session` is to have the timeout, which only a SETUP response may (§10.5).
    pub(super) tells_timeout: bool,
    pub(super) fields: Headers,
    pub(super) body: Option<Body>,
    pub(super) last_modified: Option<LastModified>,
}

impl Reply {
    pub(super) const fn new(status: StatusCode) -> Self {
        Self {
            status,
            session: None,
            tells_timeout: false,
            fields: Headers::new(),
            body: None,
            last_modified: None,
        }
    }

    pub(super) const fn ok(session: Option<SessionHandle>) -> Self {
        let mut reply = Self::new(StatusCode::Ok);
        reply.session = session;
        reply
    }

    pub(super) const fn in_session(mut self, session: Option<SessionHandle>) -> Self {
        self.session = session;
        self
    }

    pub(super) fn with(mut self, name: WireName, value: impl ToString) -> Self {
        self.fields.push((name, value.to_string()));
        self
    }

    pub(super) fn with_all(mut self, headers: Headers) -> Self {
        self.fields.extend(headers);
        self
    }

    /// The same reply about this version of the resource.
    pub(super) fn about(mut self, version: Validators) -> Self {
        self.last_modified = version.last_modified;
        let tag = version.tag.map(|tag| (headers::MTAG, tag.to_string()));
        self.fields.extend(tag);
        self
    }

    /// The same reply saying why, in plain text.
    pub(super) fn because(mut self, why: &str) -> Self {
        self.body = Some(Body {
            content_type: TEXT_PLAIN.to_owned(),
            bytes: Unprinted(format!("{why}\r\n").into_bytes()),
        });
        self
    }

    pub(super) fn bad_request(why: &str) -> Self {
        Self::new(StatusCode::BadRequest).because(why)
    }

    pub(super) fn not_implemented() -> Self {
        Self::new(StatusCode::NotImplemented).with(headers::PUBLIC, public())
    }

    pub(super) fn unauthorized(outcome: AuthResult, challenge: impl FnOnce() -> String) -> Self {
        match outcome {
            AuthResult::BadRequest => Self::bad_request("more than one Authorization"),
            _ => Self::new(StatusCode::Unauthorized).with(headers::WWW_AUTHENTICATE, challenge()),
        }
    }

    /// What App. B does not allow. A 455 lists the methods that the state does allow, less the one
    /// that was refused, "to make error recovery possible" (§17.4.19).
    pub(super) fn refusal(refusal: Refusal, method: &Method, state: SessionState) -> Self {
        let reply = Self::new(refusal.status());
        match refusal {
            Refusal::NotValidInState => reply.with(headers::ALLOW, allowed(method, state)),
            _ => reply,
        }
    }

    /// The bytes. `session` is the value of the `Session` header.
    pub(super) fn write(
        self,
        echo: &Echo,
        server: &str,
        supported: &str,
        session: Option<String>,
        date: Option<Date>,
        closes: bool,
    ) -> crate::Result<Vec<u8>> {
        let version = if echo.is_version_1 {
            Version::V1_0
        } else {
            Version::V2_0
        };
        // §18.27: never after the time of the message, and without a clock nobody knows.
        let last_modified = self.last_modified.zip(date);
        let last_modified = last_modified.map(|(at, now)| at.date().min(now));
        let common = [
            echo.cseq.map(|cseq| (headers::CSEQ, cseq.to_string())),
            Some((headers::SERVER, server.to_owned())),
            date.map(|date| (headers::DATE, date.to_string())),
            last_modified.map(|at| (headers::LAST_MODIFIED, at.to_string())),
            session.map(|session| (headers::SESSION, session)),
            echo.wants_supported
                .then(|| (headers::SUPPORTED, supported.to_owned())),
            closes.then(|| (headers::CONNECTION, "close".to_owned())),
        ];
        let mut response = Response::builder(version, self.status.to_wire());
        let repeated = [
            (headers::TIMESTAMP, &echo.timestamp),
            (headers::PIPELINED_REQUESTS, &echo.pipeline),
            (headers::PROXY_SUPPORTED, &echo.proxies),
        ];
        let repeated = repeated
            .into_iter()
            .filter_map(|(name, value)| Some((name, value.clone()?)));
        let common = common.into_iter().flatten().chain(repeated);
        for (name, value) in common.chain(self.fields) {
            response = response.header(name, value);
        }
        let mut bytes = Vec::new();
        if let Some(body) = self.body {
            response = response.header(headers::CONTENT_TYPE, body.content_type);
            bytes = body.bytes.0;
        }
        crate::client::serialize(&Message::from(response.build(bytes)))
    }
}

impl From<HeaderError> for Reply {
    fn from(error: HeaderError) -> Self {
        Self::bad_request(&error.to_string())
    }
}

/// The methods that work in `state`, without `refused`.
pub(super) fn allowed(refused: &Method, state: SessionState) -> String {
    let is_allowed = |method: &Method| {
        method != refused && (state != SessionState::Play || *method != Method::Setup)
    };
    list(METHODS.into_iter().filter(is_allowed))
}
