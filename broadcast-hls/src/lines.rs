//! What a playlist text declares about itself, read line by line without
//! parsing it: which kind of Playlist its tags signal (RFC 8216bis §4.4.6.1,
//! §4.4.6.5 for a Multivariant Playlist, §4.4.3.1, §4.4.4.1 for a Media
//! Playlist) and its `#EXTM3U`, `#EXT-X-TARGETDURATION` and `#EXTINF` lines
//! (§4.4.1.1, §4.4.3.1, §4.4.4.1).
//!
//! Neither reader applies a [`Limits`](crate::limits::Limits) or rejects
//! anything, so each answers for a text the parsers refuse: that is its use.

use alloc::vec::Vec;

const EXTM3U_LINE: &str = "#EXTM3U";
const STREAM_INF_PREFIX: &str = "#EXT-X-STREAM-INF:";
const I_FRAME_STREAM_INF_PREFIX: &str = "#EXT-X-I-FRAME-STREAM-INF:";
const EXTINF_PREFIX: &str = "#EXTINF:";
const TARGET_DURATION_PREFIX: &str = "#EXT-X-TARGETDURATION:";
const EXTINF_DURATION_END: char = ',';

/// Which kind of Playlist the signature tags of a text point at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlaylistSignature {
    /// `#EXT-X-STREAM-INF` or `#EXT-X-I-FRAME-STREAM-INF` only: a Multivariant
    /// Playlist.
    Multivariant,
    /// `#EXTINF` or `#EXT-X-TARGETDURATION` only: a Media Playlist.
    Media,
    /// Tags of both kinds: malformed, and neither parser can read it whole.
    Both,
    /// No tag of either kind: nothing says which kind of Playlist this is.
    Undetermined,
}

impl PlaylistSignature {
    /// The signature of `input`.
    #[must_use]
    pub fn of(input: &str) -> Self {
        let mut multivariant = false;
        let mut media = false;
        for line in input.lines().map(str::trim) {
            multivariant |=
                line.starts_with(STREAM_INF_PREFIX) || line.starts_with(I_FRAME_STREAM_INF_PREFIX);
            media |= line.starts_with(EXTINF_PREFIX) || line.starts_with(TARGET_DURATION_PREFIX);
        }
        match (multivariant, media) {
            (true, false) => Self::Multivariant,
            (false, true) => Self::Media,
            (true, true) => Self::Both,
            (false, false) => Self::Undetermined,
        }
    }

    /// A short, stable label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Multivariant => "Multivariant Playlist tags",
            Self::Media => "Media Playlist tags",
            Self::Both => "Multivariant and Media Playlist tags",
            Self::Undetermined => "no Playlist kind tag",
        }
    }
}

broadcast_core::impl_spec_display!(PlaylistSignature);

/// One `#EXTINF` line: where it is and the duration it declares.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExtinfLine {
    line_no: usize,
    duration: Option<f64>,
}

impl ExtinfLine {
    /// The 1-based line number.
    #[must_use]
    pub fn line_no(&self) -> usize {
        self.line_no
    }

    /// The declared duration in seconds, `None` when it is not a number.
    #[must_use]
    pub fn duration(&self) -> Option<f64> {
        self.duration
    }
}

/// One `#EXT-X-DATERANGE` line: where it is, and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateRangeLine {
    line_no: usize,
    text: alloc::string::String,
}

impl DateRangeLine {
    /// The 1-based line number.
    #[must_use]
    pub fn line_no(&self) -> usize {
        self.line_no
    }

    /// Read the line as a typed tag.
    ///
    /// # Errors
    /// As [`crate::DateRange::parse_tag_line`].
    pub fn parse(&self) -> crate::Result<crate::DateRange> {
        crate::DateRange::parse_tag_line(&self.text)
    }
}

/// The `#EXTM3U`, `#EXT-X-TARGETDURATION`, `#EXTINF` and `#EXT-X-DATERANGE`
/// lines of a playlist text.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistLines {
    extm3u_first: bool,
    target_duration_declared: bool,
    target_duration: Option<u64>,
    extinf: Vec<ExtinfLine>,
    daterange: Vec<DateRangeLine>,
}

impl PlaylistLines {
    /// Read the lines of `input`.
    #[must_use]
    pub fn scan(input: &str) -> Self {
        let extm3u_first = input
            .lines()
            .find(|line| !line.trim().is_empty())
            .is_some_and(|line| line.trim() == EXTM3U_LINE);
        let mut target_duration_declared = false;
        let mut target_duration = None;
        let mut extinf = Vec::new();
        let mut daterange = Vec::new();
        for (index, line) in input.lines().enumerate() {
            let line = line.trim();
            if let Some(value) = line.strip_prefix(TARGET_DURATION_PREFIX) {
                target_duration_declared = true;
                target_duration = value.trim().parse().ok();
            } else if line.starts_with(crate::daterange::TAG) {
                daterange.push(DateRangeLine {
                    line_no: index + 1,
                    text: line.into(),
                });
            } else if let Some(value) = line.strip_prefix(EXTINF_PREFIX) {
                let duration = value.split(EXTINF_DURATION_END).next().unwrap_or_default();
                extinf.push(ExtinfLine {
                    line_no: index + 1,
                    duration: duration.trim().parse().ok(),
                });
            }
        }
        Self {
            extm3u_first,
            target_duration_declared,
            target_duration,
            extinf,
            daterange,
        }
    }

    /// Whether the first non-empty line is exactly `#EXTM3U` (§4.4.1.1).
    #[must_use]
    pub fn extm3u_first(&self) -> bool {
        self.extm3u_first
    }

    /// Whether any `#EXT-X-TARGETDURATION` line is present.
    #[must_use]
    pub fn target_duration_declared(&self) -> bool {
        self.target_duration_declared
    }

    /// The value of the last `#EXT-X-TARGETDURATION` line, `None` when there is
    /// none or it is not a whole number of seconds.
    #[must_use]
    pub fn target_duration(&self) -> Option<u64> {
        self.target_duration
    }

    /// The `#EXTINF` lines in order.
    #[must_use]
    pub fn extinf(&self) -> &[ExtinfLine] {
        &self.extinf
    }

    /// The `#EXT-X-DATERANGE` lines in order.
    #[must_use]
    pub fn daterange(&self) -> &[DateRangeLine] {
        &self.daterange
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn daterange_lines_are_listed_with_their_line_numbers_and_parse_through_the_typed_tag() {
        let text = "#EXTM3U\n#EXT-X-DATERANGE:ID=\"a\",START-DATE=\"2026-01-01T00:00:00Z\"\n  #EXT-X-DATERANGE:CLASS=\"x\"\n#EXT-X-ENDLIST\n";
        let lines = PlaylistLines::scan(text);
        let found: Vec<_> = lines
            .daterange()
            .iter()
            .map(|l| (l.line_no(), l.parse().is_ok()))
            .collect();
        assert_eq!(found, vec![(2, true), (3, false)]);
    }
}
