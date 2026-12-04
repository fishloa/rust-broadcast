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

const PLAYLIST_BYTES: [usize; 4] = [1 << 20, 2 << 20, 4 << 20, 16 << 20];
const SEGMENTS: [usize; 4] = [100_000, 500_000, 1_000_000, 4_000_000];
const SEGMENT_BYTES: [usize; 4] = [16 << 20, 32 << 20, 64 << 20, 256 << 20];

impl Limits {
    /// The [`broadcast_core::Profile`] preset, replaceable through its `with_*`
    /// setters. Embedded values are provisional until measured on armv7/wasm32
    /// (#4766).
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        fn pick<T: Copy>(profile: broadcast_core::Profile, values: &[T]) -> T {
            match values {
                [first, second, third, fourth, ..] => {
                    profile.select(*first, *second, *third, *fourth)
                }
                _ => *values.first().unwrap(),
            }
        }
        Self {
            max_playlist_bytes: pick(profile, &PLAYLIST_BYTES),
            max_segments: pick(profile, &SEGMENTS),
            max_segment_bytes: pick(profile, &SEGMENT_BYTES),
        }
    }

    /// Replace [`Self::max_playlist_bytes`].
    #[must_use]
    pub fn with_max_playlist_bytes(mut self, value: usize) -> Self {
        self.max_playlist_bytes = value;
        self
    }

    /// Replace [`Self::max_segments`].
    #[must_use]
    pub fn with_max_segments(mut self, value: usize) -> Self {
        self.max_segments = value;
        self
    }

    /// Replace [`Self::max_segment_bytes`].
    #[must_use]
    pub fn with_max_segment_bytes(mut self, value: usize) -> Self {
        self.max_segment_bytes = value;
        self
    }
}

#[cfg(test)]
mod preset_tests {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn server_literals_and_growth_are_pinned() {
        let server = Limits::for_profile(Profile::Server);
        assert_eq!(server.max_playlist_bytes, 4 << 20);
        assert_eq!(server.max_segments, 1_000_000);
        assert_eq!(server.max_segment_bytes, 64 << 20);
        assert_eq!(
            Limits::for_profile(Profile::Headend).max_segments,
            4_000_000
        );
        let bytes = Profile::ALL.map(|p| Limits::for_profile(p).max_playlist_bytes);
        assert!(bytes.windows(2).all(|w| w[0] <= w[1]));
    }
}
