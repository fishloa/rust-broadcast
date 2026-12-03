//! The `StreamIndex@Url` fragment-URL pattern and its one expansion: the
//! `UrlPattern` grammar of MS-SSTR §2.2.2.4 and the `FragmentRequest` it
//! builds (§2.2.3); see `private/specs-verified/mpeg/transmux/smooth/ms-sstr.md`
//! and `private/specs/ms_sstr_smooth_streaming_protocol.pdf`.

use alloc::string::{String, ToString};
use core::fmt;

use crate::manifest::{StreamType, TOKEN_BITRATE, TOKEN_START_TIME};

const BITRATE_TOKEN_CAPITALISED: &str = "{Bitrate}";
const START_TIME_TOKEN_UNDERSCORED: &str = "{start_time}";
const QUALITY_LEVELS_NOUN: &str = "QualityLevels";
const FRAGMENTS_NOUN: &str = "Fragments";
/// The 1-based position of the first stream of a `Type`.
pub const FIRST_STREAM_ORDINAL: usize = 1;

const CUSTOM_ATTRIBUTES_TOKEN: &str = "{CustomAttributes}";

/// Why a string is not a conforming fragment-URL pattern or track name: the
/// offending text and the grammar production it failed (§2.2.2.4).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{text}` is not a MS-SSTR {production}")]
pub struct UrlPatternError {
    text: String,
    production: &'static str,
}

impl UrlPatternError {
    fn new(text: &str, production: &'static str) -> Self {
        Self {
            text: text.to_string(),
            production,
        }
    }

    /// The text that was refused.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The grammar production the text failed.
    #[must_use]
    pub fn production(&self) -> &'static str {
        self.production
    }
}

const PRODUCTION_URL_PATTERN: &str = "UrlPattern";
const PRODUCTION_TRACK_NAME: &str = "TrackName (a URI-safe non-numeric identifier)";

/// A `StreamIndex@Url` pattern that conforms to the `UrlPattern` grammar of
/// MS-SSTR §2.2.2.4: `QualityLevels({bitrate})/Fragments(<name>={start time})`.
///
/// It can only be built from a valid track name or parsed from a conforming
/// string, so a writer that states it cannot state a pattern outside the
/// grammar. [`Self::expand`] names the request path of one fragment, and is
/// the same expansion [`crate::StreamIndex::resolve_fragment_url`] performs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FragmentUrlPattern {
    track_name: String,
}

impl FragmentUrlPattern {
    /// The pattern for the stream called `track_name`.
    ///
    /// # Errors
    /// [`UrlPatternError`] when `track_name` is not a
    /// `URISAFE-IDENTIFIER-NONNUMERIC`.
    pub fn new(track_name: &str) -> Result<Self, UrlPatternError> {
        if is_track_name(track_name) {
            Ok(Self {
                track_name: track_name.to_string(),
            })
        } else {
            Err(UrlPatternError::new(track_name, PRODUCTION_TRACK_NAME))
        }
    }

    /// The pattern for the stream at 1-based position `ordinal` among the
    /// streams of `stream_type`, named by [`stream_name`]; infallible, as
    /// every such name is a valid track name.
    #[must_use]
    pub fn for_stream(stream_type: StreamType, ordinal: usize) -> Self {
        Self {
            track_name: stream_name(stream_type, ordinal),
        }
    }

    /// Parse a `StreamIndex@Url` value strictly under the `UrlPattern` grammar.
    ///
    /// # Errors
    /// [`UrlPatternError`] for anything the grammar does not produce.
    pub fn parse(pattern: &str) -> Result<Self, UrlPatternError> {
        let grammar = || UrlPatternError::new(pattern, PRODUCTION_URL_PATTERN);
        let (quality, fragments) = pattern.split_once('/').ok_or_else(grammar)?;
        let predicate = quality
            .strip_prefix(QUALITY_LEVELS_NOUN)
            .and_then(|rest| rest.strip_prefix('('))
            .and_then(|rest| rest.strip_suffix(')'))
            .ok_or_else(grammar)?;
        let bitrate = predicate
            .split_once(',')
            .map_or(predicate, |(bitrate, custom)| {
                if custom == CUSTOM_ATTRIBUTES_TOKEN {
                    bitrate
                } else {
                    predicate
                }
            });
        if bitrate != TOKEN_BITRATE && bitrate != BITRATE_TOKEN_CAPITALISED {
            return Err(grammar());
        }
        let (name, start) = fragments
            .strip_prefix(FRAGMENTS_NOUN)
            .and_then(|rest| rest.strip_prefix('('))
            .and_then(|rest| rest.strip_suffix(')'))
            .and_then(|rest| rest.split_once('='))
            .ok_or_else(grammar)?;
        if start != TOKEN_START_TIME && start != START_TIME_TOKEN_UNDERSCORED {
            return Err(grammar());
        }
        Self::new(name).map_err(|_| grammar())
    }

