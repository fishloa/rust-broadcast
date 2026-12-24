//! Whether an H.264 access unit read back after a packet loss may be one field
//! of a frame whose other field was in the lost packets (#5141).
//!
//! An encoder sends the two fields of a frame (ITU-T H.264 §7.4.3
//! `field_pic_flag`) as one access unit, under one RTP timestamp and marker, or
//! as two with their own. In the first case the second field alone looks
//! complete: it has its own delimiter and a slice with `first_mb_in_slice` 0. A
//! picture is told from a field by its slice header, which takes the parameter
//! sets, and what a lone field means by what the stream has shown.

use broadcast_bitstream::annexb::iter_length_prefixed_nals;
use broadcast_bitstream::nal::{AVC_NAL_IDR, AVC_NAL_SLICE, NalCodec, nal_unit_type};
use broadcast_bitstream::slice_header::{AvcParamSets, AvcPicture};

/// The leading bit of a slice header whose `first_mb_in_slice` is 0 (§7.3.3).
const FIRST_SLICE_MASK: u8 = 0x80;

/// What one coded picture is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coding {
    Frame,
    Field,
    /// The known parameter sets do not explain it.
    Unknown,
}

/// The coded pictures of an access unit, counted by their first slices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnitPictures {
    None,
    /// The first of them is a field that lacks its first slice. Slices may come in
    /// another order only in the Baseline profile, which has no fields (H.264
    /// §A.2.1), and in Extended.
    CutField,
    One(Coding),
    /// More than one, by the first one's coding.
    Several(Coding),
}

/// What a track's access units have shown of its field coding.
#[derive(Debug, Default)]
pub(crate) struct FieldPairing {
    sets: AvcParamSets,
    lone_field_seen: bool,
    fields_together_seen: bool,
    /// Several pictures in one unit that are frames, or not known to be fields.
    others_together_seen: bool,
}

impl FieldPairing {
    /// Take a parameter set stated outside the stream.
    pub(crate) fn observe_nal(&mut self, nal: &[u8]) {
        self.sets.observe_nal(nal);
    }

    /// Forget what the source showed; another one follows.
    pub(crate) fn restart(&mut self) {
        self.lone_field_seen = false;
        self.fields_together_seen = false;
        self.others_together_seen = false;
    }

    /// The pictures of a length-prefixed access unit, whose parameter sets are
    /// in force from here on.
    pub(crate) fn pictures_of(&mut self, au: &[u8]) -> UnitPictures {
        let mut found = UnitPictures::None;
        for nal in iter_length_prefixed_nals(au).unwrap_or_default() {
            let is_slice = matches!(
                nal_unit_type(NalCodec::Avc, nal),
                Some(AVC_NAL_SLICE | AVC_NAL_IDR)
            );
            if !is_slice {
                self.sets.observe_nal(nal);
                continue;
            }
            let is_first = nal
                .get(1)
                .is_some_and(|octet| octet & FIRST_SLICE_MASK != 0);
            found = match found {
                UnitPictures::None => {
                    let coding = match self.sets.classify_nals([nal]) {
                        AvcPicture::Frame => Coding::Frame,
                        AvcPicture::Field(_) => Coding::Field,
                        _ => Coding::Unknown,
                    };
                    match (is_first, coding) {
                        (true, coding) => UnitPictures::One(coding),
                        (false, Coding::Field) => UnitPictures::CutField,
                        (false, _) => UnitPictures::None,
                    }
                }
                UnitPictures::One(coding) if is_first => UnitPictures::Several(coding),
                found => found,
            };
        }
        found
    }

    /// Learn from an access unit. `is_whole`: it is known to have its start, so
    /// that one field in it is all there was.
    pub(crate) fn learn(&mut self, pictures: UnitPictures, is_whole: bool) {
        match pictures {
            UnitPictures::Several(Coding::Field) => self.fields_together_seen = true,
            UnitPictures::Several(_) => self.others_together_seen = true,
            UnitPictures::One(Coding::Field) if is_whole => self.lone_field_seen = true,
            UnitPictures::One(_) | UnitPictures::None | UnitPictures::CutField => {}
        }
    }

    /// Whether a unit whose start is not proven has lost its first picture, as far
    /// as the source has shown; `None` while it has not.
    ///
    /// A lone field is whole only where the source sends each field in a unit of
    /// its own. A frame is, unless the source puts several frames in a unit; so is
    /// a picture that cannot be told apart, unless it puts several pictures of any
    /// kind in one.
    pub(crate) fn lacks_a_picture(&self, pictures: UnitPictures) -> Option<bool> {
        let coding = match pictures {
            UnitPictures::One(coding) => coding,
            UnitPictures::CutField => return Some(true),
            UnitPictures::None | UnitPictures::Several(_) => return Some(false),
        };
        if self.others_together_seen {
            return Some(true);
        }
        match coding {
            Coding::Frame => Some(false),
            Coding::Unknown => Some(self.fields_together_seen),
            Coding::Field if self.fields_together_seen => Some(true),
            Coding::Field => self.lone_field_seen.then_some(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Coding::{Field, Frame, Unknown};
    use UnitPictures::{CutField, None as NoPicture, One, Several};

    fn after(units: &[(UnitPictures, bool)]) -> FieldPairing {
        let mut pairing = FieldPairing::default();
        for &(pictures, is_whole) in units {
            pairing.learn(pictures, is_whole);
        }
        pairing
    }

    #[test]
    fn what_a_lone_picture_means_is_what_the_source_has_shown() {
        let nothing = after(&[(One(Field), false), (One(Frame), true)]);
        assert_eq!(nothing.lacks_a_picture(One(Field)), None);
        assert_eq!(nothing.lacks_a_picture(One(Frame)), Some(false));
        assert_eq!(nothing.lacks_a_picture(One(Unknown)), Some(false));

        let apart = after(&[(One(Field), true)]);
        assert_eq!(apart.lacks_a_picture(One(Field)), Some(false));

        let together = after(&[(One(Field), true), (Several(Field), false)]);
        assert_eq!(together.lacks_a_picture(One(Field)), Some(true));
        assert_eq!(together.lacks_a_picture(One(Unknown)), Some(true));
        assert_eq!(together.lacks_a_picture(One(Frame)), Some(false));

        for others in [Frame, Unknown] {
            let pairing = after(&[(Several(others), true)]);
            for lone in [Frame, Field, Unknown] {
                assert_eq!(pairing.lacks_a_picture(One(lone)), Some(true));
            }
        }
        for pairing in [nothing, apart, together] {
            assert_eq!(pairing.lacks_a_picture(CutField), Some(true));
            assert_eq!(pairing.lacks_a_picture(Several(Field)), Some(false));
            assert_eq!(pairing.lacks_a_picture(NoPicture), Some(false));
        }
    }

    #[test]
    fn another_source_starts_over() {
        let mut pairing = after(&[(Several(Field), true), (Several(Frame), true)]);
        pairing.restart();
        assert_eq!(pairing.lacks_a_picture(One(Field)), None);
        assert_eq!(pairing.lacks_a_picture(One(Frame)), Some(false));
    }
}
