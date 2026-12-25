//! The version of an RTSP start line, read before `rtsp-types` sees the message.
//!
//! RFC 7826 §4.1: the major and minor numbers "MUST be treated as separate integers and each MAY
//! be incremented higher than a single digit", so `RTSP/2.4 < RTSP/2.13 < RTSP/12.3`, and leading
//! zeros "MUST be ignored by recipients" (`private/specs-verified/rtp/rtsp2/rfc7826-04-protocol-parameters.md`).
//! A request ends in the version (`Method SP Request-URI SP RTSP-Version`, §7) and a response
//! starts with it (`RTSP-Version SP Status-Code SP Reason`, §8).

const VERSION_PREFIX: &[u8] = b"RTSP/";
const DECIMAL_BASE: u64 = 10;
const RTSP_1: u64 = 1;
const RTSP_2: u64 = 2;

/// A version number as two separate integers; a number too large for `u64` saturates, which
/// keeps its order against every number the protocol can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct StartVersion {
    major: u64,
    minor: u64,
}

/// The behaviour a version asks for: the major number decides (§4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    Rtsp1,
    Rtsp2,
    Other,
}

fn number(digits: &[u8]) -> Option<u64> {
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(digits.iter().fold(0u64, |n, d| {
        n.saturating_mul(DECIMAL_BASE)
            .saturating_add(u64::from(d - b'0'))
    }))
}

impl StartVersion {
    #[cfg(any(test, feature = "rtsp2"))]
    pub(crate) fn major(self) -> u64 {
        self.major
    }

    #[cfg(any(test, feature = "rtsp2"))]
    pub(crate) fn minor(self) -> u64 {
        self.minor
    }

    pub(crate) fn family(self) -> Family {
        match self.major {
            RTSP_1 => Family::Rtsp1,
            RTSP_2 => Family::Rtsp2,
            _ => Family::Other,
        }
    }

    /// `RTSP/<major>.<minor>` with `1*DIGIT` on each side of the dot (§20.1 `RTSP-Version`,
    /// whose literal is case-insensitive like every ABNF string).
    pub(crate) fn parse_token(token: &[u8]) -> Option<Self> {
        let prefix = token.get(..VERSION_PREFIX.len())?;
        if !prefix.eq_ignore_ascii_case(VERSION_PREFIX) {
            return None;
        }
        let numbers = &token[VERSION_PREFIX.len()..];
        let dot = numbers.iter().position(|b| *b == b'.')?;
        Some(Self {
            major: number(&numbers[..dot])?,
            minor: number(&numbers[dot + 1..])?,
        })
    }
}

/// The version of the start line `line` (without its line end), whether it is a request or a
/// response; `None` for anything else.
pub(crate) fn start_line_version(line: &[u8]) -> Option<StartVersion> {
    let mut tokens = line
        .split(|b| matches!(*b, b' ' | b'\t'))
        .filter(|token| !token.is_empty());
    let first = tokens.next()?;
    if let Some(version) = StartVersion::parse_token(first) {
        return Some(version);
    }
    let last = tokens.next_back()?;
    StartVersion::parse_token(last).filter(|_| tokens.next().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(line: &[u8]) -> Option<(u64, u64, Family)> {
        start_line_version(line).map(|v| (v.major(), v.minor(), v.family()))
    }

    #[test]
    fn major_and_minor_are_separate_integers() {
        assert_eq!(version(b"RTSP/2.13 200 OK"), Some((2, 13, Family::Rtsp2)));
        assert_eq!(version(b"RTSP/12.3 200 OK"), Some((12, 3, Family::Other)));
        assert_eq!(version(b"RTSP/3.0 200 OK"), Some((3, 0, Family::Other)));
        assert_eq!(version(b"RTSP/1.0 200 OK"), Some((1, 0, Family::Rtsp1)));
        let order = |a: &[u8], b: &[u8]| start_line_version(a) < start_line_version(b);
        assert!(order(b"RTSP/2.4 200 OK", b"RTSP/2.13 200 OK"));
        assert!(order(b"RTSP/2.13 200 OK", b"RTSP/12.3 200 OK"));
    }

    #[test]
    fn leading_zeros_are_ignored() {
        assert_eq!(version(b"RTSP/02.0 200 OK"), Some((2, 0, Family::Rtsp2)));
        assert_eq!(version(b"RTSP/002.007 200 OK"), Some((2, 7, Family::Rtsp2)));
        assert_eq!(version(b"RTSP/01.00 200 OK"), Some((1, 0, Family::Rtsp1)));
        assert_eq!(
            start_line_version(b"RTSP/02.0 200 OK"),
            start_line_version(b"RTSP/2.0 200 OK")
        );
    }

    #[test]
    fn a_request_carries_its_version_last_and_the_literal_is_case_insensitive() {
        assert_eq!(
            version(b"OPTIONS rtsp://h/s RTSP/2.0"),
            Some((2, 0, Family::Rtsp2))
        );
        assert_eq!(
            version(b"PLAY\trtsp://h/s  rtsp/1.0"),
            Some((1, 0, Family::Rtsp1))
        );
        assert_eq!(
            version(b"OPTIONS * RTSP/12.3"),
            Some((12, 3, Family::Other))
        );
    }

    #[test]
    fn a_number_too_large_for_the_integer_saturates_and_still_orders_last() {
        let huge = start_line_version(b"RTSP/99999999999999999999999.0 200 OK").unwrap();
        assert!(huge > start_line_version(b"RTSP/12.3 200 OK").unwrap());
        assert_eq!(huge.family(), Family::Other);
    }

    #[test]
    fn malformed_start_lines_have_no_version() {
        for line in [
            &b""[..],
            b"   ",
            b"RTSP/",
            b"RTSP/1",
            b"RTSP/1.",
            b"RTSP/.1",
            b"RTSP/1.0.0",
            b"RTSP/+1.0 200 OK",
            b"RTSP/-1.0 200 OK",
            b"RTSP/1.x 200 OK",
            b"RTSP/a.b 200 OK",
            b"HTTP/1.1 200 OK",
            b"OPTIONS rtsp://h/s",
            b"OPTIONS RTSP/2.0",
            b"OPTIONS rtsp://h/s RTSP/2",
            b"OPTIONS rtsp://h/s RTSP/2.0x",
            b"garbage",
        ] {
            assert_eq!(version(line), None, "{}", String::from_utf8_lossy(line));
        }
    }
}
