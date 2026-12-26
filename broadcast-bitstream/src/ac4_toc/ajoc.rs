//! `bed_dyn_obj_assignment()` (ETSI TS 103 190-2 V1.3.1 §6.2.1.10) and the bed
//! signalling it shares with `ac4_substream_info_obj()` (§6.2.1.11).
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md`.

use super::bit::{Cursor, Sink, ensure, inconsistent};
use crate::error::Result;
use alloc::vec::Vec;

/// `n_fullband_dmx_signals` of a static downmix (`b_static_dmx == 1`): a fixed
/// 5.0/5.1 bed (§6.2.1.9).
pub(super) const N_STATIC_DMX_SIGNALS: u8 = 5;
const ISF_CONFIG_BITS: u32 = 3;
const BED_CHAN_ASSIGN_CODE_BITS: u32 = 3;
const NONSTD_BED_FLAGS_BITS: u32 = 17;
const STD_BED_FLAGS_BITS: u32 = 10;
const NONSTD_BED_ASSIGNMENT_BITS: u32 = 4;

/// The bed forms §6.2.1.10 and §6.2.1.11 have in common; only the first has
/// `b_channel_assignment_flags_present`, and so [`BedFlags::NoFlags`].
#[derive(Debug, Clone, Copy)]
pub(super) enum BedFlags {
    Code(u8),
    Nonstd(u32),
    Std(u16),
    NoFlags,
}

pub(super) fn read_bed_flags(c: &mut Cursor<'_>, always_flags: bool) -> Result<BedFlags> {
    if c.flag("b_ch_assign_code")? {
        return c
            .u8(BED_CHAN_ASSIGN_CODE_BITS, "bed_chan_assign_code")
            .map(BedFlags::Code);
    }
    if !always_flags && !c.flag("b_channel_assignment_flags_present")? {
        return Ok(BedFlags::NoFlags);
    }
    if c.flag("b_nonstd_bed_channel_assignment_flags_present")? {
        let flags = c.bits(NONSTD_BED_FLAGS_BITS, "nonstd_bed_channel_assignment_flag")?;
        Ok(BedFlags::Nonstd(flags as u32))
    } else {
        c.u16(STD_BED_FLAGS_BITS, "std_bed_channel_assignment_flag")
            .map(BedFlags::Std)
    }
}

pub(super) fn write_bed_flags(w: &mut Sink, flags: BedFlags, always_flags: bool) -> Result<()> {
    w.flag(matches!(flags, BedFlags::Code(_)), "b_ch_assign_code")?;
    if let BedFlags::Code(code) = flags {
        return w.bits(
            u64::from(code),
            BED_CHAN_ASSIGN_CODE_BITS,
            "bed_chan_assign_code",
        );
    }
    if !always_flags {
        w.flag(
            !matches!(flags, BedFlags::NoFlags),
            "b_channel_assignment_flags_present",
        )?;
    }
    match flags {
        BedFlags::Nonstd(flags) => {
            w.flag(true, "b_nonstd_bed_channel_assignment_flags_present")?;
            w.bits(
                u64::from(flags),
                NONSTD_BED_FLAGS_BITS,
                "nonstd_bed_channel_assignment_flag",
            )
        }
        BedFlags::Std(flags) => {
            w.flag(false, "b_nonstd_bed_channel_assignment_flags_present")?;
            w.bits(
                u64::from(flags),
                STD_BED_FLAGS_BITS,
                "std_bed_channel_assignment_flag",
            )
        }
        BedFlags::Code(_) | BedFlags::NoFlags => Ok(()),
    }
}

/// `bed_dyn_obj_assignment()` (§6.2.1.10): what the objects of an A-JOC coded
/// substream are and which speakers a bed is assigned to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ac4BedObjectAssignment {
    /// `b_dyn_objects_only`: dynamic objects, no bed.
    DynamicOnly,
    /// `isf_config` (3 bits, Table 61): intermediate spatial format objects.
    Isf(u8),
    /// `bed_chan_assign_code` (3 bits, Table 63).
    ChannelAssignCode(u8),
    /// `nonstd_bed_channel_assignment_flag[]` (17 flags, Table 64): the element
    /// with index 0, sent first, is the most significant bit.
    NonstdFlags(u32),
    /// `std_bed_channel_assignment_flag[]` (10 flags, Table 65): the element
    /// with index 0, sent first, is the most significant bit.
    StdFlags(u16),
    /// `nonstd_bed_channel_assignment` (4 bits, Table 66) of each bed signal.
    Channels(Vec<u8>),
}

/// `bed_ch_bits`: `ceil(log2(n_signals))`, 0 for a single signal.
fn bed_ch_bits(n_signals: u16) -> u32 {
    u16::BITS - n_signals.saturating_sub(1).leading_zeros()
}

impl Ac4BedObjectAssignment {
    pub(super) fn parse(c: &mut Cursor<'_>, n_signals: u16) -> Result<Self> {
        if c.flag("b_dyn_objects_only")? {
            return Ok(Self::DynamicOnly);
        }
        if c.flag("b_isf")? {
            return c.u8(ISF_CONFIG_BITS, "isf_config").map(Self::Isf);
        }
        Ok(match read_bed_flags(c, false)? {
            BedFlags::Code(code) => Self::ChannelAssignCode(code),
            BedFlags::Nonstd(flags) => Self::NonstdFlags(flags),
            BedFlags::Std(flags) => Self::StdFlags(flags),
            BedFlags::NoFlags => {
                let minus1 = c.bits(bed_ch_bits(n_signals), "n_bed_signals_minus1")?;
                let mut channels = Vec::new();
                for _ in 0..=minus1 {
                    channels
                        .push(c.u8(NONSTD_BED_ASSIGNMENT_BITS, "nonstd_bed_channel_assignment")?);
                }
                Self::Channels(channels)
            }
        })
    }

    pub(super) fn write(&self, w: &mut Sink, n_signals: u16) -> Result<()> {
        ensure(
            n_signals > 0,
            "n_signals",
            "an object assignment needs a signal",
        )?;
        w.flag(matches!(self, Self::DynamicOnly), "b_dyn_objects_only")?;
        if matches!(self, Self::DynamicOnly) {
            return Ok(());
        }
        w.flag(matches!(self, Self::Isf(_)), "b_isf")?;
        match self {
            Self::DynamicOnly => Ok(()),
            Self::Isf(isf_config) => w.bits(u64::from(*isf_config), ISF_CONFIG_BITS, "isf_config"),
            Self::ChannelAssignCode(code) => write_bed_flags(w, BedFlags::Code(*code), false),
            Self::NonstdFlags(flags) => write_bed_flags(w, BedFlags::Nonstd(*flags), false),
            Self::StdFlags(flags) => write_bed_flags(w, BedFlags::Std(*flags), false),
            Self::Channels(channels) => {
                write_bed_flags(w, BedFlags::NoFlags, false)?;
                let minus1 = channels.len().checked_sub(1).ok_or_else(|| {
                    inconsistent("n_bed_signals", 0, "a bed has at least one signal")
                })?;
                w.bits(
                    minus1 as u64,
                    bed_ch_bits(n_signals),
                    "n_bed_signals_minus1",
                )?;
                for channel in channels {
                    w.bits(
                        u64::from(*channel),
                        NONSTD_BED_ASSIGNMENT_BITS,
                        "nonstd_bed_channel_assignment",
                    )?;
                }
                Ok(())
            }
        }
    }
}
