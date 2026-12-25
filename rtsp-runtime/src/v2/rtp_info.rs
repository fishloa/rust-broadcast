//! The `RTP-Info` header (RFC 7826 §18.45).

use core::fmt;

use url::Url;

use super::reader::{HeaderFault, Reader, header_value, quote_fault, set_once, write_list};
use super::value::{Parameter, veiled_reference};
use crate::lex::scan::{self, Cursor};
use crate::lex::{PARAM_SEP, VALUE_SEP};

const URL: &str = "url";
const SSRC: &str = "ssrc";
const SEQ: &str = "seq";
const RTPTIME: &str = "rtptime";
/// `ssrc = 8HEX` is followed by HCOLON (RFC 7826 §20.2.3).
const SSRC_SEP: char = ':';
/// `"seq" EQUAL 1*5DIGIT`.
const SEQ_DIGITS: usize = 5;
/// `"rtptime" EQUAL 1*10DIGIT`.
const RTPTIME_DIGITS: usize = 10;

/// Where one RTP source starts after a PLAY.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SsrcInfo {
    ssrc: u32,
    seq: Option<u16>,
    rtptime: Option<u32>,
    extensions: Vec<Parameter>,
}

impl SsrcInfo {
    /// The first packet of the response to a PLAY has sequence number `seq`, and `rtptime`
    /// corresponds to the start of the `Range`.
    #[must_use]
    pub const fn new(ssrc: u32, seq: u16, rtptime: u32) -> Self {
        Self {
            ssrc,
            seq: Some(seq),
            rtptime: Some(rtptime),
            extensions: Vec::new(),
        }
    }

    /// Only the sequence number, which §18.45 recommends to send.
    #[must_use]
    pub const fn from_seq(ssrc: u32, seq: u16) -> Self {
        Self {
            ssrc,
            seq: Some(seq),
            rtptime: None,
            extensions: Vec::new(),
        }
    }

    /// Only the RTP time, which §18.45 asks for so that streams can be synchronised.
    #[must_use]
    pub const fn from_rtptime(ssrc: u32, rtptime: u32) -> Self {
        Self {
            ssrc,
            seq: None,
            rtptime: Some(rtptime),
            extensions: Vec::new(),
        }
    }

    /// The same information and a parameter RFC 7826 does not define.
    ///
    /// # Errors
    /// [`HeaderFault::Conflict`] for a name the header gives a meaning.
    pub fn with_extension(mut self, parameter: Parameter) -> Result<Self, HeaderFault> {
        self.extensions
            .push(parameter.unless_named(&[SEQ, RTPTIME])?);
        Ok(self)
    }

    /// The synchronisation source.
    #[must_use]
    pub const fn ssrc(&self) -> u32 {
        self.ssrc
    }

    /// The sequence number of the first packet.
    #[must_use]
    pub const fn seq(&self) -> Option<u16> {
        self.seq
    }

    /// The RTP time of the start of the range.
    #[must_use]
    pub const fn rtptime(&self) -> Option<u32> {
        self.rtptime
    }

    /// The parameters RFC 7826 does not define.
    #[must_use]
    pub fn extensions(&self) -> &[Parameter] {
        &self.extensions
    }

    fn add(&mut self, name: &str, value: Option<&str>) -> Result<(), HeaderFault> {
        if name.eq_ignore_ascii_case(SEQ) {
            let digits = value.unwrap_or_default();
            let seq = counter(digits, SEQ_DIGITS, SEQ)?;
            let seq = u16::try_from(seq).map_err(|_| HeaderFault::OutOfRange(SEQ))?;
            return set_once(&mut self.seq, seq, SEQ);
        }
        if name.eq_ignore_ascii_case(RTPTIME) {
            let digits = value.unwrap_or_default();
            let rtptime = counter(digits, RTPTIME_DIGITS, RTPTIME)?;
            let rtptime = u32::try_from(rtptime).map_err(|_| HeaderFault::OutOfRange(RTPTIME))?;
            return set_once(&mut self.rtptime, rtptime, RTPTIME);
        }
        self.extensions.push(Parameter::read(name, value)?);
        Ok(())
    }

