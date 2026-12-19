//! Object-assignment helpers of `ac4_toc()`: `bed_dyn_obj_assignment()` and
//! `oamd_common_data()` (ETSI TS 103 190-2 V1.3.1 §6.2.1.10, §6.2.8.1).
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md`
//! §6.2.1.10.

use super::bit::Cursor;
use crate::error::Result;

/// `n_fullband_dmx_signals` of a static downmix (`b_static_dmx == 1`): a fixed
/// 5.0/5.1 bed (§6.2.1.9).
pub(super) const N_STATIC_DMX_SIGNALS: u8 = 5;
/// `n_fullband_upmix_signals` value `16` adds `variable_bits(3)`.
pub(super) const N_UPMAX: u32 = 16;
/// Widths of `bed_dyn_obj_assignment()` (§6.2.1.10).
const ISF_CONFIG_BITS: u32 = 3;
const BED_CHAN_ASSIGN_CODE_BITS: u32 = 3;
const NONSTD_BED_FLAGS_BITS: u32 = 17;
const STD_BED_FLAGS_BITS: u32 = 10;
const NONSTD_BED_ASSIGNMENT_BITS: u32 = 4;
/// `oamd_common_data()` (§6.2.8.1): `master_screen_size_ratio_code`.
const SCREEN_SIZE_RATIO_BITS: u32 = 5;

/// `bed_dyn_obj_assignment(n_signals)` (§6.2.1.10): consumes the bed / dynamic
/// / ISF assignment. Returns `b_dyn_objects_only` — the only DSI-relevant
/// flag, and not one the DSI carries.
pub(super) fn bed_dyn_obj_assignment(c: &mut Cursor<'_>, n_signals: u64) -> Result<bool> {
    let b_dyn_objects_only = c.flag("b_dyn_objects_only")?;
    if b_dyn_objects_only {
        return Ok(true);
    }
    if c.flag("b_isf")? {
        let _ = c.bits(ISF_CONFIG_BITS, "isf_config")?;
    } else if c.flag("b_ch_assign_code")? {
        let _ = c.bits(BED_CHAN_ASSIGN_CODE_BITS, "bed_chan_assign_code")?;
    } else if c.flag("b_channel_assignment_flags_present")? {
        if c.flag("b_nonstd_bed_channel_assignment_flags_present")? {
            let _ = c.bits(NONSTD_BED_FLAGS_BITS, "nonstd_bed_channel_assignment_flag")?;
        } else {
            let _ = c.bits(STD_BED_FLAGS_BITS, "std_bed_channel_assignment_flag")?;
        }
    } else {
        let n_bed_signals = if n_signals > 1 {
            let bits = u64::BITS - (n_signals - 1).leading_zeros();
            c.read_bed_ch_bits(bits)? + 1
        } else {
            1
        };
        for _ in 0..n_bed_signals {
            let _ = c.bits(NONSTD_BED_ASSIGNMENT_BITS, "nonstd_bed_channel_assignment")?;
        }
    }
    Ok(false)
}

impl Cursor<'_> {
    /// `n_bed_signals_minus1` over `bed_ch_bits = ceil(log2(n_signals))`
    /// bits (§6.2.1.10).
    fn read_bed_ch_bits(&mut self, bits: u32) -> Result<u64> {
        self.bits(bits, "n_bed_signals_minus1")
    }
}

/// `oamd_common_data()` (ETSI TS 103 190-2 §6.2.8.1): `master_screen_size_ratio_code`,
/// `b_bed_object_chan_distribute` and the `b_additional_data` flag. The
/// additional-data body is not modelled (no DSI field reads it); a stream
/// that sets it is refused as unsupported rather than mis-skipped.
pub(super) fn oamd_common_data(c: &mut Cursor<'_>) -> Result<()> {
    if !c.flag("b_default_screen_size_ratio")? {
        let _ = c.bits(SCREEN_SIZE_RATIO_BITS, "master_screen_size_ratio_code")?;
    }
    let _ = c.flag("b_bed_object_chan_distribute")?;
    if c.flag("b_additional_data")? {
        return Err(crate::error::Error::Unsupported(
            "oamd_common_data::b_additional_data (TS 103 190-2 §6.2.8.1) is not transcribed",
        ));
    }
    Ok(())
}
