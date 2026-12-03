//! The `StreamIndex@Url` fragment-URL pattern and its one expansion: the
//! `UrlPattern` grammar of MS-SSTR §2.2.2.4 and the `FragmentRequest` it
//! builds (§2.2.3); see `private/specs-verified/mpeg/transmux/smooth/ms-sstr.md`
//! and `private/specs/ms_sstr_smooth_streaming_protocol.pdf`.

use alloc::string::{String, ToString};
use core::fmt;

use crate::manifest::{CustomAttribute, QualityLevel, StreamType, TOKEN_BITRATE, TOKEN_START_TIME};

const BITRATE_TOKEN_CAPITALISED: &str = "{Bitrate}";
const START_TIME_TOKEN_UNDERSCORED: &str = "{start_time}";
const QUALITY_LEVELS_NOUN: &str = "QualityLevels";
const FRAGMENTS_NOUN: &str = "Fragments";
/// The 1-based position of the first stream of a `Type`.
pub const FIRST_STREAM_ORDINAL: usize = 1;

const CUSTOM_ATTRIBUTES_TOKEN: &str = "{CustomAttributes}";
const PREDICATE_SEPARATOR: char = ',';
const CUSTOM_ATTRIBUTE_KEY_VALUE_SEPARATOR: char = '=';
const PERCENT: u8 = b'%';
const ESCAPE_HEX_DIGITS: usize = 2;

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
/// MS-SSTR §2.2.2.4:
/// `QualityLevels({bitrate}[,{CustomAttributes}])/Fragments(<name>={start time})`.
///
/// It can only be built from a valid track name or parsed from a conforming
/// string, so a writer that states it cannot state a pattern outside the
/// grammar. [`Self::expand`] names the request path of one fragment, and is
/// the same expansion [`crate::StreamIndex::resolve_fragment_url`] performs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FragmentUrlPattern {
    track_name: String,
    custom_attributes: bool,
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
                custom_attributes: false,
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
            custom_attributes: false,
        }
    }

    /// The same pattern with the `{CustomAttributes}` placeholder, for a stream
    /// whose quality levels are told apart by their custom attributes.
    #[must_use]
    pub fn with_custom_attributes(mut self) -> Self {
        self.custom_attributes = true;
        self
    }

    /// Whether the pattern carries the `{CustomAttributes}` placeholder.
    #[must_use]
    pub fn has_custom_attributes(&self) -> bool {
        self.custom_attributes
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
        let (bitrate, custom_attributes) = match predicate.split_once(PREDICATE_SEPARATOR) {
            Some((bitrate, CUSTOM_ATTRIBUTES_TOKEN)) => (bitrate, true),
            _ => (predicate, false),
        };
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
        let mut pattern = Self::new(name).map_err(|_| grammar())?;
        pattern.custom_attributes = custom_attributes;
        Ok(pattern)
    }

    /// The stream name the pattern's `Fragments(...)` segment carries.
    #[must_use]
    pub fn track_name(&self) -> &str {
        &self.track_name
    }

    /// The request path
    /// (`QualityLevels(<bitrate>[,<key>=<value>...])/Fragments(<name>=<start>)`)
    /// of the fragment of this stream at `start_time`, at `quality`.
    #[must_use]
    pub fn expand(&self, quality: &QualityLevel, start_time: u64) -> String {
        expand_fragment_url(&self.to_string(), quality, start_time)
    }
}

