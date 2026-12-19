//! The caller's bounds for one subtitle decoder.
//!
//! No `Default`: every bound is the caller's. Start from
//! [`SubtitleLimits::for_profile`] and replace any value with its `with_*`
//! setter.

use broadcast_core::Profile;

/// Embedded: pending events held before `push_pes` refuses with
/// [`Error::Full`](crate::Error::Full); one program's subtitles.
const PENDING_EVENTS_EMBEDDED: usize = 4;
/// Device: pending events held on a phone, tablet, TV or desktop.
const PENDING_EVENTS_DEVICE: usize = 16;
/// Server: pending events held by a live origin.
const PENDING_EVENTS_SERVER: usize = 64;
/// Headend: pending events held by a multi-programme ingest.
const PENDING_EVENTS_HEADEND: usize = 256;

/// The caller's bounds for one subtitle decoder of this crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubtitleLimits {
    /// Largest DVB region buffer in pixels (region width × region height);
    /// a larger region is omitted with `Damage`. Unused for teletext.
    pub max_region_bytes: usize,
    /// Largest number of DVB regions one epoch may introduce.
    pub max_regions: usize,
    /// Largest number of DVB CLUT families one epoch may hold.
    pub max_cluts: usize,
    /// Largest number of queued events: after every `push_pes` or `finish`
    /// the queue holds at most this many. A push that could exceed it is
    /// refused with [`Error::Full`](crate::Error::Full) (state unchanged);
    /// one PES whose own upper bound exceeds it is refused with
    /// [`Error::PesExceedsPendingBound`](crate::Error::PesExceedsPendingBound).
    pub max_pending_events: usize,
    /// The profile this limits value was built from: the DVB decoder's
    /// `for_profile` preset is taken from it (the `with_*` setters replace
    /// the three DVB bounds above individually).
    pub(crate) profile: Profile,
}

impl SubtitleLimits {
    /// The [`Profile`] preset: the DVB decoder bounds of
    /// [`dvb_subtitle::decoder::state::DecoderLimits::for_profile`] plus a
    /// pending-event count for the profile. Replace any field with a
    /// `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: Profile) -> Self {
        let decoder = dvb_subtitle::decoder::state::DecoderLimits::for_profile(profile);
        Self {
            max_region_bytes: decoder.max_region_bytes,
            max_regions: decoder.max_regions,
            max_cluts: decoder.max_cluts,
            max_pending_events: profile.select(
                PENDING_EVENTS_EMBEDDED,
                PENDING_EVENTS_DEVICE,
                PENDING_EVENTS_SERVER,
                PENDING_EVENTS_HEADEND,
            ),
            profile,
        }
    }

    /// Replace `max_region_bytes`.
    #[must_use]
    pub const fn with_max_region_bytes(mut self, max_region_bytes: usize) -> Self {
        self.max_region_bytes = max_region_bytes;
        self
    }

    /// Replace `max_regions`.
    #[must_use]
    pub const fn with_max_regions(mut self, max_regions: usize) -> Self {
        self.max_regions = max_regions;
        self
    }

    /// Replace `max_cluts`.
    #[must_use]
    pub const fn with_max_cluts(mut self, max_cluts: usize) -> Self {
        self.max_cluts = max_cluts;
        self
    }

    /// Replace `max_pending_events`.
    #[must_use]
    pub const fn with_max_pending_events(mut self, max_pending_events: usize) -> Self {
        self.max_pending_events = max_pending_events;
        self
    }
}
