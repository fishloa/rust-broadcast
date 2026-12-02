//! Typed identifiers of the IR (issue #1159): [`ProgramNumber`]. The track id
//! is `broadcast_core::ids::TrackId`.
//!
//! A thin newtype over the integer the wire carries, so a program number can
//! no longer be passed where a track id or sequence number is expected. It has
//! no silent `From<integer>`: build one with `new` and read it back with
//! `value`. `Debug` and `Display` render the bare number and serde is
//! `transparent`.

use core::fmt;

use broadcast_core::error::FieldOverflow;
use broadcast_core::ids::TrackId;

/// The track id a demuxer hands out after `id`, or the overflow of the 32-bit
/// `track_ID` once `id` is the largest.
pub(crate) fn following_track_id(id: TrackId) -> Result<TrackId, FieldOverflow> {
    id.checked_next().ok_or(FieldOverflow::new(
        "track_ID",
        u64::from(id.value()) + 1,
        u64::from(u32::MAX),
    ))
}

/// An MPEG-2 TS `program_number` (ISO/IEC 13818-1 §2.4.4.4): the PAT/PMT
/// program identifier, 16 bits on the wire. Distinct from the track id and from
/// `media_plane`'s `ProgramId`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct ProgramNumber(u16);

impl ProgramNumber {
    /// Wrap a raw `program_number`.
    #[must_use]
    pub const fn new(value: u16) -> Self {
        Self(value)
    }

    /// The raw `program_number`.
    #[must_use]
    pub const fn value(self) -> u16 {
        self.0
    }
}

impl fmt::Debug for ProgramNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl fmt::Display for ProgramNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn render_as_bare_numbers() {
        assert_eq!(
            format!(
                "{} {:?}",
                ProgramNumber::new(0x401),
                ProgramNumber::new(0x401)
            ),
            "1025 1025"
        );
        assert_eq!(ProgramNumber::new(9).value(), 9);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_is_transparent() {
        assert_eq!(serde_json::to_string(&ProgramNumber::new(1)).unwrap(), "1");
    }
}
