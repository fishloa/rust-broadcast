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

/// The `#EXTM3U`, `#EXT-X-TARGETDURATION` and `#EXTINF` lines of a playlist
/// text.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistLines {
    extm3u_first: bool,
    target_duration_declared: bool,
    target_duration: Option<u64>,
    extinf: Vec<ExtinfLine>,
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
        for (index, line) in input.lines().enumerate() {
            let line = line.trim();
            if let Some(value) = line.strip_prefix(TARGET_DURATION_PREFIX) {
                target_duration_declared = true;
                target_duration = value.trim().parse().ok();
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
}
