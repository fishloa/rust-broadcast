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
    /// A method token outside RFC 2326: a valid token that is not one of the above. Built only by
    /// [`Method::try_from`], so it never holds a named method and always renders a token.
    Extension(ExtensionMethod),
}

/// An RFC 2326 §6.1 method token that is not one of the RFC's own; built only by
/// [`Method::try_from`]. Method names are case-sensitive, so `play` is an extension and `PLAY`
/// is [`Method::Play`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExtensionMethod(String);

impl ExtensionMethod {
    /// The token as written on the request line.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A text that is not an RFC 2326 §15.1 `token`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidMethod;

impl fmt::Display for InvalidMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an RFC 2326 token")
    }
}

impl core::error::Error for InvalidMethod {}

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
            Self::Extension(token) => token.as_str(),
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
        Self::from_token(<&str>::from(method))
    }

    fn from_token(token: &str) -> Self {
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
            other => Self::Extension(ExtensionMethod(other.to_owned())),
        }
    }

    pub(crate) fn to_wire(&self) -> rtsp_types::Method {
        rtsp_types::Method::from(self.as_str())
    }
}

impl TryFrom<&str> for Method {
    type Error = InvalidMethod;

    fn try_from(token: &str) -> Result<Self, InvalidMethod> {
        if !crate::rfc2326_lex::is_token(token) {
            return Err(InvalidMethod);
        }
        Ok(Self::from_token(token))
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
        for token in ["DESCRIBE", "PLAY", "SET_PARAMETER", "X-VENDOR", "play"] {
            let method = Method::try_from(token).expect("a token");
            assert_eq!(method.as_str(), token);
            assert_eq!(Method::from_wire(&method.to_wire()), method);
            assert_eq!(Method::try_from(method.as_str()), Ok(method));
        }
        assert_eq!(
            Method::try_from("X-VENDOR").expect("token").name(),
            "extension"
        );
    }

    #[test]
    fn a_named_method_has_one_value_and_a_non_token_is_refused() {
        assert_eq!(Method::try_from("PLAY"), Ok(Method::Play));
        assert_ne!(
            Method::try_from("play"),
            Ok(Method::Play),
            "method names are case-sensitive"
        );
        for bad in ["", "PL AY", "PLAY\r\nX: y", "A(B", "a/b"] {
            assert_eq!(Method::try_from(bad), Err(InvalidMethod), "{bad:?}");
        }
    }
}
