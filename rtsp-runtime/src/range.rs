//! The RTSP 1.0 `Range` header value (RFC 2326 §12.29): a time range of
//! `npt` (§3.6), `clock` (§3.7) or `smpte` (§3.5) units.

use crate::error::{Error, Result, TransportParseError};
use core::fmt;
use core::str::FromStr;

/// A `Range` header value: one or more time ranges of `npt`, `clock` or
/// `smpte` units (RFC 2326 §12.29), parsed and written in the canonical form of
/// the codec (RFC 2326 §3.5–§3.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range(rtsp_types::headers::Range);

impl Range {
    /// Read a `Range` header value.
    ///
    /// # Errors
    /// [`Error::TransportParse`] when the value is not a time range the codec
    /// understands.
    pub fn parse(text: &str) -> Result<Self> {
        text.parse::<rtsp_types::headers::Range>()
            .map(Self)
            .map_err(|_| {
                Error::TransportParse(TransportParseError::Other(format!(
                    "invalid Range header {text:?}"
                )))
            })
    }
}

impl FromStr for Range {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        Self::parse(text)
    }
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}
