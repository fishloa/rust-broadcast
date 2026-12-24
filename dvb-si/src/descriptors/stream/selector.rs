//! The `table_id_extension` of a `table_id` 0x3D DSM-CC section — ETSI TS 102
//! 727 V1.1.1 B.2.4.3.5, Table B.32
//! (`private/specs-verified/dvb/dvb-si/ts-102-727-b.2.4-stream-descriptors.md`).
//!
//! The two top bits say what the section's descriptor list carries; the other
//! 14 bits are the `eventID` of a "do it now" event, and are unspecified for
//! the other kinds. Every `u16` converts and converts back unchanged.

use crate::error::Result;
use broadcast_core::len::fit_bits;

/// Shift of the two kind bits in the 16-bit `table_id_extension`.
const KIND_SHIFT: u32 = u16::BITS - KIND_BITS;
/// Width of the kind field.
const KIND_BITS: u32 = 2;
/// Width of the low field.
pub const LOW_BITS: u32 = u16::BITS - KIND_BITS;
/// Mask of the low field.
const LOW_MASK: u16 = u16::MAX >> KIND_BITS;
const KIND_DO_IT_NOW: u16 = 0b00;
const KIND_NPT_REFERENCE: u16 = 0b01;
const KIND_OTHER_STREAM_DESCRIPTORS: u16 = 0b10;
const KIND_RESERVED: u16 = 0b11;

/// What a `table_id` 0x3D section carries, from its `table_id_extension`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum StreamDescriptorSelector {
    /// Bits `[15:14]` = `00`: a single "do it now" event with this 14-bit `eventID`.
    DoItNowEvent {
        /// The 14-bit event id.
        event_id: u16,
    },
    /// Bits `[15:14]` = `01`: NPT reference descriptors; the low 14 bits are unspecified.
    NptReferences {
        /// The low 14 bits as sent.
        low: u16,
    },
    /// Bits `[15:14]` = `10`: other stream descriptors (scheduled stream
    /// events, stream mode, NPT endpoint); the low 14 bits are unspecified.
    OtherStreamDescriptors {
        /// The low 14 bits as sent.
        low: u16,
    },
    /// Bits `[15:14]` = `11`: reserved for future use.
    Reserved {
        /// The low 14 bits as sent.
        low: u16,
    },
}

impl StreamDescriptorSelector {
    /// Read a `table_id_extension`.
    #[must_use]
    pub const fn from_u16(extension: u16) -> Self {
        let low = extension & LOW_MASK;
        match extension >> KIND_SHIFT {
            KIND_DO_IT_NOW => Self::DoItNowEvent { event_id: low },
            KIND_NPT_REFERENCE => Self::NptReferences { low },
            KIND_OTHER_STREAM_DESCRIPTORS => Self::OtherStreamDescriptors { low },
            _ => Self::Reserved { low },
        }
    }

    /// The `table_id_extension` for this value.
    ///
    /// # Errors
    /// `FieldOverflow` when the 14-bit field holds a wider value.
    pub fn to_u16(&self) -> Result<u16> {
        let (kind, low) = match *self {
            Self::DoItNowEvent { event_id } => (KIND_DO_IT_NOW, event_id),
            Self::NptReferences { low } => (KIND_NPT_REFERENCE, low),
            Self::OtherStreamDescriptors { low } => (KIND_OTHER_STREAM_DESCRIPTORS, low),
            Self::Reserved { low } => (KIND_RESERVED, low),
        };
        let low = fit_bits(u64::from(low), LOW_BITS, "table_id_extension")?;
        Ok((kind << KIND_SHIFT) | u16::try_from(low).unwrap_or(0))
    }

    /// Short label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::DoItNowEvent { .. } => "do it now event",
            Self::NptReferences { .. } => "NPT references",
            Self::OtherStreamDescriptors { .. } => "other stream descriptors",
            Self::Reserved { .. } => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(StreamDescriptorSelector);

impl From<u16> for StreamDescriptorSelector {
    fn from(extension: u16) -> Self {
        Self::from_u16(extension)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_u16_round_trips() {
        for v in 0..=u16::MAX {
            assert_eq!(StreamDescriptorSelector::from_u16(v).to_u16().unwrap(), v);
        }
    }

    #[test]
    fn table_b32_kinds() {
        assert_eq!(
            StreamDescriptorSelector::from_u16(0x0001),
            StreamDescriptorSelector::DoItNowEvent { event_id: 1 }
        );
        assert_eq!(
            StreamDescriptorSelector::from_u16(0x4005),
            StreamDescriptorSelector::NptReferences { low: 5 }
        );
        assert_eq!(
            StreamDescriptorSelector::from_u16(0x8001),
            StreamDescriptorSelector::OtherStreamDescriptors { low: 1 }
        );
        assert_eq!(
            StreamDescriptorSelector::from_u16(0xC000),
            StreamDescriptorSelector::Reserved { low: 0 }
        );
    }

    #[test]
    fn a_wide_field_is_refused() {
        assert!(
            StreamDescriptorSelector::DoItNowEvent {
                event_id: 1 << LOW_BITS
            }
            .to_u16()
            .is_err()
        );
    }

    #[test]
    fn labels() {
        use alloc::string::ToString;
        assert_eq!(
            StreamDescriptorSelector::from_u16(0).to_string(),
            "do it now event"
        );
    }
}
