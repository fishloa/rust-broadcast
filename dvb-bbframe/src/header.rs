//! BBHEADER (Base-Band Header) parser and builder.
//!
//! Supports both Normal Mode (NM) and High Efficiency Mode (HEM)
//! per EN 302 755 v1.4.1 §5.1.7.

use broadcast_core::len::need_out;
use broadcast_core::wire::field;
use broadcast_core::{Parse, Serialize};

use crate::crc::crc8;
use crate::error::Error;
use crate::issy::{ISSY_LONG_LEN, ISSY_LONG_LSB_OFFSET, Issy, decode_issy_long, decode_issy_short};
use broadcast_common::wire_enum;

/// Total bytes in a BBHEADER.
pub const BBHEADER_LEN: usize = 10;

/// MATYPE field length in bytes — EN 302 755 Table 1.
const MATYPE_LEN: usize = 2;
/// Width in bytes of a `u16` BBHEADER field.
const U16_LEN: usize = core::mem::size_of::<u16>();
/// BBHEADER byte offsets — EN 302 755 §5.1.7.
const MATYPE_1_OFFSET: usize = 0;
const MATYPE_2_OFFSET: usize = 1;
const UPL_HI_OFFSET: usize = 2;
const UPL_LO_OFFSET: usize = 3;
const DFL_HI_OFFSET: usize = 4;
const DFL_LO_OFFSET: usize = 5;
const SYNC_OFFSET: usize = 6;
const SYNCD_HI_OFFSET: usize = 7;
const SYNCD_LO_OFFSET: usize = 8;
const CRC_OFFSET: usize = 9;

/// Index of ISSY_1LSB within the 3-byte ISSY field — EN 302 755 §5.1.7.
/// Loosest valid DFL upper bound in bits across the standards this crate parses.
///
/// DVB-S2 normal FECFRAME caps the data field near 64800 bits; DVB-T2 is tighter
/// (EN 302 755 Table 2: DFL in [0, 53760]). A BBHEADER does not by itself say
/// which standard produced it, so this generous bound avoids rejecting any valid
/// S2/S2X/T2 frame.
pub const DFL_MAX_BITS: u16 = 64800;

wire_enum! {
    /// Input stream format as described by the TS/GS field (MATYPE-1 bits `[7:6]`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum TsGs: u8, error(Error), invalid(ts_gs) => Error::UnsupportedTsGs { ts_gs },
    {
        /// Generic Packetized Stream.
        Gfps = 0b00,
        /// Transport Stream (MPEG-2 TS, 188-byte packets).
        Ts = 0b11,
        /// Generic Continuous Stream.
        Gcs = 0b01,
        /// Generic Encapsulated Stream.
        Gse = 0b10,
    }
}

impl TsGs {
    #[must_use]
    /// Human-readable spec display name.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Gfps => "GFPS",
            Self::Ts => "TS",
            Self::Gcs => "GCS",
            Self::Gse => "GSE",
        }
    }
}

broadcast_core::impl_spec_display!(TsGs);

wire_enum! {
    /// Operating mode: Normal or High Efficiency.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum Mode: u8, error(Error), invalid(mode) => Error::InvalidMode { mode },
    {
        /// Normal Mode — UPL/SYNC/SYNCD present, CRC-8 per UP.
        Normal = 0,
        /// High Efficiency Mode — ISSY replaces UPL/SYNC, no per-UP CRC-8.
        HighEfficiency = 1,
    }
}

impl Mode {
    #[must_use]
    /// Human-readable spec display name.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::HighEfficiency => "High Efficiency",
        }
    }
}

broadcast_core::impl_spec_display!(Mode);

/// The pair of MATYPE bytes describing the input stream format and mode adaptation.
///
/// Per EN 302 755 Table 1:
/// - MATYPE-1 (byte 0): TS/GS, SIS/MIS, CCM/ACM, ISSYI, NPD, `EXT[1:0]`
/// - MATYPE-2 (byte 1): ISI (0-255) or reserved
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Matype {
    /// Input stream format — see [`TsGs`].
    pub ts_gs: TsGs,
    /// Single-input stream (true) or multi-input stream (false).
    pub sis: bool,
    /// Constant coding and modulation (true) or adaptive (false).
    pub ccm: bool,
    /// Input Stream Synchronization Indicator — ISSY field is active.
    pub issyi: bool,
    /// Null Packet Deletion is active.
    pub npd: bool,
    /// Extension bits — RO in DVB-S2, reserved in DVB-T2.
    pub ext: u8,
    /// Input Stream Identifier — meaningful only if `sis == false`.
    pub isi: u8,
}

impl Matype {
    const MASK_TS_GS: u8 = 0xC0;
    const MASK_SIS: u8 = 0x20;
    const MASK_CCM: u8 = 0x10;
    const MASK_ISSYI: u8 = 0x08;
    const MASK_NPD: u8 = 0x04;
    const MASK_EXT: u8 = 0x03;
    /// Low bit position of the 2-bit TS/GS field in MATYPE-1.
    const TS_GS_SHIFT: u8 = 6;
}

/// Roll-off factor encoded in MATYPE-1 EXT bits `[1:0]` (DVB-S2/S2X context).
///
/// EN 302 307 / EN 302 755 — roll-off is signalled in the MATYPE-1 extension
/// bits when the TS/GS field indicates TS or GFPS.  In DVB-T2 the EXT field is
/// reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RollOff {
    /// 0b00 — α0.35 (0.35).
    Alpha035,
    /// 0b01 — α0.25 (0.25).
    Alpha025,
    /// 0b10 — α0.20 (0.20).
    Alpha020,
    /// 0b11 — reserved / S2X low roll-off.
    Reserved,
}

impl RollOff {
    const CODE_035: u8 = 0b00;
    const CODE_025: u8 = 0b01;
    const CODE_020: u8 = 0b10;
    const CODE_RESERVED: u8 = 0b11;

    /// Decode from 2-bit EXT field.
    /// Decode from 2-bit EXT field.
    #[must_use]
    pub fn from_bits(bits: u8) -> Self {
        match bits & Matype::MASK_EXT {
            Self::CODE_035 => Self::Alpha035,
            Self::CODE_025 => Self::Alpha025,
            Self::CODE_020 => Self::Alpha020,
            _ => Self::Reserved,
        }
    }