    fn is_empty(&self) -> bool {
        self.seq.is_none() && self.rtptime.is_none() && self.extensions.is_empty()
    }
}

/// `1*max_digits DIGIT`; a number that is legal and too large for RTP is out of range.
fn counter(digits: &str, max_digits: usize, what: &'static str) -> Result<u64, HeaderFault> {
    scan::number(digits, max_digits).ok_or(HeaderFault::Syntax(what))
}

impl fmt::Display for SsrcInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{SSRC}{VALUE_SEP}{:08X}", self.ssrc)?;
        let mut separator = SSRC_SEP;
        if let Some(seq) = self.seq {
            write!(f, "{separator}{SEQ}{VALUE_SEP}{seq}")?;
            separator = PARAM_SEP;
        }
        if let Some(rtptime) = self.rtptime {
            write!(f, "{separator}{RTPTIME}{VALUE_SEP}{rtptime}")?;
            separator = PARAM_SEP;
        }
        for parameter in &self.extensions {
            write!(f, "{separator}{parameter}")?;
            separator = PARAM_SEP;
        }
        Ok(())
    }
}

/// `RTSP-REQ-Ref` (RFC 7826 §20.2.1), with a host when it is absolute.
fn check_reference(url: &str) -> Result<(), HeaderFault> {
    const ANY_REQUEST_URI: &str = "rtsp://host/";
    let resolved = Url::parse(ANY_REQUEST_URI).and_then(|base| base.join(url));
    match resolved {
        Ok(resolved) if resolved.has_host() && scan::is_uri_text(url) => Ok(()),
        _ => Err(HeaderFault::Syntax(URL)),
    }
}

/// One media stream of [`RtpInfo`]: the URI its SETUP used, and its sources.
///
/// The URI is kept as written and may be relative to the URI of the request the message is about;
/// [`resolve`](Self::resolve) makes it absolute. Two values are equal when they are written alike. `Debug`
/// hides its query and user information.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct StreamInfo {
    url: String,
    ssrcs: Vec<SsrcInfo>,
}

impl fmt::Debug for StreamInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamInfo")
            .field("url", &veiled_reference(&self.url))
            .field("ssrcs", &self.ssrcs)
            .finish()
    }
}

impl StreamInfo {
    /// A stream with one source, by its absolute URI.
    ///
    /// # Errors
    /// [`HeaderFault::Syntax`] when `url` has no host, has a fragment, or holds a character RFC 3986
    /// does not allow in a URI.
    pub fn new(url: &Url, ssrc: SsrcInfo) -> Result<Self, HeaderFault> {
        Self::from_reference(url.as_str(), ssrc)
    }

    /// A stream with one source, by a URI that may be relative to the request URI.
    ///
    /// # Errors
    /// As [`StreamInfo::new`].
    pub fn from_reference(url: &str, ssrc: SsrcInfo) -> Result<Self, HeaderFault> {
        check_reference(url)?;
        Ok(Self {
            url: url.to_owned(),
            ssrcs: vec![ssrc],
        })
    }

    /// The same stream with a further source.
    #[must_use]
    pub fn with_ssrc(mut self, ssrc: SsrcInfo) -> Self {
        self.ssrcs.push(ssrc);
        self
    }

    /// The URI of the stream as written.
    #[must_use]
    pub fn reference(&self) -> &str {
        &self.url
    }

    /// The absolute URI of the stream. `request_uri` is the one of the request that the message
    /// answers or is (§18.45); it is used as it is, whatever characters it holds.
    ///
    /// # Errors
    /// [`HeaderFault::Conflict`] when `request_uri` cannot be a base, as `mailto:` cannot.
    pub fn resolve(&self, request_uri: &Url) -> Result<Url, HeaderFault> {
        request_uri
            .join(&self.url)
            .map_err(|_| HeaderFault::Conflict(URL))
    }

