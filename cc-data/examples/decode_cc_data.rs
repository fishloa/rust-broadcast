//! Parse `cc_data()` access units and feed their triplets to both caption
//! decoders: CEA-608 field-1 pairs to `Cea608Decoder`, the DTVCC triplets to
//! `Cea708Decoder`, which reassembles the Caption Channel Packet across the
//! access units.
//!
//! Run with: `cargo run -p cc-data --example decode_cc_data`

use broadcast_common::parity::set_odd_parity;
use broadcast_core::{Parse, Serialize};
use cc_data::decode::{Cea608Channel, Cea608Decoder, Cea708Decoder};
use cc_data::{CcData, CcTriplet, CcType};

fn access_unit(triplets: Vec<CcTriplet>) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let cc = CcData {
        process_em_data_flag: true,
        process_cc_data_flag: true,
        additional_data_flag: false,
        reserved_byte1: 0xFF,
        triplets,
    };
    Ok(cc.try_to_bytes()?)
}

fn triplet(cc_type: CcType, b1: u8, b2: u8) -> CcTriplet {
    CcTriplet {
        cc_valid: true,
        cc_type,
        cc_data_1: b1,
        cc_data_2: b2,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let line21: &[(u8, u8)] = &[
        (0x14, 0x20), // RCL: pop-on
        (0x14, 0x70), // PAC row 15
        (b'H', b'E'),
        (b'L', b'L'),
        (b'O', 0x00),
        (0x14, 0x2F), // EOC: show the caption
    ];

    let block: &[u8] = &[
        0x98, 0x20, 0x00, 0x00, 0x01, 0x0F, 0x00, // DefineWindow DF0, visible
        b'H', b'I', b' ', b'T', b'H', b'E', b'R', b'E',
    ];
    let mut ccp = vec![(1 << 5) | block.len() as u8];
    ccp.extend_from_slice(block);
    let size_code = ccp.len().div_ceil(2) + 1;
    ccp.insert(0, size_code as u8);
    ccp.resize(size_code * 2, 0x00);
    let dtvcc: Vec<CcTriplet> = ccp
        .chunks(2)
        .enumerate()
        .map(|(i, pair)| {
            let cc_type = if i == 0 {
                CcType::Dtvcc708Start
            } else {
                CcType::Dtvcc708Data
            };
            triplet(cc_type, pair[0], pair[1])
        })
        .collect();

    let mut units = Vec::new();
    for (i, &(b1, b2)) in line21.iter().enumerate() {
        let mut triplets = vec![triplet(
            CcType::Ntsc608Field1,
            set_odd_parity(b1),
            set_odd_parity(b2),
        )];
        triplets.extend(dtvcc.iter().skip(i * 2).take(2).cloned());
        units.push(access_unit(triplets)?);
    }
    let remaining: Vec<CcTriplet> = dtvcc.iter().skip(line21.len() * 2).cloned().collect();
    if !remaining.is_empty() {
        units.push(access_unit(remaining)?);
    }

    let mut cea608 = Cea608Decoder::new();
    let mut cea708 = Cea708Decoder::new();
    for bytes in &units {
        let cc = CcData::parse(bytes)?;
        cea608.push_triplets(cc.cea608());
        cea708.push_triplets(cc.cea708());
    }

    println!("access units          : {}", units.len());
    println!(
        "CC1 has caption text  : {}",
        cea608.has_caption_text(Cea608Channel::Cc1)
    );
    println!(
        "CC1 ({}) : {:?}",
        cea608.mode(Cea608Channel::Cc1),
        cea608.channel_text(Cea608Channel::Cc1)
    );
    println!("DTVCC services seen   : {:?}", cea708.services_seen());
    println!("service 1 text        : {:?}", cea708.service_text(1));

    assert_eq!(cea608.channel_text(Cea608Channel::Cc1), "HELLO");
    assert_eq!(cea708.service_text(1).trim(), "HI THERE");
    Ok(())
}