    /// Encode to 2-bit value.
    /// Encode to 2-bit value.
    #[must_use]
    pub fn to_bits(self) -> u8 {
        match self {
            Self::Alpha035 => Self::CODE_035,
            Self::Alpha025 => Self::CODE_025,
            Self::Alpha020 => Self::CODE_020,
            Self::Reserved => Self::CODE_RESERVED,
        }
    }

    /// Human-readable roll-off label.
    /// Human-readable spec display name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Alpha035 => "α=0.35",
            Self::Alpha025 => "α=0.25",
            Self::Alpha020 => "α=0.20",
            Self::Reserved => "reserved/S2X-low",
        }
    }
}

broadcast_core::impl_spec_display!(RollOff);

impl Matype {
    /// Decode the roll-off factor from the EXT bits `[1:0]`.
    ///
    /// Meaningful in DVB-S2/S2X context; reserved in DVB-T2.
    #[must_use]
    pub fn roll_off(&self) -> RollOff {
        RollOff::from_bits(self.ext & Self::MASK_EXT)
    }
}

impl TryFrom<[u8; MATYPE_LEN]> for Matype {
    type Error = Error;

    fn try_from(bytes: [u8; MATYPE_LEN]) -> Result<Self, Self::Error> {
        let matype1 = bytes[MATYPE_1_OFFSET];
        let matype2 = bytes[MATYPE_2_OFFSET];

        let ts_gs = TsGs::try_from((matype1 & Matype::MASK_TS_GS) >> Matype::TS_GS_SHIFT)?;
        let sis = matype1 & Matype::MASK_SIS != 0;
        let ccm = matype1 & Matype::MASK_CCM != 0;
        let issyi = matype1 & Matype::MASK_ISSYI != 0;
        let npd = matype1 & Matype::MASK_NPD != 0;
        let ext = matype1 & Matype::MASK_EXT;

        Ok(Matype {
            ts_gs,
            sis,
            ccm,
            issyi,
            npd,
            ext,
            isi: matype2,
        })
    }
}

impl From<Matype> for [u8; MATYPE_LEN] {
    fn from(m: Matype) -> Self {
        // MATYPE-1 layout per EN 302 755 Table 1:
        //   bits 7..6 TS/GS, bit 5 SIS/MIS, bit 4 CCM/ACM,
        //   bit 3 ISSYI, bit 2 NPD, bits 1..0 EXT.
        let mut matype1: u8 = 0;
        matype1 |= (u8::from(m.ts_gs) << Matype::TS_GS_SHIFT) & Matype::MASK_TS_GS;
        if m.sis {
            matype1 |= Matype::MASK_SIS;
        }
        if m.ccm {
            matype1 |= Matype::MASK_CCM;
        }
        if m.issyi {
            matype1 |= Matype::MASK_ISSYI;
        }
        if m.npd {
            matype1 |= Matype::MASK_NPD;
        }
        matype1 |= m.ext & Matype::MASK_EXT;
        [matype1, m.isi]
    }
}

/// Parsed 10-byte BBHEADER.
///
/// Fields vary based on [`Mode`]:
/// - **NM** (MODE=0): `upl`, `sync` are from the header; `issy_in_header` is None.
/// - **HEM** (MODE=1): `upl` and `sync` are both zero; `issy_in_header` carries the
///   3 ISSY bytes that reuse the NM UPL/SYNC layout.
///
/// Detection: `crc8(bytes[0..9]) ^ bytes[9]` yields 0 for NM, 1 for HEM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Bbheader {
    /// MATYPE field.
    pub matype: Matype,
    /// User Packet Length in bits (NM only; 0 in HEM).
    pub upl: u16,
    /// Copy of the User Packet Sync-byte (NM only; 0 in HEM).
    pub sync: u8,
    /// Data Field Length in bits.
    pub dfl: u16,
    /// Distance in bits from DATA FIELD start to the first complete UP beginning.
    pub syncd: u16,
    /// Detected mode (NM vs HEM).
    pub mode: Mode,
    /// 3-byte ISSY from header bytes (HEM only; None in NM).
    pub issy_in_header: Option<[u8; ISSY_LONG_LEN]>,
}

impl<'a> Parse<'a> for Bbheader {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self, Self::Error> {
        let (hdr, _) = bytes
            .split_first_chunk::<BBHEADER_LEN>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: BBHEADER_LEN,
                    have: bytes.len(),
                    what: "BBHEADER",
                },
            ))?;

        let matype_bytes: [u8; MATYPE_LEN] = hdr[MATYPE_1_OFFSET..MATYPE_1_OFFSET + MATYPE_LEN]
            .try_into()
            .unwrap_or_default();
        let matype = Matype::try_from(matype_bytes)?;
        let dfl = u16::from_be_bytes(*field::<U16_LEN>(hdr, DFL_HI_OFFSET, "BBHEADER")?);
        let syncd = u16::from_be_bytes(*field::<U16_LEN>(hdr, SYNCD_HI_OFFSET, "BBHEADER")?);
        let crc_stored = hdr[CRC_OFFSET];

        if dfl > DFL_MAX_BITS {
            return Err(Error::DflOutOfRange {
                dfl,
                max: DFL_MAX_BITS,
            });
        }

        // Mode detection per EN 302 755 §5.1.7: the byte on the wire is
        // `crc8(bytes[0..9]) XOR MODE` (MODE: 0 = NM, 1 = HEM). The XOR is
        // itself the integrity check — corruption that lands `mode_val`
        // outside {0, 1} is rejected by `Mode::try_from` as InvalidMode; a
        // residual flip into the other valid mode is undetectable by design
        // of the spec's scheme (there is no separate "HEM CRC init").
        let computed_crc = crc8(&hdr[..CRC_OFFSET]);
        let mode_val = computed_crc ^ crc_stored;
        let mode = Mode::try_from(mode_val)?;

        let (upl, sync, issy_in_header) = match mode {
            Mode::Normal => (
                u16::from_be_bytes(*field::<U16_LEN>(hdr, UPL_HI_OFFSET, "BBHEADER")?),
                hdr[SYNC_OFFSET],
                None,
            ),
            Mode::HighEfficiency => {
                // In HEM, bytes[2..4] are ISSY_2MSB, byte[6] is ISSY_1LSB —
                // UPL and SYNC are repurposed for ISSY.
                (
                    0,
                    0,
                    Some([hdr[UPL_HI_OFFSET], hdr[UPL_LO_OFFSET], hdr[SYNC_OFFSET]]),
                )
            }
        };

        Ok(Bbheader {
            matype,
            upl,
            sync,
            dfl,
            syncd,
            mode,
            issy_in_header,
        })
    }
}

