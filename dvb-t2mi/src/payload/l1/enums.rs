//! Enumerations for EN 302 755 §7.2 L1-pre / L1-post signalling fields.
//!
//! Every enum has a `Reserved(u8)` catch-all so parsing never fails on
//! reserved/future values. Use `from_u8` / `to_u8` for lossless round-trips.
//! PAPR and PLP code-rate decoding are version/profile-dependent and are
//! handled as methods on `L1Pre` and `PlpConfig` (see `pre.rs` / `post.rs`).

broadcast_common::spec_enum! {
    /// Transmitter input stream types — EN 302 755 §7.2.2 Table 21 (8-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum TxInputStreamType: u8 = pub from_u8 / pub to_u8 {
        /// Transport Stream (TS) only.
        0x00 => TsOnly "TS",
        /// Generic Stream (GSE and/or GFPS and/or GCS) but not TS.
        0x01 => GenericStream "Generic Stream",
        /// Both TS and Generic Stream.
        0x02 => Both "TS + Generic",
        _ => Reserved,
    }
}

const GUARD_INTERVAL_MASK: u8 = 0x07;

broadcast_common::spec_enum! {
    /// Guard interval — EN 302 755 §7.2.2 Table 22 (3-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum GuardInterval: u8 = pub from_u8 & GUARD_INTERVAL_MASK / pub to_u8 {
        0b000 => G1_32 "1/32",
        0b001 => G1_16 "1/16",
        0b010 => G1_8 "1/8",
        0b011 => G1_4 "1/4",
        0b100 => G1_128 "1/128",
        0b101 => G19_128 "19/128",
        0b110 => G19_256 "19/256",
        _ => Reserved,
    }
}

const L1_MODULATION_MASK: u8 = 0x0F;

broadcast_common::spec_enum! {
    /// L1-post constellation — EN 302 755 §7.2.2 Table 24 (4-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum L1Modulation: u8 = pub from_u8 & L1_MODULATION_MASK / pub to_u8 {
        0b0000 => Bpsk "BPSK",
        0b0001 => Qpsk "QPSK",
        0b0010 => Qam16 "16-QAM",
        0b0011 => Qam64 "64-QAM",
        _ => Reserved,
    }
}

const L1_CODE_RATE_MASK: u8 = 0x03;

/// L1-post code rate — EN 302 755 §7.2.2 Table 25 (2-bit field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum L1CodeRate {
    /// 00 — 1/2.
    R1_2,
    /// All other values — reserved.
    Reserved(u8),
}

impl L1CodeRate {
    /// Decode from the 2-bit wire value.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v & L1_CODE_RATE_MASK {
            0 => Self::R1_2,
            other => Self::Reserved(other),
        }
    }

    /// Encode to the 2-bit wire value.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::R1_2 => 0,
            Self::Reserved(v) => v,
        }
    }
}

const L1_FEC_TYPE_MASK: u8 = 0x03;

/// L1-post FEC type — EN 302 755 §7.2.2 Table 26 (2-bit field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum L1FecType {
    /// 00 — LDPC 16K.
    Ldpc16K,
    /// All other values — reserved.
    Reserved(u8),
}

impl L1FecType {
    /// Decode from the 2-bit wire value.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v & L1_FEC_TYPE_MASK {
            0 => Self::Ldpc16K,
            other => Self::Reserved(other),
        }
    }

    /// Encode to the 2-bit wire value.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Ldpc16K => 0,
            Self::Reserved(v) => v,
        }
    }
}

const PILOT_PATTERN_MASK: u8 = 0x0F;

broadcast_common::spec_enum! {
    /// Scattered pilot pattern — EN 302 755 §7.2.2 Table 27 (4-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum PilotPattern: u8 = pub from_u8 & PILOT_PATTERN_MASK / pub to_u8 {
        0b0000 => Pp1 "PP1",
        0b0001 => Pp2 "PP2",
        0b0010 => Pp3 "PP3",
        0b0011 => Pp4 "PP4",
        0b0100 => Pp5 "PP5",
        0b0101 => Pp6 "PP6",
        0b0110 => Pp7 "PP7",
        0b0111 => Pp8 "PP8",
        _ => Reserved,
    }
}

const T2_VERSION_MASK: u8 = 0x0F;

