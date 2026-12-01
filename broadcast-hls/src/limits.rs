//! Hostile-input bounds for playlist parsing.
//!
//! A playlist is fetched from an origin the player does not control, so its
//! byte size and segment count have a ceiling and a typed error
//! ([`crate::Error::TooLarge`]) instead of an unbounded allocation (audit 20
//! finding 41, issue #2852). Every number is the caller's: this crate holds no
//! default for any of them, because what a hostile download may cost is the
//! application's policy, not a number a library can choose.

/// The bounds applied by [`crate::MediaPlaylist::parse`] and
/// [`crate::MasterPlaylist::parse`]. A caller builds one with every field
/// stated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Largest playlist document accepted, in bytes.
    pub max_playlist_bytes: usize,
    /// Most closed Media Segments accepted in one playlist. A one-line
    /// segment is at least a few bytes, so a playlist within
    /// `max_playlist_bytes` holds far fewer than a million; this is the
    /// backstop, not the working bound.
    pub max_segments: usize,
    /// Largest resource body (init, part or segment) accepted by a client.
    pub max_segment_bytes: usize,
}