    /// The sources, at least one.
    #[must_use]
    pub fn ssrcs(&self) -> &[SsrcInfo] {
        &self.ssrcs
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let mut cursor = Cursor::new(text);
        if !cursor.assignment(URL) {
            return Err(HeaderFault::Missing(URL));
        }
        let url = cursor.quoted().map_err(|fault| quote_fault(fault, URL))?;
        check_reference(&url)?;

        let mark = cx.mark();
        let mut ssrcs = Vec::new();
        let mut parameters = 0;
        while cursor.skip_ws() && !cursor.is_end() {
            let source = Self::read_ssrc(&mut cursor, &mut parameters, cx)?;
            if !source.is_empty() {
                ssrcs.push(source);
            }
        }
        if !cursor.is_end() {
            return Err(HeaderFault::Syntax("rtsp-info-spec"));
        }
        if ssrcs.is_empty() {
            return Err(cx.first_since(mark).unwrap_or(HeaderFault::Missing(SSRC)));
        }
        Ok(Self { url, ssrcs })
    }

    fn read_ssrc(
        cursor: &mut Cursor<'_>,
        parameters: &mut usize,
        cx: &mut Reader<'_>,
    ) -> Result<SsrcInfo, HeaderFault> {
        if !cursor.assignment(SSRC) {
            return Err(HeaderFault::Missing(SSRC));
        }
        let ssrc = scan::ssrc(cursor.run(&[SSRC_SEP])).ok_or(HeaderFault::Syntax(SSRC))?;
        if !cursor.separator(SSRC_SEP) {
            return Err(HeaderFault::Syntax(SSRC));
        }
        let mut info = SsrcInfo {
            ssrc,
            seq: None,
            rtptime: None,
            extensions: Vec::new(),
        };
        loop {
            cx.count_parameter(parameters)?;
            let name = cursor.run(&[VALUE_SEP, PARAM_SEP]);
            if name.is_empty() {
                cx.leave_out(HeaderFault::EmptyElement)?;
            } else {
                let value = cursor
                    .separator(VALUE_SEP)
                    .then(|| cursor.value(&[PARAM_SEP]))
                    .transpose()
                    .map_err(|fault| quote_fault(fault, "ri-parameter"))?;
                let added = info.add(name, value);
                cx.keep(added)?;
            }
            if !cursor.separator(PARAM_SEP) {
                return Ok(info);
            }
        }
    }
}

impl fmt::Display for StreamInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{URL}{VALUE_SEP}{}", scan::quote(&self.url))?;
        for ssrc in &self.ssrcs {
            write!(f, " {ssrc}")?;
        }
        Ok(())
    }
}

/// The `RTP-Info` header (RFC 7826 §18.45): how RTP sequence numbers and timestamps relate to the
/// `Range` of the same message, per stream. No stream at all is the query form of GET_PARAMETER.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RtpInfo(Vec<StreamInfo>);

impl RtpInfo {
    /// The empty value, which asks for the information in GET_PARAMETER.
    #[must_use]
    pub const fn query() -> Self {
        Self(Vec::new())
    }

    /// The streams, in order. None at all is the [`query`](Self::query).
    #[must_use]
    pub fn new(streams: impl IntoIterator<Item = StreamInfo>) -> Self {
        Self(streams.into_iter().collect())
    }

    /// The streams, in order.
    #[must_use]
    pub fn streams(&self) -> &[StreamInfo] {
        &self.0
    }

    /// Whether this is the empty query form.
    #[must_use]
    pub fn is_query(&self) -> bool {
        self.0.is_empty()
    }

    /// A `seq`, `rtptime` or extension that cannot be used is left out and the rest of its source
    /// is kept. A stream without an SSRC, as RTSP 1.0 writes them, is left out as a whole.
    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        if text.is_empty() {
            return Ok(Self::query());
        }
        cx.list(text, StreamInfo::read).map(Self)
    }
}

header_value!(RtpInfo, RtpInfo);

impl fmt::Display for RtpInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_list(f, &self.0)
    }
}