broadcast_common::spec_enum! {
    /// T2 version field — EN 302 755 §7.2.2 Table 28 (4-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum T2Version: u8 = pub from_u8 & T2_VERSION_MASK / pub to_u8 {
        /// Specification version 1.1.1.
        0b0000 => V1_1_1 "1.1.1",
        /// Specification version 1.2.1.
        0b0001 => V1_2_1 "1.2.1",
        /// Specification version 1.3.1.
        0b0010 => V1_3_1 "1.3.1",
        _ => Reserved,
    }
}

const PLP_TYPE_MASK: u8 = 0x07;

broadcast_common::spec_enum! {
    /// PLP type — EN 302 755 §7.2.3.1 Table 30 (3-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum PlpType: u8 = pub from_u8 & PLP_TYPE_MASK / pub to_u8 {
        /// Common PLP.
        0b000 => Common "Common",
        /// Data PLP Type 1.
        0b001 => DataType1 "Data Type 1",
        /// Data PLP Type 2.
        0b010 => DataType2 "Data Type 2",
        _ => Reserved,
    }
}

const PLP_PAYLOAD_TYPE_MASK: u8 = 0x1F;

broadcast_common::spec_enum! {
    /// PLP payload type — EN 302 755 §7.2.3.1 Table 31 (5-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum PlpPayloadType: u8 = pub from_u8 & PLP_PAYLOAD_TYPE_MASK / pub to_u8 {
        0b00000 => Gfps "GFPS",
        0b00001 => Gcs "GCS",
        0b00010 => Gse "GSE",
        0b00011 => Ts "TS",
        _ => Reserved,
    }
}

const PLP_MODULATION_MASK: u8 = 0x07;

broadcast_common::spec_enum! {
    /// PLP modulation — EN 302 755 §7.2.3.1 Table 33 (3-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum PlpModulation: u8 = pub from_u8 & PLP_MODULATION_MASK / pub to_u8 {
        0b000 => Qpsk "QPSK",
        0b001 => Qam16 "16-QAM",
        0b010 => Qam64 "64-QAM",
        0b011 => Qam256 "256-QAM",
        _ => Reserved,
    }
}

const PLP_FEC_TYPE_MASK: u8 = 0x03;

broadcast_common::spec_enum! {
    /// PLP FEC type — EN 302 755 §7.2.3.1 Table 34 (2-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum PlpFecType: u8 = pub from_u8 & PLP_FEC_TYPE_MASK / pub to_u8 {
        0b00 => Ldpc16K "16K LDPC",
        0b01 => Ldpc64K "64K LDPC",
        _ => Reserved,
    }
}

const PLP_MODE_MASK: u8 = 0x03;

broadcast_common::spec_enum! {
    /// PLP mode — EN 302 755 §7.2.3.1 Table 35 (2-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum PlpMode: u8 = pub from_u8 & PLP_MODE_MASK / pub to_u8 {
        /// Not specified (valid only if T2_VERSION='0000').
        0b00 => NotSpecified "Not specified",
        /// Normal Mode.
        0b01 => Normal "Normal",
        /// High Efficiency Mode.
        0b10 => HighEfficiency "High Efficiency",
        _ => Reserved,
    }
}

const AUX_STREAM_TYPE_MASK: u8 = 0x0F;

/// Auxiliary stream type — EN 302 755 §7.2.3.1 Table 36 (4-bit field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum AuxStreamType {
    /// 0000 — TX-SIG (see ETSI TS 102 992).
    TxSig,
    /// All other values — reserved.
    Reserved(u8),
}

impl AuxStreamType {
    /// Decode from the 4-bit wire value.
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v & AUX_STREAM_TYPE_MASK {
            0 => Self::TxSig,
            other => Self::Reserved(other),
        }
    }

    /// Encode to the 4-bit wire value.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::TxSig => 0,
            Self::Reserved(v) => v,
        }
    }
}

const PAPR_REDUCTION_V0_MASK: u8 = 0x0F;

broadcast_common::spec_enum! {
    /// PAPR reduction for T2_VERSION = '0000' — EN 302 755 §7.2.2 Table 23a (4-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum PaprReductionV0: u8 = pub from_u8 & PAPR_REDUCTION_V0_MASK / pub to_u8 {
        /// No PAPR reduction is used.
        0b0000 => NoReduction "No PAPR reduction",
        /// ACE-PAPR only is used.
        0b0001 => AceOnly "ACE-PAPR only",
        /// TR-PAPR only is used.
        0b0010 => TrOnly "TR-PAPR only",
        /// Both ACE and TR are used.
        0b0011 => AceAndTr "ACE and TR",
        _ => Reserved,
    }
}

