//! The output slot clock: slot `n` starts at the exact rational `n * 1504 * 27e6 / bitrate` ticks
//! of the 27 MHz clock, so a constant bitrate accumulates no drift.
//!
//! ITU-T H.222.0 clause 2.4.2.3 defines a PCR as the arrival time of the byte holding the last
//! bit of `program_clock_reference_base` (`private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`),
//! which is byte 10 of the packet.

use broadcast_common::clock33::PCR_HZ;
use mpeg_ts::ts::TS_PACKET_SIZE;

/// Bits in one TS packet.
pub(crate) const PACKET_BITS: u64 = (TS_PACKET_SIZE as u64) * (u8::BITS as u64);

/// The highest rate at which a packet still lasts one 27 MHz tick.
pub(crate) const MAX_BITRATE_BPS: u64 = PACKET_BITS * PCR_HZ;

/// Index of the byte of a PCR packet holding the last bit of `program_clock_reference_base`.
pub(crate) const PCR_BASE_END_BYTE: u64 = 10;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SlotClock {
    bps: u64,
}

fn saturate(value: u128) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

impl SlotClock {
    pub(crate) const fn new(bps: u64) -> Self {
        Self { bps }
    }

    fn ticks_at_bit(self, bit: u128) -> u64 {
        saturate(bit * u128::from(PCR_HZ) / u128::from(self.bps))
    }

    pub(crate) fn slot_start(self, slot: u64) -> u64 {
        self.ticks_at_bit(u128::from(slot) * u128::from(PACKET_BITS))
    }

    pub(crate) fn pcr_byte(self, slot: u64) -> u64 {
        let bit = u128::from(slot) * u128::from(PACKET_BITS)
            + u128::from(PCR_BASE_END_BYTE) * u128::from(u8::BITS);
        self.ticks_at_bit(bit)
    }

    pub(crate) fn mean_slot_ticks(self) -> u64 {
        self.ticks_at_bit(u128::from(PACKET_BITS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_exact_rationals_without_drift() {
        let clock = SlotClock::new(38_000_000);
        let n = 38_000_000_u64;
        assert_eq!(clock.slot_start(n), PCR_HZ * PACKET_BITS);
        assert_eq!(clock.slot_start(0), 0);
        assert!(clock.slot_start(1) > 0);
    }
}
