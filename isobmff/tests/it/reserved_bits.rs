//! A reserved bit a writer set to anything but the clause's value is written
//! back unchanged: every single-bit flip of a conformant box that still parses
//! to a box of the same length rewrites to the flipped bytes.

use broadcast_core::{Parse, Serialize};

fn boxed(fourcc: [u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&((12 + body.len()) as u32).to_be_bytes());
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(&[version, 0, 0, 0]);
    out.extend_from_slice(body);
    out
}

fn flips_round_trip<T>(conformant: &[u8], first_body_byte: usize) -> usize
where
    T: for<'a> Parse<'a> + Serialize,
{
    let mut parsed_flips = 0;
    for byte in first_body_byte..conformant.len() {
        for bit in 0..u8::BITS {
            let mut wire = conformant.to_vec();
            wire[byte] ^= 1 << bit;
            let Ok(parsed) = T::parse(&wire) else {
                continue;
            };
            let Ok(rewritten) = parsed.try_to_bytes() else {
                continue;
            };
            let declared =
                u32::from_be_bytes([rewritten[0], rewritten[1], rewritten[2], rewritten[3]]);
            if rewritten.len() != wire.len() || declared as usize != rewritten.len() {
                continue;
            }
            parsed_flips += 1;
            assert_eq!(rewritten, wire, "byte {byte} bit {bit}");
        }
    }
    parsed_flips
}

const FIRST_BODY_BYTE: usize = 12;

#[test]
fn chnl_version_1_reserved_bits_round_trip() {
    let wire = boxed(*b"chnl", 1, &[0x11, 0x02, 0x02, 0x00]);
    assert!(flips_round_trip::<isobmff::ChannelLayoutBox>(&wire, FIRST_BODY_BYTE) > 0);
    let mut set = wire.clone();
    set[FIRST_BODY_BYTE + 3] = 0xF0;
    let parsed = isobmff::ChannelLayoutBox::parse(&set).expect("chnl");
    assert_eq!(parsed.try_to_bytes().expect("bytes"), set);
}

#[test]
fn dmix_reserved_bits_round_trip() {
    let v1 = boxed(*b"dmix", 1, &[0x02, 0x02, 0x02, 0x81, 0x01, 0x01, 0x82]);
    assert!(flips_round_trip::<isobmff::DownMixInstructionsBox>(&v1, FIRST_BODY_BYTE) > 0);
    let v0 = boxed(*b"dmix", 0, &[0x02, 0x02, 0x84]);
    assert!(flips_round_trip::<isobmff::DownMixInstructionsBox>(&v0, FIRST_BODY_BYTE) > 0);
}

#[test]
fn loudness_reserved_bits_round_trip() {
    let tlou = boxed(*b"tlou", 0, &[0x00, 0x00, 0xff, 0xff, 0xff, 0x00, 0x00]);
    assert!(
        flips_round_trip::<isobmff::audio_boxes::TrackLoudnessInfo>(&tlou, FIRST_BODY_BYTE) > 0
    );
    let mut set = tlou.clone();
    set[FIRST_BODY_BYTE] = 0xC0;
    let parsed = isobmff::audio_boxes::TrackLoudnessInfo::parse(&set).expect("tlou");
    assert_eq!(parsed.try_to_bytes().expect("bytes"), set);
}
