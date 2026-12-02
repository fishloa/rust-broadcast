//! RTSP request methods (RFC 2326 §10) as this crate's own type.
//!
//! Converted to and from the codec's type inside the crate only.

use core::fmt;

/// An RTSP request method.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Method {
    /// `DESCRIBE`
    Describe,
    /// `GET_PARAMETER`
    GetParameter,
    /// `OPTIONS`
    Options,
    /// `PAUSE`
    Pause,
    /// `PLAY`
    Play,
    /// `REDIRECT`
    Redirect,
    /// `SETUP`
    Setup,
    /// `SET_PARAMETER`
    SetParameter,
    /// `ANNOUNCE`
    Announce,
    /// `RECORD`
    Record,
    /// `TEARDOWN`
    Teardown,
    /// A method token outside RFC 2326.
    Extension(String),
}

impl Method {
    /// The method token as written on the request line.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Describe => "DESCRIBE",
            Self::GetParameter => "GET_PARAMETER",
            Self::Options => "OPTIONS",
            Self::Pause => "PAUSE",
            Self::Play => "PLAY",
            Self::Redirect => "REDIRECT",
            Self::Setup => "SETUP",
            Self::SetParameter => "SET_PARAMETER",
            Self::Announce => "ANNOUNCE",
            Self::Record => "RECORD",
            Self::Teardown => "TEARDOWN",
            Self::Extension(token) => token,
        }
    }

    /// The RFC 2326 method token, or `"extension"` for a token outside the RFC.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Describe => "DESCRIBE",
            Self::GetParameter => "GET_PARAMETER",
            Self::Options => "OPTIONS",
            Self::Pause => "PAUSE",
            Self::Play => "PLAY",
            Self::Redirect => "REDIRECT",
            Self::Setup => "SETUP",
            Self::SetParameter => "SET_PARAMETER",
            Self::Announce => "ANNOUNCE",
            Self::Record => "RECORD",
            Self::Teardown => "TEARDOWN",
            Self::Extension(_) => "extension",
        }
    }

    pub(crate) fn from_wire(method: &rtsp_types::Method) -> Self {
        Self::from(<&str>::from(method))
    }

    pub(crate) fn to_wire(&self) -> rtsp_types::Method {
        rtsp_types::Method::from(self.as_str())
    }
}

impl From<&str> for Method {
    fn from(token: &str) -> Self {
        match token {
            "DESCRIBE" => Self::Describe,
            "GET_PARAMETER" => Self::GetParameter,
            "OPTIONS" => Self::Options,
            "PAUSE" => Self::Pause,
            "PLAY" => Self::Play,
            "REDIRECT" => Self::Redirect,
            "SETUP" => Self::Setup,
            "SET_PARAMETER" => Self::SetParameter,
            "ANNOUNCE" => Self::Announce,
            "RECORD" => Self::Record,
            "TEARDOWN" => Self::Teardown,
            other => Self::Extension(other.to_owned()),
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_round_trip_including_extension() {
        for token in ["DESCRIBE", "PLAY", "SET_PARAMETER", "X-VENDOR"] {
            let method = Method::from(token);
            assert_eq!(method.as_str(), token);
            assert_eq!(Method::from_wire(&method.to_wire()), method);
        }
        assert_eq!(Method::from("X-VENDOR").name(), "extension");
    }
}