    /// The stream name the pattern's `Fragments(...)` segment carries.
    #[must_use]
    pub fn track_name(&self) -> &str {
        &self.track_name
    }

    /// The request path (`QualityLevels(<bitrate>)/Fragments(<name>=<start>)`)
    /// of the fragment of this stream at `start_time`, at the quality level
    /// with `bitrate`.
    #[must_use]
    pub fn expand(&self, bitrate: u64, start_time: u64) -> String {
        expand_fragment_url(&self.to_string(), bitrate, start_time)
    }
}

impl fmt::Display for FragmentUrlPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{QUALITY_LEVELS_NOUN}({TOKEN_BITRATE})/{FRAGMENTS_NOUN}({}={TOKEN_START_TIME})",
            self.track_name
        )
    }
}

/// The `StreamIndex@Name` a stream is addressed by: its `Type` token, with the
/// ordinal appended (`audio_2`) from the second stream of that type on
/// (§2.2.2.3).
#[must_use]
pub fn stream_name(stream_type: StreamType, ordinal: usize) -> String {
    let ty = stream_type.name();
    if ordinal <= FIRST_STREAM_ORDINAL {
        ty.to_string()
    } else {
        alloc::format!("{ty}_{ordinal}")
    }
}

/// Substitute a fragment's bitrate and start time into a `StreamIndex@Url`
/// pattern (§2.2.2.4): the one expansion every client, origin, writer and
/// test shares. Both spellings of each token the grammar allows are replaced.
#[must_use]
pub fn expand_fragment_url(pattern: &str, bitrate: u64, start_time: u64) -> String {
    let bitrate = bitrate.to_string();
    let start_time = start_time.to_string();
    pattern
        .replace(TOKEN_BITRATE, &bitrate)
        .replace(BITRATE_TOKEN_CAPITALISED, &bitrate)
        .replace(TOKEN_START_TIME, &start_time)
        .replace(START_TIME_TOKEN_UNDERSCORED, &start_time)
}

fn is_track_name(name: &str) -> bool {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    first_ok && is_url_safe_run(chars.as_str())
}

fn is_url_safe_run(rest: &str) -> bool {
    let mut bytes = rest.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'%' => {
                if !(bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                    && bytes.next().is_some_and(|b| b.is_ascii_hexdigit()))
                {
                    return false;
                }
            }
            b'_' | b'-' | b'.' | b'~' => {}
            other if other.is_ascii_alphanumeric() => {}
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pattern_is_the_standard_one() {
        let pattern = FragmentUrlPattern::new("audio_2").unwrap();
        assert_eq!(
            pattern.to_string(),
            "QualityLevels({bitrate})/Fragments(audio_2={start time})"
        );
        assert_eq!(
            FragmentUrlPattern::parse(&pattern.to_string()).unwrap(),
            pattern
        );
        assert_eq!(
            pattern.expand(128_000, 20_000_000),
            "QualityLevels(128000)/Fragments(audio_2=20000000)"
        );
    }

    #[test]
    fn a_pattern_outside_the_grammar_is_refused() {
        for bad in [
            "audio-{start time}.m4s",
            "Fragments(video={start time})",
            "QualityLevels({bitrate})/Fragments(video)",
            "QualityLevels({bitrate})/Fragments(1={start time})",
            "QualityLevels({bitrate})/Fragments(video={start time})/x",
            "QualityLevels(5)/Fragments(video={start time})",
            "QualityLevels({bitrate})/Fragments(video=5)",
        ] {
            assert!(FragmentUrlPattern::parse(bad).is_err(), "{bad}");
        }
        assert!(FragmentUrlPattern::new("").is_err());
        assert!(FragmentUrlPattern::new("a/b").is_err());
        assert!(FragmentUrlPattern::new("7up").is_err());
    }

    #[test]
    fn the_alternate_token_spellings_parse_and_expand() {
        let alternate = "QualityLevels({Bitrate},{CustomAttributes})/Fragments(video={start_time})";
        assert_eq!(
            FragmentUrlPattern::parse(alternate).unwrap().track_name(),
            "video"
        );
        assert_eq!(
            expand_fragment_url("QualityLevels({Bitrate})/Fragments(v={start_time})", 5, 9),
            "QualityLevels(5)/Fragments(v=9)"
        );
    }
}