impl fmt::Display for FragmentUrlPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{QUALITY_LEVELS_NOUN}({TOKEN_BITRATE}")?;
        if self.custom_attributes {
            write!(f, "{PREDICATE_SEPARATOR}{CUSTOM_ATTRIBUTES_TOKEN}")?;
        }
        write!(
            f,
            ")/{FRAGMENTS_NOUN}({}={TOKEN_START_TIME})",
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

/// Substitute a quality level's bitrate and custom attributes and a fragment's
/// start time into a `StreamIndex@Url` pattern (§2.2.2.4, §2.2.3): the one
/// expansion every client, origin, writer and test shares. Both spellings of
/// each token the grammar allows (`{bitrate}`/`{Bitrate}`, `{start time}`/
/// `{start_time}`) are replaced. `{CustomAttributes}` becomes the level's
/// `<key>=<value>` pairs in document order, comma-separated; a level with none
/// drops the placeholder with its separator, as the request grammar has no
/// empty predicate. Bytes outside the URI-safe set are percent-encoded so a
/// value can never end the predicate.
#[must_use]
pub fn expand_fragment_url(pattern: &str, quality: &QualityLevel, start_time: u64) -> String {
    let bitrate = quality.bitrate.to_string();
    let start_time = start_time.to_string();
    let custom = custom_attributes_predicate(&quality.custom_attributes);
    let separated = alloc::format!("{PREDICATE_SEPARATOR}{CUSTOM_ATTRIBUTES_TOKEN}");
    let joined = if custom.is_empty() {
        String::new()
    } else {
        alloc::format!("{PREDICATE_SEPARATOR}{custom}")
    };
    pattern
        .replace(&separated, &joined)
        .replace(CUSTOM_ATTRIBUTES_TOKEN, &custom)
        .replace(TOKEN_BITRATE, &bitrate)
        .replace(BITRATE_TOKEN_CAPITALISED, &bitrate)
        .replace(TOKEN_START_TIME, &start_time)
        .replace(START_TIME_TOKEN_UNDERSCORED, &start_time)
}

fn custom_attributes_predicate(attributes: &[CustomAttribute]) -> String {
    let mut out = String::new();
    for (i, attribute) in attributes.iter().enumerate() {
        if i > 0 {
            out.push(PREDICATE_SEPARATOR);
        }
        push_uri_safe(&mut out, &attribute.name);
        out.push(CUSTOM_ATTRIBUTE_KEY_VALUE_SEPARATOR);
        push_uri_safe(&mut out, &attribute.value);
    }
    out
}

fn push_uri_safe(out: &mut String, text: &str) {
    let bytes = text.as_bytes();
    for (i, &byte) in bytes.iter().enumerate() {
        let keeps_escape = byte == PERCENT
            && bytes
                .get(i + 1..)
                .and_then(|rest| rest.first_chunk::<ESCAPE_HEX_DIGITS>())
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit));
        if keeps_escape || is_unreserved(byte) {
            out.push(char::from(byte));
        } else {
            out.push(char::from(PERCENT));
            out.push_str(&broadcast_common::hex::hex_encode_upper(&[byte]));
        }
    }
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'~')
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
            pattern.expand(&QualityLevel::new("AACL", 128_000, Vec::new()), 20_000_000),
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
            expand_fragment_url(
                "QualityLevels({Bitrate})/Fragments(v={start_time})",
                &QualityLevel::new("H264", 5, Vec::new()),
                9
            ),
            "QualityLevels(5)/Fragments(v=9)"
        );
    }

    const DEFINED_TOKENS: [&str; 5] = [
        "{bitrate}",
        "{Bitrate}",
        "{CustomAttributes}",
        "{start time}",
        "{start_time}",
    ];

    fn desktop() -> QualityLevel {
        QualityLevel::new("WVC1", 307_200, Vec::new())
            .with_custom_attribute("Compatibility", "Desktop")
    }

    #[test]
    fn every_defined_token_is_accepted_by_the_grammar_and_filled_by_the_expansion() {
        for bitrate in ["{bitrate}", "{Bitrate}"] {
            for custom in ["", ",{CustomAttributes}"] {
                for start in ["{start time}", "{start_time}"] {
                    let pattern = format!("QualityLevels({bitrate}{custom})/Fragments(v={start})");
                    assert!(FragmentUrlPattern::parse(&pattern).is_ok(), "{pattern}");
                    let expanded = expand_fragment_url(&pattern, &desktop(), 7);
                    assert!(
                        DEFINED_TOKENS.iter().all(|token| !expanded.contains(token)),
                        "{expanded}"
                    );
                    let with_custom = !custom.is_empty();
                    assert_eq!(
                        expanded,
                        if with_custom {
                            "QualityLevels(307200,Compatibility=Desktop)/Fragments(v=7)"
                        } else {
                            "QualityLevels(307200)/Fragments(v=7)"
                        },
                        "{pattern}"
                    );
                }
            }
        }
    }

    #[test]
    fn custom_attributes_expand_in_order_and_a_level_without_any_drops_the_placeholder() {
        let pattern = "QualityLevels({bitrate},{CustomAttributes})/Fragments(v={start time})";
        let two = QualityLevel::new("H264", 5, Vec::new())
            .with_custom_attribute("a", "1")
            .with_custom_attribute("b", "two");
        assert_eq!(
            expand_fragment_url(pattern, &two, 0),
            "QualityLevels(5,a=1,b=two)/Fragments(v=0)"
        );
        assert_eq!(
            expand_fragment_url(pattern, &QualityLevel::new("H264", 5, Vec::new()), 0),
            "QualityLevels(5)/Fragments(v=0)"
        );
    }

    #[test]
    fn a_custom_attribute_cannot_break_out_of_the_predicate() {
        let level = QualityLevel::new("H264", 5, Vec::new())
            .with_custom_attribute("k", "a)/b,{start time} c%41%zz");
        let expanded = expand_fragment_url(
            "QualityLevels({bitrate},{CustomAttributes})/Fragments(v={start time})",
            &level,
            9,
        );
        assert_eq!(
            expanded,
            "QualityLevels(5,k=a%29%2Fb%2C%7Bstart%20time%7D%20c%41%25zz)/Fragments(v=9)"
        );
    }

    #[test]
    fn the_pattern_remembers_the_placeholder() {
        let pattern = FragmentUrlPattern::new("video")
            .unwrap()
            .with_custom_attributes();
        assert_eq!(
            pattern.to_string(),
            "QualityLevels({bitrate},{CustomAttributes})/Fragments(video={start time})"
        );
        let parsed = FragmentUrlPattern::parse(&pattern.to_string()).unwrap();
        assert!(parsed.has_custom_attributes());
        assert_eq!(parsed, pattern);
        assert_eq!(
            pattern.expand(&desktop(), 3),
            "QualityLevels(307200,Compatibility=Desktop)/Fragments(video=3)"
        );
    }
}