const PAPR_REDUCTION_VN_MASK: u8 = 0x0F;

broadcast_common::spec_enum! {
    /// PAPR reduction for T2_VERSION > '0000' — EN 302 755 §7.2.2 Table 23b (4-bit field).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum PaprReductionVn: u8 = pub from_u8 & PAPR_REDUCTION_VN_MASK / pub to_u8 {
        /// L1-ACE is used and TR is used on P2 symbols only.
        0b0000 => L1AceTrOnP2 "L1-ACE, TR on P2 only",
        /// L1-ACE and ACE only are used.
        0b0001 => L1AceAndAce "L1-ACE and ACE",
        /// L1-ACE and TR only are used.
        0b0010 => L1AceAndTr "L1-ACE and TR",
        /// L1-ACE, ACE and TR are used.
        0b0011 => L1AceAceAndTr "L1-ACE, ACE and TR",
        _ => Reserved,
    }
}

/// Version-tagged PAPR reduction result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PaprReduction {
    /// Decoded using Table 23a (T2_VERSION = '0000').
    V0(PaprReductionV0),
    /// Decoded using Table 23b (T2_VERSION > '0000').
    Vn(PaprReductionVn),
}

const PLP_CODE_RATE_MASK: u8 = 0x07;

broadcast_common::spec_enum! {
    /// PLP code rate (T2-base profile column) — EN 302 755 §7.2.3.1 Table 32 (3-bit field).
    ///
    /// The T2-Lite column differs (see Table 32); this enum decodes the T2-base column only.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum PlpCodeRate: u8 = pub from_u8 & PLP_CODE_RATE_MASK / pub to_u8 {
        0b000 => R1_2 "1/2",
        0b001 => R3_5 "3/5",
        0b010 => R2_3 "2/3",
        0b011 => R3_4 "3/4",
        0b100 => R4_5 "4/5",
        0b101 => R5_6 "5/6",
        _ => Reserved,
    }
}

// ── §204 spec-label convention ──────────────────────────────────────────────
// Each enum exposes `name() -> &'static str` (the spec token; reserved/unknown
// → "reserved") and a `Display` impl via `impl_spec_display!`, which preserves
// the byte on the `Reserved(u8)` arm as `reserved(0x..)`. Labels use EN 302 755
// spec notation (Tables 21–36, 23a/23b).

impl L1CodeRate {
    /// Human-readable spec label (EN 302 755 Table 25).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::R1_2 => "1/2",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(L1CodeRate, Reserved);

impl L1FecType {
    /// Human-readable spec label (EN 302 755 Table 26).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ldpc16K => "16K LDPC",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(L1FecType, Reserved);

impl AuxStreamType {
    /// Human-readable spec label (EN 302 755 Table 36).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::TxSig => "TX-SIG",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(AuxStreamType, Reserved);

impl PaprReduction {
    /// Human-readable spec label, delegating to the version-specific table.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::V0(inner) => inner.name(),
            Self::Vn(inner) => inner.name(),
        }
    }
}
broadcast_core::impl_spec_display!(PaprReduction);

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn spec_label_known_and_reserved() {
        assert_eq!(GuardInterval::G19_256.name(), "19/256");
        assert_eq!(GuardInterval::G19_256.to_string(), "19/256");
        assert_eq!(PlpModulation::Qam256.to_string(), "256-QAM");
        // reserved: name() is lossy, Display preserves the byte
        assert_eq!(GuardInterval::Reserved(0x07).name(), "reserved");
        assert_eq!(GuardInterval::Reserved(0x07).to_string(), "reserved(0x07)");
        assert_eq!(
            PaprReduction::V0(PaprReductionV0::AceOnly).to_string(),
            "ACE-PAPR only"
        );
    }