impl Serialize for Bbheader {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BBHEADER_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        need_out(buf, BBHEADER_LEN, "Bbheader")?;

        // `parse` rejects `dfl > DFL_MAX_BITS`; enforce the same bound on the
        // way out so a mutated/constructed header never serializes into
        // something its own parser refuses.
        if self.dfl > DFL_MAX_BITS {
            return Err(Error::DflOutOfRange {
                dfl: self.dfl,
                max: DFL_MAX_BITS,
            });
        }

        // NM carries `upl`/`sync` on the wire; HEM carries `issy_in_header`
        // (repurposing those same byte positions). A field the declared mode
        // doesn't emit would otherwise be silently dropped instead of erroring.
        match self.mode {
            Mode::Normal => {
                if self.issy_in_header.is_some() {
                    return Err(Error::InconsistentBbheaderMode {
                        mode: self.mode,
                        reason: "issy_in_header is Some but mode is Normal (NM has no header ISSY)",
                    });
                }
            }
            Mode::HighEfficiency => {
                if self.upl != 0 || self.sync != 0 {
                    return Err(Error::InconsistentBbheaderMode {
                        mode: self.mode,
                        reason: "upl/sync are non-zero but mode is HighEfficiency (HEM repurposes those bytes for ISSY)",
                    });
                }
            }
        }

        let ma = <[u8; MATYPE_LEN]>::from(self.matype);
        buf[MATYPE_1_OFFSET..MATYPE_1_OFFSET + MATYPE_LEN].copy_from_slice(&ma);

        match self.mode {
            Mode::Normal => {
                let upl = self.upl.to_be_bytes();
                buf[UPL_HI_OFFSET..UPL_HI_OFFSET + U16_LEN].copy_from_slice(&upl);
                let dfl = self.dfl.to_be_bytes();
                buf[DFL_HI_OFFSET..DFL_HI_OFFSET + U16_LEN].copy_from_slice(&dfl);
                buf[SYNC_OFFSET] = self.sync;
                let syncd = self.syncd.to_be_bytes();
                buf[SYNCD_HI_OFFSET..SYNCD_HI_OFFSET + U16_LEN].copy_from_slice(&syncd);
            }
            Mode::HighEfficiency => {
                if let Some(issy) = self.issy_in_header {
                    buf[UPL_HI_OFFSET..UPL_HI_OFFSET + U16_LEN].copy_from_slice(&issy[..U16_LEN]);
                    let dfl = self.dfl.to_be_bytes();
                    buf[DFL_HI_OFFSET] = dfl[0];
                    buf[DFL_LO_OFFSET] = dfl[1];
                    buf[SYNC_OFFSET] = issy[ISSY_LONG_LSB_OFFSET];
                    let syncd = self.syncd.to_be_bytes();
                    buf[SYNCD_HI_OFFSET] = syncd[0];
                    buf[SYNCD_LO_OFFSET] = syncd[1];
                } else {
                    // No ISSY in header: explicitly zero the three ISSY positions
                    // so serialize_into is fully deterministic regardless of whether
                    // the caller's buffer was zero-initialised or not. Without this,
                    // stale bytes at the repurposed UPL/SYNC positions corrupt the CRC-8.
                    buf[UPL_HI_OFFSET..UPL_HI_OFFSET + U16_LEN].fill(0);
                    let dfl = self.dfl.to_be_bytes();
                    buf[DFL_HI_OFFSET] = dfl[0];
                    buf[DFL_LO_OFFSET] = dfl[1];
                    buf[SYNC_OFFSET] = 0;
                    let syncd = self.syncd.to_be_bytes();
                    buf[SYNCD_HI_OFFSET] = syncd[0];
                    buf[SYNCD_LO_OFFSET] = syncd[1];
                }
            }
        }

        // CRC-8 = crc8(bytes[0..9], init=0x00) XOR MODE
        let computed = crc8(&buf[..CRC_OFFSET]);
        buf[CRC_OFFSET] = computed ^ (self.mode as u8);

        Ok(BBHEADER_LEN)
    }
}

