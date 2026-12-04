//! Scramble TS packets with an even/odd control-word pair and show how the
//! key parity is checked on the way back.
//!
//! Run: `cargo run -p dvb-csa --example key_parity`

use dvb_csa::ts::{KeyParity, descramble_ts_packet, scramble_ts_packet};
use dvb_csa::{ControlWord, Error};
use mpeg_ts::ts::TS_PACKET_SIZE;

fn main() -> Result<(), Error> {
    let even = ControlWord::from_bytes([0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
    let odd = ControlWord::from_bytes([0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18]);

    let mut packet = [0xAA_u8; TS_PACKET_SIZE];
    packet[..4].copy_from_slice(&[0x47, 0x01, 0x00, 0x10]);
    let clear = packet;

    scramble_ts_packet(&even, KeyParity::Even, &mut packet)?;
    println!(
        "scrambled under {}: payload differs = {}",
        KeyParity::Even,
        packet[4..] != clear[4..]
    );

    match scramble_ts_packet(&even, KeyParity::Even, &mut packet) {
        Err(e) => println!("second scramble refused: {e}"),
        Ok(()) => println!("second scramble unexpectedly accepted"),
    }

    match descramble_ts_packet(&odd, KeyParity::Odd, &mut packet) {
        Err(e) => println!("wrong parity refused: {e}"),
        Ok(()) => println!("wrong parity unexpectedly accepted"),
    }

    descramble_ts_packet(&even, KeyParity::Even, &mut packet)?;
    println!(
        "descrambled under {}: restored = {}",
        KeyParity::Even,
        packet == clear
    );
    Ok(())
}
