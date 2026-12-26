//! The CPB rate and size a VUI `hrd_parameters()` states — ITU-T H.264 §E.1.2
//! and §E.2.2 (equations E-81, E-82), ITU-T H.265 §E.2.2 and §E.3.2 (equations
//! E-87, E-88): `BitRate = (bit_rate_value_minus1 + 1) * 2^(6 + bit_rate_scale)`
//! bits per second and `CpbSize = (cpb_size_value_minus1 + 1) * 2^(4 +
//! cpb_size_scale)` bits.

use alloc::vec::Vec;

/// `BitRate` scales by `2^(6 + bit_rate_scale)`.
const BIT_RATE_SHIFT_BASE: u32 = 6;
/// `CpbSize` scales by `2^(4 + cpb_size_scale)`.
const CPB_SIZE_SHIFT_BASE: u32 = 4;

/// One CPB of an HRD: `BitRate[i]`, `CpbSize[i]` and `cbr_flag[i]`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpbSpec {
    bit_rate: u64,
    cpb_size: u64,
    cbr: bool,
}

impl CpbSpec {
    /// `None` when a scaled value does not fit 64 bits.
    pub(crate) fn from_syntax(
        bit_rate_value_minus1: u64,
        bit_rate_scale: u64,
        cpb_size_value_minus1: u64,
        cpb_size_scale: u64,
        cbr: bool,
    ) -> Option<Self> {
        Some(Self {
            bit_rate: scaled(bit_rate_value_minus1, BIT_RATE_SHIFT_BASE, bit_rate_scale)?,
            cpb_size: scaled(cpb_size_value_minus1, CPB_SIZE_SHIFT_BASE, cpb_size_scale)?,
            cbr,
        })
    }

    /// `BitRate`: the maximum input bit rate of the CPB, bits per second.
    pub fn bit_rate(&self) -> u64 {
        self.bit_rate
    }

    /// `CpbSize`, in bits.
    pub fn cpb_size(&self) -> u64 {
        self.cpb_size
    }

    /// `cbr_flag`: the stream delivery scheduler runs at a constant bit rate.
    pub fn cbr(&self) -> bool {
        self.cbr
    }
}

fn scaled(value_minus1: u64, base: u32, scale: u64) -> Option<u64> {
    let shift = u32::try_from(scale).ok()?.checked_add(base)?;
    let value = value_minus1.checked_add(1)?;
    let scaled = value.checked_shl(shift)?;
    (scaled >> shift == value).then_some(scaled)
}

/// The CPBs of a VUI `hrd_parameters()` (one whose scaled value does not fit
/// 64 bits is left out): those of the NAL HRD and those of the
/// VCL HRD, in `SchedSelIdx` order. For H.265 they are the CPBs of the highest
/// sub-layer.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HrdParameters {
    pub(crate) nal: Option<Vec<CpbSpec>>,
    pub(crate) vcl: Option<Vec<CpbSpec>>,
}

impl HrdParameters {
    /// `nal_hrd_parameters_present_flag` 1: its CPBs.
    pub fn nal(&self) -> Option<&[CpbSpec]> {
        self.nal.as_deref()
    }

    /// `vcl_hrd_parameters_present_flag` 1: its CPBs.
    pub fn vcl(&self) -> Option<&[CpbSpec]> {
        self.vcl.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equations_e_81_and_e_82() {
        let cpb = CpbSpec::from_syntax(24_999, 0, 49_999, 0, true).unwrap();
        assert_eq!(
            (cpb.bit_rate(), cpb.cpb_size(), cpb.cbr()),
            (1_600_000, 800_000, true)
        );
        let scaled = CpbSpec::from_syntax(0, 15, 0, 15, false).unwrap();
        assert_eq!((scaled.bit_rate(), scaled.cpb_size()), (1 << 21, 1 << 19));
    }

    #[test]
    fn a_value_that_does_not_fit_is_left_out_and_never_wraps() {
        assert_eq!(CpbSpec::from_syntax(u64::MAX, 0, 0, 0, false), None);
        assert_eq!(CpbSpec::from_syntax(u64::MAX - 1, 0, 0, 0, false), None);
        assert_eq!(CpbSpec::from_syntax(0, u64::MAX, 0, 0, false), None);
        assert_eq!(CpbSpec::from_syntax(1 << 60, 15, 0, 0, false), None);
    }
}