impl Bbheader {
    /// Parse a 10-byte BBHEADER, detecting NM vs HEM automatically.
    ///
    /// Mode detection per EN 302 755 §5.1.7:
    /// `mode = crc8(bytes[0..9]) ^ bytes[9]` (0 = NM, 1 = HEM).
    /// Values other than 0 or 1 return `Error::InvalidMode`.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        <Self as Parse>::parse(bytes)
    }

    /// Serialize the BBHEADER back to its 10-byte wire format, on the stack.
    ///
    /// Fails (rather than panicking or emitting bytes the parser refuses)
    /// with [`Error::DflOutOfRange`] / [`Error::InconsistentBbheaderMode`]
    /// for a hand-built header that violates a wire constraint — see
    /// [`Serialize::serialize_into`].
    pub fn serialize(&self) -> Result<[u8; BBHEADER_LEN], Error> {
        let mut buf = [0u8; BBHEADER_LEN];
        <Self as Serialize>::serialize_into(self, &mut buf)?;
        Ok(buf)
    }

    /// Decode the ISSY field from the header bytes (HEM only).
    ///
    /// In HEM the 3-byte ISSY occupies the UPL/SYNC positions. This method
    /// tries [`decode_issy_long`] first (the common case for 3-byte ISSY);
    /// if that fails because the form bit indicates a short-form ISSY,
    /// falls back to [`decode_issy_short`] on the first 2 bytes.
    ///
    /// Returns `None` in Normal Mode (no ISSY in header) or if decoding
    /// produces an unexpected error.
    #[must_use]
    pub fn issy(&self) -> Option<Issy> {
        let bytes = self.issy_in_header?;
        decode_issy_long(bytes)
            .ok()
            .or_else(|| decode_issy_short([bytes[0], bytes[1]]).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts_gs_try_from_round_trips_every_value() {
        for (byte, v) in [
            (0b00u8, TsGs::Gfps),
            (0b01, TsGs::Gcs),
            (0b10, TsGs::Gse),
            (0b11, TsGs::Ts),
        ] {
            assert_eq!(TsGs::try_from(byte), Ok(v));
            assert_eq!(u8::from(v), byte);
        }
        assert_eq!(TsGs::try_from(4), Err(Error::UnsupportedTsGs { ts_gs: 4 }));
    }

    #[test]
    fn mode_try_from_round_trips_every_value() {
        for (byte, v) in [(0u8, Mode::Normal), (1, Mode::HighEfficiency)] {
            assert_eq!(Mode::try_from(byte), Ok(v));
            assert_eq!(u8::from(v), byte);
        }
        assert_eq!(Mode::try_from(2), Err(Error::InvalidMode { mode: 2 }));
    }

    #[test]
    fn roll_off_decodes_and_encodes_the_two_ext_bits() {
        assert_eq!(RollOff::from_bits(0), RollOff::Alpha035);
        assert_eq!(RollOff::from_bits(1), RollOff::Alpha025);
        assert_eq!(RollOff::from_bits(2), RollOff::Alpha020);
        assert_eq!(RollOff::from_bits(3), RollOff::Reserved);

        for v in 0u8..4 {
            assert_eq!(RollOff::from_bits(v).to_bits(), v);
        }
        assert_eq!(RollOff::Alpha035.to_bits(), 0);
        assert_eq!(RollOff::Alpha025.to_bits(), 1);
        assert_eq!(RollOff::Alpha020.to_bits(), 2);
        assert_eq!(RollOff::Reserved.to_bits(), 3);

        // Only EXT[1:0] selects the factor; higher bits are ignored.
        assert_eq!(RollOff::from_bits(0b101), RollOff::Alpha025);
        assert_eq!(RollOff::from_bits(0b110), RollOff::Alpha020);
        assert_eq!(RollOff::from_bits(0xFF), RollOff::Reserved);
    }

    #[test]
    fn matype_roll_off_reads_ext_low_two_bits() {
        let mut matype = Matype {
            ts_gs: TsGs::Ts,
            sis: true,
            ccm: true,
            issyi: false,
            npd: false,
            ext: 0b10,
            isi: 0,
        };
        assert_eq!(matype.roll_off(), RollOff::Alpha020);
        matype.ext = 0b110;
        assert_eq!(matype.roll_off(), RollOff::Alpha020);
        matype.ext = 0b01;
        assert_eq!(matype.roll_off(), RollOff::Alpha025);
    }

    #[test]
    fn parse_rejects_buffer_shorter_than_10() {
        assert!(matches!(
            &(Bbheader::parse(&[0u8; 9])),
            Err(crate::error::Error::BufferTooShort(..))
        ));
    }

    #[test]
    fn parse_nm_ts_extracts_all_fields() {
        // Craft a valid NM BBHEADER with known values.
        // MATYPE-1 = 0xF0: TS input (0b11), SIS (1), CCM (1), ISSYI (0), NPD (0), EXT (00)
        // MATYPE-2 = 0x00 (single stream)
        // UPL = 0x0718 = 1816 bits (188*8 - CRC-8 - sync = 1504-8 = 1496... let me just pick a value)
        // DFL = 0xBC00 = 50304-50432? Let me pick simpler values.
        let mut hdr = [0u8; BBHEADER_LEN];
        hdr[0] = 0xF0; // MATYPE-1: TS, SIS, CCM
        hdr[1] = 0x00; // MATYPE-2: not MIS
        let upl: u16 = 0x07D0; // 2000 bits = 250 bytes
        hdr[2..4].copy_from_slice(&upl.to_be_bytes());
        let dfl: u16 = 0xBC00; // 48320 bits
        hdr[4..6].copy_from_slice(&dfl.to_be_bytes());
        hdr[6] = 0x47; // SYNC byte
        let syncd: u16 = 0x0000; // First UP aligned
        hdr[7..9].copy_from_slice(&syncd.to_be_bytes());
        hdr[9] = crc8(&hdr[..9]); // CRC-8

        let result = Bbheader::parse(&hdr).unwrap();
        assert_eq!(result.mode, Mode::Normal);
        assert_eq!(result.matype.ts_gs, TsGs::Ts);
        assert!(result.matype.sis);
        assert!(result.matype.ccm);
        assert!(!result.matype.issyi);
        assert!(!result.matype.npd);
        assert_eq!(result.matype.ext, 0);
        assert_eq!(result.matype.isi, 0x00);
        assert_eq!(result.upl, upl);
        assert_eq!(result.sync, 0x47);
        assert_eq!(result.dfl, dfl);
        assert_eq!(result.syncd, syncd);
    }

    #[test]
    fn parse_nm_gcs_treats_sync_as_transport_protocol_byte() {
        let mut hdr = [0u8; BBHEADER_LEN];
        hdr[0] = 0x50; // MATYPE-1: GCS (0b01), SIS, CCM, ISSYI=0, NPD=0, EXT=00
        hdr[1] = 0x00;
        let upl: u16 = 0x0000; // GCS: UPL=0
        hdr[2..4].copy_from_slice(&upl.to_be_bytes());
        let dfl: u16 = 0x4000; // 16384 bits
        hdr[4..6].copy_from_slice(&dfl.to_be_bytes());
        hdr[6] = 0x3C; // GCS: SYNC=0x00-0xB8 for protocol signalling
        let syncd: u16 = 0x0000;
        hdr[7..9].copy_from_slice(&syncd.to_be_bytes());
        hdr[9] = crc8(&hdr[..9]);

        let result = Bbheader::parse(&hdr).unwrap();
        assert_eq!(result.mode, Mode::Normal);
        assert_eq!(result.matype.ts_gs, TsGs::Gcs);
        assert_eq!(result.sync, 0x3C);
        assert_eq!(result.upl, upl);
    }

    #[test]
    fn parse_detects_nm_via_crc_xor_0() {
        // When crc8(init=0) XOR byte[9] == 0, mode is NM
        let mut hdr = [0u8; BBHEADER_LEN];
        hdr[0] = 0xF0;
        hdr[1] = 0x00;
        hdr[2] = 0x07;
        hdr[3] = 0xD0; // UPL
        hdr[4] = 0xBC;
        hdr[5] = 0x00; // DFL
        hdr[6] = 0x47; // SYNC
        hdr[7] = 0x00;
        hdr[8] = 0x00; // SYNCD
        hdr[9] = crc8(&hdr[..9]); // CRC matches init=0x00

        let result = Bbheader::parse(&hdr).unwrap();
        assert_eq!(result.mode, Mode::Normal);
    }

    #[test]
    fn parse_rejects_crc_mismatch_as_invalid_mode() {
        let mut hdr = [0u8; BBHEADER_LEN];
        hdr[0] = 0xF0;
        hdr[1] = 0x00;
        hdr[2] = 0x07;
        hdr[3] = 0xD0;
        hdr[4] = 0xBC;
        hdr[5] = 0x00;
        hdr[6] = 0x47;
        hdr[7] = 0x00;
        hdr[8] = 0x00;
        let crc = crc8(&hdr[..9]);

        for delta in [0x02u8, 0x03, 0x80, 0xFF] {
            hdr[9] = crc ^ delta;
            let err = Bbheader::parse(&hdr).unwrap_err();
            assert!(
                matches!(err, Error::InvalidMode { mode } if mode == delta),
                "CRC byte off by {delta:#04x}: {err:?}"
            );
        }
    }

    #[test]
    fn parse_matype_extracts_ts_gs_enum_for_each_of_gfps_ts_gcs_gse() {
        for (ts_gs_val, expected) in [
            (0b00, TsGs::Gfps),
            (0b01, TsGs::Gcs),
            (0b10, TsGs::Gse),
            (0b11, TsGs::Ts),
        ] {
            let ma1 = (ts_gs_val << 6) | 0x30; // SIS=1, CCM=1, ISSYI=0, NPD=0, EXT=00
            let mut hdr = [0u8; BBHEADER_LEN];
            hdr[0] = ma1;
            hdr[1] = 0x00;
            hdr[2..9].copy_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
            hdr[9] = crc8(&hdr[..9]);
            let result = Bbheader::parse(&hdr).unwrap();
            assert_eq!(result.matype.ts_gs, expected, "ts_gs=0x{ts_gs_val:02b}");
        }
    }

    #[test]
    fn parse_matype_extracts_sis_isi_on_multi_stream() {
        // sis = 0 → MIS, isi is MATYPE-2
        let mut hdr = [0u8; BBHEADER_LEN];
        hdr[0] = 0xD0; // TS/MIS/CCM -> not SIS
        hdr[1] = 0xAB; // ISI = 171
        hdr[2] = 0x07;
        hdr[3] = 0xD0;
        hdr[4] = 0xBC;
        hdr[5] = 0x00;
        hdr[6] = 0x47;
        hdr[7] = 0x00;
        hdr[8] = 0x00;
        hdr[9] = crc8(&hdr[..9]);

        let result = Bbheader::parse(&hdr).unwrap();
        assert!(!result.matype.sis);
        assert_eq!(result.matype.isi, 0xAB);
    }

    #[test]
    fn parse_matype_extracts_roll_off_2_bits_as_ext_for_s2_context() {
        // EXT = 0b11 in NM means reserved/S2X-low roll-off (0b00 is α0.35)
        let mut hdr = [0u8; BBHEADER_LEN];
        hdr[0] = 0xF3; // TS/SIS/CCM, no ISSYI, no NPD, EXT=0b11
        hdr[1] = 0x00;
        hdr[2] = 0x07;
        hdr[3] = 0xD0;
        hdr[4] = 0xBC;
        hdr[5] = 0x00;
        hdr[6] = 0x47;
        hdr[7] = 0x00;
        hdr[8] = 0x00;
        hdr[9] = crc8(&hdr[..9]);

        let result = Bbheader::parse(&hdr).unwrap();
        assert_eq!(result.matype.ext, 0b11);
    }

    #[test]
    fn serialize_nm_produces_expected_bytes() {
        let hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 188 * 8,
            sync: 0x47,
            dfl: 48328,
            syncd: 0,
            mode: Mode::Normal,
            issy_in_header: None,
        };
        let buf = hdr.serialize().unwrap();

        let parsed = Bbheader::parse(&buf).unwrap();
        assert_eq!(parsed.matype.ts_gs, TsGs::Ts);
        assert!(parsed.matype.sis);
        assert!(parsed.matype.ccm);
        assert_eq!(parsed.upl, 188 * 8);
        assert_eq!(parsed.sync, 0x47);
        assert_eq!(parsed.dfl, 48328);
        assert_eq!(parsed.syncd, 0);
        assert_eq!(parsed.mode, Mode::Normal);
    }

    #[test]
    fn serialize_round_trip_nm_ts_preserves_every_field() {
        let orig = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: true,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 1504,
            sync: 0x47,
            dfl: 48328,
            syncd: 0,
            mode: Mode::Normal,
            issy_in_header: None,
        };
        let buf = orig.serialize().unwrap();
        let parsed = Bbheader::parse(&buf).unwrap();
        assert_eq!(orig.matype.ts_gs, parsed.matype.ts_gs);
        assert_eq!(orig.matype.sis, parsed.matype.sis);
        assert_eq!(orig.matype.ccm, parsed.matype.ccm);
        assert_eq!(orig.matype.issyi, parsed.matype.issyi);
        assert_eq!(orig.matype.npd, parsed.matype.npd);
        assert_eq!(orig.matype.ext, parsed.matype.ext);
        assert_eq!(orig.matype.isi, parsed.matype.isi);
        assert_eq!(orig.upl, parsed.upl);
        assert_eq!(orig.sync, parsed.sync);
        assert_eq!(orig.dfl, parsed.dfl);
        assert_eq!(orig.syncd, parsed.syncd);
        assert_eq!(orig.mode, parsed.mode);
    }

    #[test]
    fn serialize_round_trip_nm_gcs() {
        let orig = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Gcs,
                sis: true,
                ccm: false,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0x00,
            dfl: 16384,
            syncd: 0,
            mode: Mode::Normal,
            issy_in_header: None,
        };
        let buf = orig.serialize().unwrap();
        let parsed = Bbheader::parse(&buf).unwrap();
        assert_eq!(orig.matype.ts_gs, parsed.matype.ts_gs);
        assert_eq!(orig.matype.sis, parsed.matype.sis);
        assert_eq!(orig.matype.ccm, parsed.matype.ccm);
        assert_eq!(orig.dfl, parsed.dfl);
        assert_eq!(orig.syncd, parsed.syncd);
        assert_eq!(orig.mode, parsed.mode);
    }

    #[test]
    fn serialize_crc8_always_matches_bytes_0_to_8() {
        let hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Gse,
                sis: true,
                ccm: true,
                issyi: true,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0xFF,
            dfl: 32768,
            syncd: 0,
            mode: Mode::Normal,
            issy_in_header: None,
        };
        let buf = hdr.serialize().unwrap();
        let computed = crc8(&buf[..9]);
        assert_eq!(computed ^ buf[9], 0); // XOR with MODE must give 0 for NM
        assert_eq!(buf[9], computed); // MODE=0 means they must be equal
    }

    #[test]
    fn parse_detects_hem_via_crc_xor_1() {
        // Real DVB-T2 BBFRAME header from Rai T2-MI. Mode=HEM is detected by crc8(init=0) XOR stored = 1.
        let hdr: [u8; BBHEADER_LEN] = [0xf8, 0x00, 0xa4, 0x28, 0xbc, 0xc8, 0xe2, 0x03, 0x50, 0x1f];
        let result = Bbheader::parse(&hdr).unwrap();
        assert_eq!(result.mode, Mode::HighEfficiency);
    }

    #[test]
    fn parse_hem_extracts_matype_dfl_syncd() {
        let hdr: [u8; BBHEADER_LEN] = [0xf8, 0x00, 0xa4, 0x28, 0xbc, 0xc8, 0xe2, 0x03, 0x50, 0x1f];
        let result = Bbheader::parse(&hdr).unwrap();
        assert_eq!(result.mode, Mode::HighEfficiency);
        assert_eq!(result.matype.ts_gs, TsGs::Ts);
        assert!(result.matype.sis);
        assert!(result.matype.ccm);
        assert!(result.matype.issyi);
        assert!(!result.matype.npd);
        assert_eq!(result.matype.ext, 0);
        assert_eq!(result.dfl, 48328);
        assert_eq!(result.syncd, 0x0350);
    }

    #[test]
    fn parse_hem_preserves_three_issy_bytes() {
        let hdr: [u8; BBHEADER_LEN] = [0xf8, 0x00, 0xa4, 0x28, 0xbc, 0xc8, 0xe2, 0x03, 0x50, 0x1f];
        let result = Bbheader::parse(&hdr).unwrap();
        let issy = result.issy_in_header.unwrap();
        // ISSY in HEM: bytes[2..4] = ISSY_2MSB, byte[6] = ISSY_1LSB
        assert_eq!(issy, [0xa4, 0x28, 0xe2]);
    }

    #[test]
    fn issy_accessor_decodes_hem_iscr_long() {
        // Real HEM fixture: ISSY bytes [0xa4, 0x28, 0xe2]
        // byte0=0xa4, bit7=1 (long form), bit6=0 (ISCR long)
        // payload = (0xa4 & 0x3F)<<16 | 0x28<<8 | 0xe2 = 0x2428e2
        let hdr: [u8; BBHEADER_LEN] = [0xf8, 0x00, 0xa4, 0x28, 0xbc, 0xc8, 0xe2, 0x03, 0x50, 0x1f];
        let result = Bbheader::parse(&hdr).unwrap();
        let issy = result.issy().expect("ISSY decode from HEM header");
        assert_eq!(issy, Issy::IscrLong(0x0024_28E2));
    }

    #[test]
    fn issy_accessor_returns_none_for_nm() {
        let mut hdr = [0u8; BBHEADER_LEN];
        hdr[0] = 0xF0;
        hdr[1] = 0x00;
        hdr[2] = 0x07;
        hdr[3] = 0xD0;
        hdr[4] = 0xBC;
        hdr[5] = 0x00;
        hdr[6] = 0x47;
        hdr[7] = 0x00;
        hdr[8] = 0x00;
        hdr[9] = crc8(&hdr[..9]);
        let result = Bbheader::parse(&hdr).unwrap();
        assert_eq!(result.mode, Mode::Normal);
        assert!(result.issy().is_none());
    }

    #[test]
    fn issy_accessor_falls_back_to_short_form() {
        // HEM with ISSY bytes [0x7A, 0xBC, 0x00]: bit7=0 → short form.
        // decode_issy_long fails, falls back to decode_issy_short([0x7A, 0xBC])
        // → IscrShort(0x7ABC)
        let hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: true,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0,
            dfl: 50000,
            syncd: 100,
            mode: Mode::HighEfficiency,
            issy_in_header: Some([0x7A, 0xBC, 0x00]),
        };
        let issy = hdr.issy().expect("short-form ISSY fallback");
        assert_eq!(issy, Issy::IscrShort(0x7ABC));
    }

    #[test]
    fn parse_hem_leaves_upl_bits_as_zero_and_sync_as_zero() {
        let hdr: [u8; BBHEADER_LEN] = [0xf8, 0x00, 0xa4, 0x28, 0xbc, 0xc8, 0xe2, 0x03, 0x50, 0x1f];
        let result = Bbheader::parse(&hdr).unwrap();
        assert_eq!(result.upl, 0);
        assert_eq!(result.sync, 0);
    }

    #[test]
    fn parse_hem_rejects_when_mode_xor_not_0_or_1() {
        // Create a header where crc8^byte[9] gives 2 (reserved)
        let mut hdr = [0u8; BBHEADER_LEN];
        hdr[0] = 0xF0;
        hdr[1] = 0x00;
        hdr[2] = 0x00;
        hdr[3] = 0x00;
        hdr[4] = 0x00;
        hdr[5] = 0x00;
        hdr[6] = 0x00;
        hdr[7] = 0x00;
        hdr[8] = 0x00;
        hdr[9] = crc8(&hdr[..9]) ^ 0x02; // XOR with reserved value 2
        assert!(matches!(
            &(Bbheader::parse(&hdr)),
            Err(crate::error::Error::InvalidMode { .. })
        ));
    }

    #[test]
    fn parse_same_bytes_different_mode_byte_produces_different_bbheader() {
        // Two headers that differ only in byte[9] (CRC-8 MODE byte)
        let mut hdr1 = [0xF8, 0x00, 0x00, 0x00, 0xBC, 0xC8, 0x00, 0x03, 0x50, 0x00];
        hdr1[9] = crc8(&hdr1[..9]); // NM
        let mut hdr2 = hdr1;
        hdr2[9] ^= 0x01; // HEM

        let result1 = Bbheader::parse(&hdr1).unwrap();
        let result2 = Bbheader::parse(&hdr2).unwrap();
        assert_eq!(result1.mode, Mode::Normal);
        assert_eq!(result2.mode, Mode::HighEfficiency);
    }

    #[test]
    fn serialize_hem_round_trip() {
        let orig = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: true,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,  // not used in HEM
            sync: 0, // not used in HEM
            dfl: 48328,
            syncd: 848,
            mode: Mode::HighEfficiency,
            issy_in_header: Some([0xA4, 0x28, 0xE2]),
        };
        let buf = orig.serialize().unwrap();
        let parsed = Bbheader::parse(&buf).unwrap();
        assert_eq!(orig.mode, parsed.mode);
        assert_eq!(orig.matype.ts_gs, parsed.matype.ts_gs);
        assert_eq!(orig.dfl, parsed.dfl);
        assert_eq!(orig.syncd, parsed.syncd);
        assert_eq!(orig.issy_in_header, parsed.issy_in_header);
    }

    #[test]
    fn serialize_hem_sets_crc_xor_mode_byte_correctly() {
        let hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0x05,
            },
            upl: 0,
            sync: 0,
            dfl: 48000,
            syncd: 0,
            mode: Mode::HighEfficiency,
            issy_in_header: Some([0x00, 0x00, 0x00]),
        };
        let buf = hdr.serialize().unwrap();
        let computed = crc8(&buf[..9]);
        // MODE=1: stored = computed XOR 1
        assert_eq!(buf[9], computed ^ 1);
    }

    #[test]
    fn serialize_hem_with_issy_bytes_zero_writes_expected_layout() {
        let hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: true,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0,
            dfl: 50000,
            syncd: 100,
            mode: Mode::HighEfficiency,
            issy_in_header: Some([0x00, 0x00, 0x00]),
        };
        let buf = hdr.serialize().unwrap();
        let parsed = Bbheader::parse(&buf).unwrap();
        assert_eq!(parsed.mode, Mode::HighEfficiency);
        assert_eq!(parsed.issy_in_header, Some([0x00, 0x00, 0x00]));
        assert_eq!(parsed.dfl, 50000);
        assert_eq!(parsed.syncd, 100);
    }

    #[test]
    fn parse_valid_dvbt2_hem_bbframe_rai() {
        // Real DVB-T2 BBFRAME header from Rai T2-MI (12606V, ISI 5, PLP 0).
        let hdr: [u8; BBHEADER_LEN] = [0xf8, 0x00, 0xa4, 0x28, 0xbc, 0xc8, 0xe2, 0x03, 0x50, 0x1f];
        assert_eq!(Bbheader::parse(&hdr).unwrap().dfl, 48328);
    }

    #[test]
    fn exhaustive_tsgs_sweep() {
        let mut matched = 0u16;
        for byte in 0u8..=0xFF {
            if let Ok(v) = TsGs::try_from(byte) {
                assert_eq!(v as u8, byte, "round-trip failed for {byte:#04x}");
                matched += 1;
            }
        }
        assert_eq!(matched, 4, "expected 4 matched variants");
    }

    #[test]
    fn exhaustive_mode_sweep() {
        let mut matched = 0u16;
        for byte in 0u8..=0xFF {
            if let Ok(v) = Mode::try_from(byte) {
                assert_eq!(v as u8, byte, "round-trip failed for {byte:#04x}");
                matched += 1;
            }
        }
        assert_eq!(matched, 2, "expected 2 matched variants");
    }

    #[test]
    fn trait_parse_and_serialize_round_trip() {
        let orig = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Gse,
                sis: true,
                ccm: true,
                issyi: true,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0xFF,
            dfl: 32768,
            syncd: 0,
            mode: Mode::Normal,
            issy_in_header: None,
        };
        let v = <Bbheader as Serialize>::try_to_bytes(&orig).unwrap();
        let parsed = <Bbheader as Parse>::parse(&v).unwrap();
        assert_eq!(orig.matype, parsed.matype);
        assert_eq!(orig.upl, parsed.upl);
        assert_eq!(orig.sync, parsed.sync);
        assert_eq!(orig.dfl, parsed.dfl);
        assert_eq!(orig.syncd, parsed.syncd);
        assert_eq!(orig.mode, parsed.mode);
    }

    #[test]
    fn serialize_into_hem_no_issy_is_deterministic_regardless_of_buffer_content() {
        // BUG 1 regression: HEM + issy_in_header=None leaves buf[2], buf[3], buf[6]
        // untouched. A pre-filled (0xFF) buffer must produce the same bytes as
        // to_bytes() which zero-inits.
        let hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0,
            dfl: 48000,
            syncd: 256,
            mode: Mode::HighEfficiency,
            issy_in_header: None,
        };

        // Reference: to_bytes() zero-inits so those bytes come out 0.
        let clean = <Bbheader as Serialize>::try_to_bytes(&hdr).unwrap();

        // Dirty buffer pre-filled with 0xFF — buf[2], buf[3], buf[6] would keep
        // 0xFF if the else-branch doesn't explicitly zero them.
        let mut dirty = [0xFFu8; BBHEADER_LEN];
        hdr.serialize_into(&mut dirty).unwrap();

        assert_eq!(
            clean.as_slice(),
            dirty.as_slice(),
            "serialize_into into dirty buffer must produce identical bytes to to_bytes()"
        );

        // Also verify re-parsing succeeds with correct fields.
        // In HEM the parser always fills issy_in_header — zeros here because we
        // set None (no ISSY) in the struct, which serialises the ISSY bytes as 0.
        let parsed = Bbheader::parse(&dirty).unwrap();
        assert_eq!(parsed.mode, Mode::HighEfficiency);
        assert_eq!(parsed.issy_in_header, Some([0, 0, 0]));
        assert_eq!(parsed.dfl, 48000);
        assert_eq!(parsed.syncd, 256);
    }

    #[test]
    fn serialize_into_rejects_buffer_too_small() {
        let hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0x47,
            dfl: 0,
            syncd: 0,
            mode: Mode::Normal,
            issy_in_header: None,
        };
        let mut small = [0u8; BBHEADER_LEN - 1];
        let err = hdr.serialize_into(&mut small).unwrap_err();
        assert_eq!(
            err,
            Error::OutputBufferTooSmall(broadcast_core::error::OutputBufferTooSmall {
                need: BBHEADER_LEN,
                have: small.len(),
                what: "Bbheader",
            })
        );
    }

    /// The infallible-looking `serialize()` convenience used to route through
    /// `to_bytes()`, which panics on an invalid hand-built header. It now
    /// returns the serializer's error.
    #[test]
    fn serialize_returns_error_instead_of_panicking_on_invalid_header() {
        let hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0,
            dfl: DFL_MAX_BITS + 1,
            syncd: 0,
            mode: Mode::Normal,
            issy_in_header: None,
        };
        assert!(matches!(hdr.serialize(), Err(Error::DflOutOfRange { .. })));
    }

    #[test]
    fn serialize_into_rejects_dfl_out_of_range() {
        // W-BB-2: DFL exceeding DFL_MAX_BITS must be rejected on serialize,
        // not silently serialized into something the parser refuses.
        let mut hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0,
            dfl: DFL_MAX_BITS + 1,
            syncd: 0,
            mode: Mode::Normal,
            issy_in_header: None,
        };

        let mut buf = [0u8; BBHEADER_LEN];
        let err = hdr.serialize_into(&mut buf).unwrap_err();
        assert_eq!(
            err,
            Error::DflOutOfRange {
                dfl: DFL_MAX_BITS + 1,
                max: DFL_MAX_BITS,
            }
        );

        // Verify the parser also rejects it (round-trip invariant).
        hdr.dfl = DFL_MAX_BITS + 100;
        let err = hdr.serialize_into(&mut buf).unwrap_err();
        match err {
            Error::DflOutOfRange { dfl, max } => {
                assert_eq!(dfl, DFL_MAX_BITS + 100);
                assert_eq!(max, DFL_MAX_BITS);
            }
            _ => panic!("expected DflOutOfRange, got {err}"),
        }
    }

    #[test]
    fn serialize_into_rejects_normal_mode_with_issy_in_header() {
        // W-BB-2: Normal Mode (NM) does not carry ISSY in the header.
        // If issy_in_header is Some, serialization would silently drop it.
        // Must error instead.
        let hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0,
            dfl: 16000,
            syncd: 0,
            mode: Mode::Normal,
            issy_in_header: Some([1, 2, 3]),
        };

        let mut buf = [0u8; BBHEADER_LEN];
        let err = hdr.serialize_into(&mut buf).unwrap_err();
        match err {
            Error::InconsistentBbheaderMode { mode, reason } => {
                assert_eq!(mode, Mode::Normal);
                assert!(reason.contains("issy_in_header"));
                assert!(reason.contains("Normal"));
            }
            _ => panic!("expected InconsistentBbheaderMode, got {err}"),
        }
    }

    #[test]
    fn serialize_into_rejects_hem_with_nonzero_upl_or_sync() {
        // W-BB-2: High Efficiency Mode (HEM) repurposes UPL/SYNC byte positions
        // for ISSY. If upl or sync are non-zero, serialization would either
        // silently drop them or corrupt the ISSY. Must error instead.

        // Test with upl != 0
        let hdr_upl = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: true,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 1024, // Non-zero: will be dropped or misplaced
            sync: 0,
            dfl: 16000,
            syncd: 0,
            mode: Mode::HighEfficiency,
            issy_in_header: Some([0, 0, 0]),
        };

        let mut buf = [0u8; BBHEADER_LEN];
        let err = hdr_upl.serialize_into(&mut buf).unwrap_err();
        match err {
            Error::InconsistentBbheaderMode { mode, reason } => {
                assert_eq!(mode, Mode::HighEfficiency);
                assert!(reason.contains("upl/sync"));
                assert!(reason.contains("HighEfficiency"));
            }
            _ => panic!("expected InconsistentBbheaderMode for upl!=0, got {err}"),
        }

        // Test with sync != 0
        let hdr_sync = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: true,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0x42, // Non-zero: will be dropped or misplaced
            dfl: 16000,
            syncd: 0,
            mode: Mode::HighEfficiency,
            issy_in_header: Some([0, 0, 0]),
        };

        let err = hdr_sync.serialize_into(&mut buf).unwrap_err();
        match err {
            Error::InconsistentBbheaderMode { mode, reason } => {
                assert_eq!(mode, Mode::HighEfficiency);
                assert!(reason.contains("upl/sync"));
            }
            _ => panic!("expected InconsistentBbheaderMode for sync!=0, got {err}"),
        }
    }

    #[test]
    fn serialize_hem_with_zero_upl_and_sync_succeeds() {
        // W-BB-2: HEM with upl=0 and sync=0 is valid (those fields don't carry
        // on the wire in HEM). Should serialize and round-trip correctly.
        let orig = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: true,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 0,
            sync: 0,
            dfl: 24000,
            syncd: 512,
            mode: Mode::HighEfficiency,
            issy_in_header: Some([0xAA, 0xBB, 0xCC]),
        };

        let v = <Bbheader as Serialize>::try_to_bytes(&orig).unwrap();
        let parsed = <Bbheader as Parse>::parse(&v).unwrap();
        assert_eq!(parsed.mode, Mode::HighEfficiency);
        assert_eq!(parsed.dfl, 24000);
        assert_eq!(parsed.syncd, 512);
        assert_eq!(parsed.issy_in_header, Some([0xAA, 0xBB, 0xCC]));
    }

    #[test]
    fn serialize_normal_mode_with_none_issy_succeeds() {
        // W-BB-2: NM with issy_in_header=None is valid and should round-trip.
        let orig = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0x00,
            },
            upl: 1024,
            sync: 0x47,
            dfl: 32000,
            syncd: 256,
            mode: Mode::Normal,
            issy_in_header: None,
        };

        let v = <Bbheader as Serialize>::try_to_bytes(&orig).unwrap();
        let parsed = <Bbheader as Parse>::parse(&v).unwrap();
        assert_eq!(parsed.mode, Mode::Normal);
        assert_eq!(parsed.upl, 1024);
        assert_eq!(parsed.sync, 0x47);
        assert_eq!(parsed.dfl, 32000);
        assert_eq!(parsed.syncd, 256);
    }
}