    #[test]
    fn tx_input_stream_type_round_trip() {
        for v in 0u8..=2 {
            let e = TxInputStreamType::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, TxInputStreamType::Reserved(_)));
        }
        assert!(matches!(
            TxInputStreamType::from_u8(3),
            TxInputStreamType::Reserved(3)
        ));
        assert!(matches!(
            TxInputStreamType::from_u8(0xFF),
            TxInputStreamType::Reserved(0xFF)
        ));
    }

    #[test]
    fn guard_interval_round_trip() {
        for v in 0u8..=6 {
            let e = GuardInterval::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, GuardInterval::Reserved(_)));
        }
        assert!(matches!(
            GuardInterval::from_u8(7),
            GuardInterval::Reserved(7)
        ));
    }

    #[test]
    fn l1_modulation_round_trip() {
        for v in 0u8..=3 {
            let e = L1Modulation::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, L1Modulation::Reserved(_)));
        }
        assert!(matches!(
            L1Modulation::from_u8(0x0F),
            L1Modulation::Reserved(_)
        ));
    }

    #[test]
    fn l1_code_rate_round_trip() {
        assert_eq!(L1CodeRate::from_u8(0).to_u8(), 0);
        assert!(!matches!(L1CodeRate::from_u8(0), L1CodeRate::Reserved(_)));
        assert!(matches!(L1CodeRate::from_u8(1), L1CodeRate::Reserved(1)));
        assert!(matches!(L1CodeRate::from_u8(3), L1CodeRate::Reserved(3)));
    }

    #[test]
    fn l1_fec_type_round_trip() {
        assert_eq!(L1FecType::from_u8(0).to_u8(), 0);
        assert!(matches!(L1FecType::from_u8(1), L1FecType::Reserved(1)));
    }

    #[test]
    fn pilot_pattern_round_trip() {
        for v in 0u8..=7 {
            let e = PilotPattern::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, PilotPattern::Reserved(_)));
        }
        assert!(matches!(
            PilotPattern::from_u8(8),
            PilotPattern::Reserved(8)
        ));
    }

    #[test]
    fn t2_version_round_trip() {
        for v in 0u8..=2 {
            let e = T2Version::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, T2Version::Reserved(_)));
        }
        assert!(matches!(T2Version::from_u8(3), T2Version::Reserved(3)));
    }

    #[test]
    fn plp_type_round_trip() {
        for v in 0u8..=2 {
            let e = PlpType::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, PlpType::Reserved(_)));
        }
        assert!(matches!(PlpType::from_u8(7), PlpType::Reserved(7)));
    }

    #[test]
    fn plp_payload_type_round_trip() {
        for v in 0u8..=3 {
            let e = PlpPayloadType::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, PlpPayloadType::Reserved(_)));
        }
        assert!(matches!(
            PlpPayloadType::from_u8(0x1F),
            PlpPayloadType::Reserved(_)
        ));
    }

    #[test]
    fn plp_modulation_round_trip() {
        for v in 0u8..=3 {
            let e = PlpModulation::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, PlpModulation::Reserved(_)));
        }
        assert!(matches!(
            PlpModulation::from_u8(7),
            PlpModulation::Reserved(7)
        ));
    }

    #[test]
    fn plp_fec_type_round_trip() {
        for v in 0u8..=1 {
            let e = PlpFecType::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, PlpFecType::Reserved(_)));
        }
        assert!(matches!(PlpFecType::from_u8(2), PlpFecType::Reserved(2)));
    }

    #[test]
    fn plp_mode_round_trip() {
        for v in 0u8..=2 {
            let e = PlpMode::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, PlpMode::Reserved(_)));
        }
        assert!(matches!(PlpMode::from_u8(3), PlpMode::Reserved(3)));
    }

    #[test]
    fn aux_stream_type_round_trip() {
        assert_eq!(AuxStreamType::from_u8(0).to_u8(), 0);
        assert!(matches!(
            AuxStreamType::from_u8(0x0F),
            AuxStreamType::Reserved(_)
        ));
    }

    #[test]
    fn plp_code_rate_round_trip() {
        for v in 0u8..=5 {
            let e = PlpCodeRate::from_u8(v);
            assert_eq!(e.to_u8(), v);
            assert!(!matches!(e, PlpCodeRate::Reserved(_)));
        }
        assert!(matches!(PlpCodeRate::from_u8(6), PlpCodeRate::Reserved(6)));
        assert!(matches!(PlpCodeRate::from_u8(7), PlpCodeRate::Reserved(7)));
    }
}
