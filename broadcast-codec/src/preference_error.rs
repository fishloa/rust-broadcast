//! Why a preference's text form was refused.

use alloc::string::String;
use core::fmt;

use crate::codec::CodecId;

/// Why a [`Preference`](crate::Preference) text form was refused.
///
/// Every variant names the token it refused, so a command-line error says
/// which part of which preference is wrong.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreferenceError {
    /// A preference has no `=`: `aac`.
    #[non_exhaustive]
    MissingEquals {
        /// The whole preference text.
        text: String,
    },
    /// A direction prefix is neither `dec` nor `enc`: `decx:aac=libav`.
    #[non_exhaustive]
    UnknownDirection {
        /// The prefix.
        prefix: String,
    },
    /// A codec token names no codec: `foo=libav`.
    #[non_exhaustive]
    UnknownCodec {
        /// The codec token.
        token: String,
    },
    /// A profile token names no profile of the preference's codec:
    /// `h264/nope=libav`.
    #[non_exhaustive]
    UnknownProfile {
        /// The codec whose profiles were searched.
        codec: CodecId,
        /// The profile token.
        token: String,
    },
    /// The provider part is empty: `aac=`.
    EmptyProvider,
    /// The implementation part is empty: `aac=libav:`.
    EmptyImplementation,
    /// A character is not allowed in a name: `aac=lib av`.
    #[non_exhaustive]
    InvalidCharacter {
        /// The token the character is in.
        token: String,
        /// The character.
        character: char,
    },
    /// A comma-separated list has an empty entry.
    #[non_exhaustive]
    EmptyEntry {
        /// Zero-based position of the empty entry.
        entry: usize,
    },
}

impl PreferenceError {
    /// Builds [`Self::EmptyEntry`].
    #[must_use]
    pub fn empty_entry(entry: usize) -> Self {
        Self::EmptyEntry { entry }
    }

    /// Builds [`Self::MissingEquals`].
    #[must_use]
    pub fn missing_equals(text: &str) -> Self {
        Self::MissingEquals { text: text.into() }
    }

    /// Builds [`Self::UnknownDirection`].
    #[must_use]
    pub fn unknown_direction(prefix: &str) -> Self {
        Self::UnknownDirection {
            prefix: prefix.into(),
        }
    }

    /// Builds [`Self::UnknownCodec`].
    #[must_use]
    pub fn unknown_codec(token: &str) -> Self {
        Self::UnknownCodec {
            token: token.into(),
        }
    }

    /// Builds [`Self::UnknownProfile`].
    #[must_use]
    pub fn unknown_profile(codec: CodecId, token: &str) -> Self {
        Self::UnknownProfile {
            codec,
            token: token.into(),
        }
    }

    /// Builds [`Self::InvalidCharacter`].
    #[must_use]
    pub fn invalid_character(token: &str, character: char) -> Self {
        Self::InvalidCharacter {
            token: token.into(),
            character,
        }
    }
}

impl fmt::Display for PreferenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingEquals { text } => write!(f, "preference `{text}` has no `=`"),
            Self::UnknownDirection { prefix } => {
                write!(
                    f,
                    "preference direction `{prefix}` is neither `dec` nor `enc`"
                )
            }
            Self::UnknownCodec { token } => {
                write!(f, "preference codec token `{token}` names no codec")
            }
            Self::UnknownProfile { codec, token } => {
                write!(
                    f,
                    "preference profile token `{token}` names no {} profile",
                    codec.name()
                )
            }
            Self::EmptyProvider => f.write_str("preference has an empty provider"),
            Self::EmptyImplementation => f.write_str("preference has an empty implementation"),
            Self::InvalidCharacter { token, character } => {
                write!(f, "character `{character}` is not allowed in `{token}`")
            }
            Self::EmptyEntry { entry } => {
                write!(f, "preference list entry {entry} is empty")
            }
        }
    }
}

impl core::error::Error for PreferenceError {}
