//! Crate-internal unit and rounding constants shared by the modules that convert
//! between a stated rate/quotient and the integer the wire carries.

/// Bits in one kilobit, converting a stated kbit/s rate to bits per second.
pub(crate) const BITS_PER_KILOBIT: u32 = 1000;

/// Divisor that halves a denominator so `(num + den / ROUNDING_DIVISOR) / den`
/// rounds a quotient to nearest.
pub(crate) const ROUNDING_DIVISOR: u64 = 2;

/// `target` in ticks of a `timescale` track, never zero so a segment can always close.
pub(crate) fn target_ticks_for(target: core::time::Duration, timescale: u32) -> u64 {
    let ticks = target.as_nanos() * u128::from(timescale.max(1))
        / u128::from(broadcast_core::units::NANOS_PER_SEC);
    u64::try_from(ticks).unwrap_or(u64::MAX).max(1)
}

/// Bytes in one mebibyte, for the preset byte bounds.
pub(crate) const BYTES_PER_MIB: usize = 1 << 20;

/// `n` as a [`core::num::NonZeroUsize`], or the smallest one for `0`, so a
/// preset constant can be written as a plain count.
pub(crate) const fn non_zero(n: usize) -> core::num::NonZeroUsize {
    match core::num::NonZeroUsize::new(n) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    }
}

#[cfg(test)]
pub(crate) fn avc_track_spec(timescale: u32) -> crate::pipeline::TrackSpec {
    use isobmff::{AVCConfigurationBox, AVCDecoderConfigurationRecord, AvcPps, AvcSps};
    let record = AVCDecoderConfigurationRecord {
        configuration_version: 1,
        profile_indication: 66,
        profile_compatibility: 0,
        level_indication: 30,
        length_size_minus_one: 3,
        sps: alloc::vec![AvcSps::new(alloc::vec![0x67, 0x42, 0xc0, 0x1e])],
        pps: alloc::vec![AvcPps::new(alloc::vec![0x68, 0xce, 0x3c, 0x80])],
        chroma_format: None,
        bit_depth_luma_minus8: None,
        bit_depth_chroma_minus8: None,
        sps_ext: alloc::vec![],
    };
    crate::pipeline::TrackSpec::new(
        broadcast_core::ids::TrackId::new(1),
        broadcast_core::timescale::Timescale::try_new(timescale).expect("non-zero timescale"),
        crate::pipeline::CodecConfig::Avc {
            config: AVCConfigurationBox::new(record),
            width: 16,
            height: 16,
        },
    )
}

#[cfg(test)]
pub(crate) mod target_ticks_cases {
    use core::time::Duration;

    pub(crate) const MILLIS: u64 = 700;
    pub(crate) const TIMESCALE: u32 = 90_000;
    pub(crate) const TICKS: u64 = 63_000;

    pub(crate) fn timescale() -> broadcast_core::timescale::Timescale {
        broadcast_core::timescale::Timescale::try_new(TIMESCALE).expect("non-zero timescale")
    }

    pub(crate) fn target() -> Duration {
        Duration::from_millis(MILLIS)
    }
}
