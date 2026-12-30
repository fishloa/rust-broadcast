//! `data_unit_id` interpretation — ETSI EN 301 775 §4.4.2, Table 3.
//!
//! The 8-bit `data_unit_id` field identifies the kind of each data unit in the
//! PES data field, for `data_identifier` in `0x10`–`0x1F` or `0x99`–`0x9B`.
//! Coded per Table 3 (the authoritative value table).
//!
//! ⚠ Table 1's parse branch routes `0x02`, `0x03`, `0xC0`, **and `0xC1`** to
//! `txt_data_field()`, but Table 3 marks `0xC1` as *reserved → discard*. The
//! spec is internally inconsistent; this crate treats Table 3 as authoritative,
//! so `0xC1` is [`DataUnitId::Reserved`] (see `private/specs-verified/dvb/dvb-vbi/vbi.md`).

/// `data_unit_id` value: EBU Teletext non-subtitle data (`0x02`, Table 3).
pub const ID_EBU_TELETEXT_NON_SUBTITLE: u8 = 0x02;
/// `data_unit_id` value: EBU Teletext subtitle data (`0x03`, Table 3).
pub const ID_EBU_TELETEXT_SUBTITLE: u8 = 0x03;
/// `data_unit_id` value: Inverted Teletext (`0xC0`, Table 3).
pub const ID_INVERTED_TELETEXT: u8 = 0xC0;
/// `data_unit_id` value: VPS (`0xC3`, Table 3).
pub const ID_VPS: u8 = 0xC3;
/// `data_unit_id` value: WSS (`0xC4`, Table 3).
pub const ID_WSS: u8 = 0xC4;
/// `data_unit_id` value: Closed Captioning (`0xC5`, Table 3).
pub const ID_CLOSED_CAPTIONING: u8 = 0xC5;
/// `data_unit_id` value: monochrome 4:2:2 samples (`0xC6`, Table 3).
pub const ID_MONOCHROME_422_SAMPLES: u8 = 0xC6;
/// `data_unit_id` value: stuffing (`0xFF`, Table 3).
pub const ID_STUFFING: u8 = 0xFF;

broadcast_core::spec_enum! {
    /// A decoded `data_unit_id` (ETSI EN 301 775 §4.4.2, Table 3).
    ///
    /// The named variants carry the typed payloads this crate decodes; everything
    /// else falls into [`DataUnitId::Reserved`] or [`DataUnitId::UserDefined`],
    /// preserving the raw byte. Per Table 3 the spec action for the latter two is
    /// "discard".
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum DataUnitId: u8 {
        0x02 => EbuTeletextNonSubtitle "EBU Teletext non-subtitle data",
        0x03 => EbuTeletextSubtitle "EBU Teletext subtitle data",
        /// Table 3: discard.
        0x80..=0xBF => UserDefined "user defined",
        0xC0 => InvertedTeletext "Inverted Teletext",
        /// VPS (Video Programme System).
        0xC3 => Vps "VPS",
        /// WSS (Wide Screen Signalling).
        0xC4 => Wss "WSS",
        /// Line 21, EIA-608 Rev A.
        0xC5 => ClosedCaptioning "Closed Captioning",
        0xC6 => Monochrome422Samples "monochrome 4:2:2 samples",
        /// No data field.
        0xFF => Stuffing "stuffing",
        _ => Reserved ("Reserved for future use (Table 3: discard): `0x00`–`0x01`, `0x04`–`0x7F`, `0xC1`, `0xC2`, `0xC7`–`0xFE`."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn all_u8_round_trip() {
        for raw in 0u16..=0xFF {
            let raw = raw as u8;
            assert_eq!(DataUnitId::from_u8(raw).to_u8(), raw, "raw={raw:#04X}");
        }
    }

    #[test]
    fn c1_is_reserved_not_teletext() {
        // ⚠ Table 1 vs Table 3 conflict: Table 3 wins — 0xC1 is reserved.
        assert_eq!(DataUnitId::from_u8(0xC1), DataUnitId::Reserved(0xC1));
        assert_eq!(DataUnitId::from_u8(0xC2), DataUnitId::Reserved(0xC2));
    }

    #[test]
    fn ranges() {
        assert_eq!(DataUnitId::from_u8(0x00), DataUnitId::Reserved(0x00));
        assert_eq!(DataUnitId::from_u8(0x7F), DataUnitId::Reserved(0x7F));
        assert_eq!(DataUnitId::from_u8(0x80), DataUnitId::UserDefined(0x80));
        assert_eq!(DataUnitId::from_u8(0xBF), DataUnitId::UserDefined(0xBF));
        assert_eq!(DataUnitId::from_u8(0xC7), DataUnitId::Reserved(0xC7));
        assert_eq!(DataUnitId::from_u8(0xFE), DataUnitId::Reserved(0xFE));
    }

    #[test]
    fn display_is_lossless_for_byte_bearing() {
        assert_eq!(DataUnitId::Reserved(0xC1).to_string(), "reserved(0xC1)");
        assert_eq!(
            DataUnitId::UserDefined(0x90).to_string(),
            "user defined(0x90)"
        );
        assert_eq!(DataUnitId::Vps.to_string(), "VPS");
    }
}
