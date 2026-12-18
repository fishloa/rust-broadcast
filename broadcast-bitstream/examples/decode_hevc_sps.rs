//! Decode the first H.265 sequence parameter set of a capture and print what
//! it states, with the RFC 6381 `hvc1` codec string built from it.
//!
//! The input is an MPEG-2 transport stream carrying HEVC. The transport layer
//! is walked with the `mpeg-ts`/`mpeg-pes` dev-dependencies so the elementary
//! stream is real bytes; finding the parameter set inside it and reading it is
//! this crate's work alone. Packets are read one at a time, so a long capture
//! is never held whole.
//!
//! ```sh
//! cargo run -p broadcast-bitstream --example decode_hevc_sps -- fixtures/ts/hevc/main10.ts
//! ```

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};

use broadcast_bitstream::rfc6381::rfc6381_hvc1;
use broadcast_bitstream::sps::{HevcSpsInfo, decode_hevc_sps};
use broadcast_bitstream::{HevcNalUnitType, NalCodec, iter_annexb_nals, nal_unit_type};
use mpeg_pes::PesAssembler;
use mpeg_ts::ts::TsPacket;

/// Length of one MPEG-2 TS packet (ISO/IEC 13818-1 §2.4.3.2).
const TS_PACKET_LEN: usize = 188;

/// The largest PES packet the assembler holds before giving up on it.
const MAX_PES_BYTES: usize = 1 << 24;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: decode_hevc_sps <capture.ts>")?;
    let mut input = File::open(&path)?;
    let sps = first_hevc_sps(&mut input)?.ok_or("no H.265 SPS in the capture")?;
    let info: HevcSpsInfo = decode_hevc_sps(&sps)?;

    println!("resolution: {}x{}", info.width(), info.height());
    println!(
        "general_profile_idc: {}, tier: {}, general_level_idc: {}",
        info.general_profile_idc(),
        if info.general_tier_flag() {
            "High"
        } else {
            "Main"
        },
        info.general_level_idc()
    );
    println!(
        "chroma_format_idc: {}, bit depths: {}/{}",
        info.chroma_format_idc(),
        info.bit_depth_luma(),
        info.bit_depth_chroma()
    );
    if let Some(fps) = info.fps() {
        println!("VUI frame rate: {fps:.3}");
    }
    println!("codec string: {}", rfc6381_hvc1(&info));
    Ok(())
}

/// The first SPS NAL unit of any PID's PES payloads, in file order.
fn first_hevc_sps(input: &mut File) -> io::Result<Option<Vec<u8>>> {
    let mut assemblers: BTreeMap<u16, PesAssembler> = BTreeMap::new();
    let mut packet = [0u8; TS_PACKET_LEN];
    loop {
        match input.read_exact(&mut packet) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }
        let Ok(ts) = TsPacket::parse(&packet) else {
            continue;
        };
        let Some(payload) = ts.payload else {
            continue;
        };
        let discontinuity = ts
            .adaptation_field()
            .and_then(Result::ok)
            .is_some_and(|af| af.discontinuity_indicator);
        let continuity = Some(mpeg_ts::unit::Continuity::new(
            ts.header.continuity_counter,
            discontinuity,
        ));
        let assembler = assemblers
            .entry(ts.header.pid.value())
            .or_insert_with(|| PesAssembler::new(MAX_PES_BYTES));
        assembler.feed(ts.header.pusi, payload, continuity);
        while let Some(pes) = assembler.pop() {
            for nal in iter_annexb_nals(&pes) {
                let kind = nal_unit_type(NalCodec::Hevc, nal).map(HevcNalUnitType::from_u8);
                if kind == Some(HevcNalUnitType::SpsNut) {
                    return Ok(Some(nal.to_vec()));
                }
            }
        }
        let _ = assembler.take_damage();
    }
}
