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

#[cfg(feature = "rtsp2")]
const CODEC_RTSP_1: &[u8] = b"RTSP/1.0";
#[cfg(feature = "rtsp2")]
const CODEC_RTSP_2: &[u8] = b"RTSP/2.0";

#[cfg(feature = "rtsp2")]
fn is_white_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

/// `line` with its version written as `rtsp-types` reads it, `None` when it is or when it has none.
/// A major number other than 1 and 2 is left alone, or written as 2.0 if `every` version is wanted.
#[cfg(feature = "rtsp2")]
pub(crate) fn with_codec_version(line: &[u8], every: bool) -> Option<Vec<u8>> {
    let codec = match start_line_version(line)?.family() {
        Family::Rtsp1 => CODEC_RTSP_1,
        Family::Rtsp2 => CODEC_RTSP_2,
        Family::Other if every => CODEC_RTSP_2,
        Family::Other => return None,
    };
    let text = |byte: &u8| !is_white_space(*byte);
    let first = line.iter().position(text)?;
    let length = line[first..].iter().position(|b| is_white_space(*b));
    let first = first..length.map_or(line.len(), |length| first + length);
    let token = if StartVersion::parse_token(&line[first.clone()]).is_some() {
        first
    } else {
        let end = line.iter().rposition(text)? + 1;
        let start = line[..end].iter().rposition(|b| is_white_space(*b));
        start.map_or(0, |space| space + 1)..end
    };
    (line[token.clone()] != *codec)
        .then(|| [&line[..token.start], codec, &line[token.end..]].concat())
}

/// The major number a line shows although it is not a start line: the last word that begins
/// `RTSP/<digits>`. Of a line that `is_whole` not, the number counts only with the dot behind it,
/// since there may be more digits.
#[cfg(feature = "rtsp2")]
pub(crate) fn shown_family(line: &[u8], is_whole: bool) -> Option<Family> {
    let words = line.split(|byte| is_white_space(*byte)).rev();
    words
        .filter_map(|word| {
            let prefix = word.get(..VERSION_PREFIX.len())?;
            let numbers = &word[VERSION_PREFIX.len()..];
            let digits = numbers.iter().take_while(|b| b.is_ascii_digit()).count();
            let is_told = is_whole || numbers.get(digits) == Some(&b'.');
            let major = number(&numbers[..digits]).filter(|_| is_told)?;
            let is_version = prefix.eq_ignore_ascii_case(VERSION_PREFIX);
            is_version.then(|| StartVersion { major, minor: 0 }.family())
        })
        .next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "rtsp2")]
    #[test]
    fn the_version_is_written_as_the_codec_reads_it_and_the_rest_is_left_alone() {
        for (line, every, want) in [
            ("RTSP/2.13 200 OK", false, Some("RTSP/2.0 200 OK")),
            ("RTSP/02.0 200 OK", false, Some("RTSP/2.0 200 OK")),
            (
                "RTSP/1.1 200 RTSP/9.9",
                false,
                Some("RTSP/1.0 200 RTSP/9.9"),
            ),
            ("RTSP/3.0 505 No", false, None),
            ("RTSP/3.0 505 No", true, Some("RTSP/2.0 505 No")),
            ("RTSP/2.0 200 OK", true, None),
            (
                "PLAY rtsp://h/RTSP/1.1 RTSP/1.1",
                false,
                Some("PLAY rtsp://h/RTSP/1.1 RTSP/1.0"),
            ),
            ("PLAY * rtsp/2.0 ", false, Some("PLAY * RTSP/2.0 ")),
            ("PLAY\t*\tRTSP/1.7", false, Some("PLAY\t*\tRTSP/1.0")),
            ("no version", true, None),
        ] {
            let got = with_codec_version(line.as_bytes(), every);
            assert_eq!(got.as_deref(), want.map(str::as_bytes), "{line}");
        }
    }

    #[cfg(feature = "rtsp2")]
    #[test]
    fn a_line_that_is_no_start_line_may_still_show_its_version() {
        for (line, is_whole, want) in [
            ("OPTIONS RTSP/1.0", true, Some(Family::Rtsp1)),
            ("OPTIONS rtsp://h/s RTSP/2", true, Some(Family::Rtsp2)),
            ("OPTIONS rtsp://h/s RTSP/1.0x", true, Some(Family::Rtsp1)),
            ("OPTIONS * rtsp/01", true, Some(Family::Rtsp1)),
            ("OPTIONS * RTSP/30", true, Some(Family::Other)),
            ("OPTIONS RTSP/2.0 RTSP/1.0 x", true, Some(Family::Rtsp1)),
            ("OPTIONS * RTSP/1", false, None),
            ("OPTIONS * RTSP/1.", false, Some(Family::Rtsp1)),
            ("OPTIONS rtsp://h/RTSP/1.0", true, None),
            ("OPTIONS * RTSP/x", true, None),
            ("OPTIONS * RTSP", true, None),
            ("GET / HTTP/1.1", true, None),
            ("", true, None),
        ] {
            assert_eq!(shown_family(line.as_bytes(), is_whole), want, "{line}");
        }
    }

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
