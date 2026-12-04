//! Scramble 64 independent payloads in one bitsliced pass and check the result
//! matches the scalar path.
//!
//! Run: `cargo run -p dvb-csa --features bitsliced --example scramble_batch`

use dvb_csa::{ControlWord, bitsliced, descramble, scramble};

fn main() {
    let cw = ControlWord::from_bytes([0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
    let clear: Vec<Vec<u8>> = (0..bitsliced::LANES)
        .map(|lane| vec![u8::try_from(lane).unwrap_or(0); 184])
        .collect();

    let mut batch_data = clear.clone();
    let mut batch: Vec<&mut [u8]> = batch_data.iter_mut().map(Vec::as_mut_slice).collect();
    bitsliced::scramble_batch(&cw, &mut batch);

    let mut scalar_data = clear.clone();
    for payload in &mut scalar_data {
        scramble(&cw, payload);
    }
    println!(
        "{} lanes: bitsliced == scalar: {}",
        bitsliced::LANES,
        batch_data == scalar_data
    );

    let mut batch: Vec<&mut [u8]> = batch_data.iter_mut().map(Vec::as_mut_slice).collect();
    bitsliced::descramble_batch(&cw, &mut batch);
    for payload in &mut scalar_data {
        descramble(&cw, payload);
    }
    println!(
        "round trip restores the input: {}",
        batch_data == clear && scalar_data == clear
    );
}
