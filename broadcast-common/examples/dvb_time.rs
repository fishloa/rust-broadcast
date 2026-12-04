//! Decode and encode the DVB UTC time and BCD duration fields.
//!
//! An EIT event or a TDT carries its start time as a 16-bit Modified Julian
//! Date followed by `HHMMSS` in BCD, and a duration as three BCD bytes. The
//! sample value is the worked example of ETSI EN 300 468 Annex C:
//! 1993-10-13 12:45:00.
//!
//! Run with: `cargo run -p broadcast-common --example dvb_time`

use core::time::Duration;

use broadcast_common::time::{self, MjdBcdDateTime};

fn main() -> Result<(), &'static str> {
    let start_time = [0xC0, 0x79, 0x12, 0x45, 0x00];
    let decoded = time::decode_mjd_bcd(start_time).ok_or("start time is not valid MJD + BCD")?;
    println!(
        "start_time {start_time:02X?} = {:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        decoded.year, decoded.month, decoded.day, decoded.hour, decoded.minute, decoded.second
    );
    assert_eq!(
        decoded,
        MjdBcdDateTime {
            year: 1993,
            month: 10,
            day: 13,
            hour: 12,
            minute: 45,
            second: 0,
        }
    );
    assert_eq!(time::encode_mjd_bcd(decoded), Some(start_time));

    let duration_field = [0x01, 0x45, 0x30];
    let duration = time::decode_bcd_duration(duration_field).ok_or("duration is not valid BCD")?;
    println!("duration {duration_field:02X?} = {} s", duration.as_secs());
    assert_eq!(duration, Duration::from_secs(3600 + 45 * 60 + 30));
    assert_eq!(time::encode_bcd_duration(duration), Some(duration_field));
    Ok(())
}
