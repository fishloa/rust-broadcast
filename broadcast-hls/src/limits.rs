//! Hostile-input bounds for playlist parsing.
//!
//! A playlist is fetched from an origin the player does not control, so its
//! byte size and segment count have a ceiling and a typed error
//! ([`crate::Error::TooLarge`]) instead of an unbounded allocation (audit 20
//! finding 41, issue #2852). Every number is the caller's: a
//! [`Limits::for_profile`] preset, whose every value is a documented constant,
//! or the application's own policy.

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

/// Embedded: 2 MiB, a multi-hour VOD playlist with tokenised URLs. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_PLAYLIST_BYTES_EMBEDDED: usize = 2 << 20;
/// Device: 4 MiB, the largest real VOD playlist a player meets.
const HLS_MAX_PLAYLIST_BYTES_DEVICE: usize = 4 << 20;
/// Server: 4 MiB, the value the origin always used.
const HLS_MAX_PLAYLIST_BYTES_SERVER: usize = 4 << 20;
/// Headend: 16 MiB, a long event playlist with per-segment tags.
const HLS_MAX_PLAYLIST_BYTES_HEADEND: usize = 16 << 20;
/// Embedded: 100 000 segments, the backstop under the playlist byte cap. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_SEGMENTS_EMBEDDED: usize = 100_000;
/// Device: 500 000 segments, the backstop under the playlist byte cap.
const HLS_MAX_SEGMENTS_DEVICE: usize = 500_000;
/// Server: 1 000 000 segments, the value the origin always used.
const HLS_MAX_SEGMENTS_SERVER: usize = 1_000_000;
/// Headend: 4 000 000 segments, the backstop under the playlist byte cap.
const HLS_MAX_SEGMENTS_HEADEND: usize = 4_000_000;
/// Embedded: 32 MiB, a 10 s 1080p segment several times over. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_SEGMENT_BYTES_EMBEDDED: usize = 32 << 20;
/// Device: 64 MiB, a 10 s 4K segment at 50 Mbit/s.
const HLS_MAX_SEGMENT_BYTES_DEVICE: usize = 64 << 20;
/// Server: 64 MiB, the value the origin always used, a 10 s 4K segment at 50 Mbit/s.
const HLS_MAX_SEGMENT_BYTES_SERVER: usize = 64 << 20;
/// Headend: 256 MiB, a long mezzanine-rate contribution segment.
const HLS_MAX_SEGMENT_BYTES_HEADEND: usize = 256 << 20;

impl Limits {
    /// The [`broadcast_core::Profile`] preset, replaceable through its `with_*`
    /// setters.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_playlist_bytes: profile.select(
                HLS_MAX_PLAYLIST_BYTES_EMBEDDED,
                HLS_MAX_PLAYLIST_BYTES_DEVICE,
                HLS_MAX_PLAYLIST_BYTES_SERVER,
                HLS_MAX_PLAYLIST_BYTES_HEADEND,
            ),
            max_segments: profile.select(
                HLS_MAX_SEGMENTS_EMBEDDED,
                HLS_MAX_SEGMENTS_DEVICE,
                HLS_MAX_SEGMENTS_SERVER,
                HLS_MAX_SEGMENTS_HEADEND,
            ),
            max_segment_bytes: profile.select(
                HLS_MAX_SEGMENT_BYTES_EMBEDDED,
                HLS_MAX_SEGMENT_BYTES_DEVICE,
                HLS_MAX_SEGMENT_BYTES_SERVER,
                HLS_MAX_SEGMENT_BYTES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_playlist_bytes`].
    #[must_use]
    pub fn with_max_playlist_bytes(mut self, max_playlist_bytes: usize) -> Self {
        self.max_playlist_bytes = max_playlist_bytes;
        self
    }

    /// Replace [`Self::max_segments`].
    #[must_use]
    pub fn with_max_segments(mut self, max_segments: usize) -> Self {
        self.max_segments = max_segments;
        self
    }

    /// Replace [`Self::max_segment_bytes`].
    #[must_use]
    pub fn with_max_segment_bytes(mut self, max_segment_bytes: usize) -> Self {
        self.max_segment_bytes = max_segment_bytes;
        self
    }
}

#[cfg(test)]
mod preset_tests {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn server_and_headend_literals_are_pinned() {
        let server = Limits::for_profile(Profile::Server);
        assert_eq!(server.max_playlist_bytes, 4 << 20);
        assert_eq!(server.max_segments, 1_000_000);
        assert_eq!(server.max_segment_bytes, 64 << 20);
        let headend = Limits::for_profile(Profile::Headend);
        assert_eq!(headend.max_segments, 4_000_000);
        assert_eq!(headend.max_segment_bytes, 256 << 20);
        assert_eq!(
            Limits::for_profile(Profile::Device).max_segment_bytes,
            64 << 20
        );
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let all = Profile::ALL.map(Limits::for_profile);
        for v in [
            all.map(|l| l.max_playlist_bytes),
            all.map(|l| l.max_segments),
            all.map(|l| l.max_segment_bytes),
        ] {
            assert!(v.windows(2).all(|w| w[0] <= w[1]), "{v:?}");
        }
    }
}
