//! Read a PES timestamp field and do wrap-safe clock arithmetic on it.
//!
//! A PES header carries its PTS in a 5-byte marker-bit field; the 33-bit
//! value wraps every 26.5 hours, so distances must be taken modulo 2^33.
//! A PCR is a 33-bit base and a 9-bit extension on a 27 MHz clock, and an
//! RTP sequence number is a 16-bit counter that wraps far more often.
//!
//! Run with: `cargo run -p broadcast-common --example timestamps`

use broadcast_common::clock33::{self, Clock27, Clock33, ClockOutOfRange};
use broadcast_common::modular::{Modulus, Unwrapper};

const PTS_ONLY_PREFIX: u8 = 0b0010;

fn main() -> Result<(), ClockOutOfRange> {
    let field = clock33::pack_marked(clock33::WRAP_33BIT - 1_800, PTS_ONLY_PREFIX);
    let marked = clock33::unpack_marked(&field);
    assert_eq!(marked.prefix, PTS_ONLY_PREFIX);
    assert_eq!(marked.markers, clock33::MARKERS_ALL_SET);
    let before_wrap = Clock33::try_new(marked.timestamp)?;
    println!("PTS field {field:02X?} = {} ticks", before_wrap.ticks());

    let after_wrap = before_wrap.wrapping_add_signed(3_600);
    let distance = before_wrap.signed_distance_to(after_wrap);
    println!(
        "{} -> {} is {distance} ticks forward across the wrap",
        before_wrap.ticks(),
        after_wrap.ticks()
    );
    assert_eq!(distance, 3_600);

    let pcr = Clock27::from_parts(before_wrap.ticks(), 150)?;
    println!(
        "PCR base {} ext 150 = {:.6} s",
        before_wrap.ticks(),
        pcr.seconds()
    );
    assert_eq!(clock33::pcr_split(pcr.ticks()), (before_wrap.ticks(), 150));

    let rtp_sequence = Modulus::new::<16>();
    let mut timeline = Unwrapper::new(rtp_sequence);
    let positions: Vec<i128> = [65_534, 65_535, 0, 1]
        .into_iter()
        .map(|raw| timeline.unwrap(raw))
        .collect();
    println!("RTP sequence 65534, 65535, 0, 1 unwraps to {positions:?}");
    assert_eq!(positions, [65_534, 65_535, 65_536, 65_537]);
    Ok(())
}
