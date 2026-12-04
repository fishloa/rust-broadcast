//! Convert CEA-708 (DTVCC) service 1 to SRT with
//! `caption_convert::Cea708ToWebVtt`, draining finished cues while the stream
//! is still running, as a live packager would.
//!
//! The `cc_data()` access units are built here with `cc-data`: one Caption
//! Channel Packet defines a visible window and writes a line of text, a
//! second one two seconds later deletes the window, which ends the cue.
//!
//! Run with `cargo run -p caption-convert --example cea708_to_srt`.

use broadcast_core::Serialize;
use caption_convert::Cea708ToWebVtt;
use cc_data::{CcData, CcTriplet, CcType};

fn caption_channel_packet(sequence: u8, service_block: &[u8]) -> Vec<CcTriplet> {
    let mut ccp = vec![(1 << 5) | service_block.len() as u8];
    ccp.extend_from_slice(service_block);
    let size_code = ccp.len().div_ceil(2) + 1;
    ccp.insert(0, (sequence << 6) | size_code as u8);
    ccp.resize(size_code * 2, 0x00);
    ccp.chunks(2)
        .enumerate()
        .map(|(i, pair)| CcTriplet {
            cc_valid: true,
            cc_type: if i == 0 {
                CcType::Dtvcc708Start
            } else {
                CcType::Dtvcc708Data
            },
            cc_data_1: pair[0],
            cc_data_2: pair[1],
        })
        .collect()
}

fn cc_data(triplets: Vec<CcTriplet>) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let cc = CcData {
        process_em_data_flag: true,
        process_cc_data_flag: true,
        additional_data_flag: false,
        reserved_byte1: 0xFF,
        triplets,
    };
    Ok(cc.try_to_bytes()?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let show: &[u8] = &[
        0x98, 0x20, 0x00, 0x00, 0x01, 0x0F, 0x00, // DefineWindow DF0, visible
        b'H', b'E', b'L', b'L', b'O', b' ', b'7', b'0', b'8',
    ];
    let delete: &[u8] = &[0x8C, 0xFF]; // DeleteWindows, all eight

    let units = [
        (90_000, cc_data(caption_channel_packet(0, show))?),
        (270_000, cc_data(caption_channel_packet(1, delete))?),
    ];

    let mut conv = Cea708ToWebVtt::new(1);
    let mut drained = Vec::new();
    for (pts, bytes) in &units {
        conv.push_cc_data(*pts, bytes)?;
        if let Some(open) = conv.open_cue() {
            println!("on screen from {}: {:?}", open.start_pts_90k, open.text);
        }
        drained.extend(conv.take_closed_cues());
    }
    conv.finalize(360_000);
    drained.extend(conv.take_closed_cues());

    for cue in &drained {
        println!("cue {:?} .. {:?}: {:?}", cue.start, cue.end, cue.text);
    }
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].text, "HELLO 708");

    println!("--- SRT ---\n{}", caption_convert::write_srt(&drained));
    Ok(())
}
