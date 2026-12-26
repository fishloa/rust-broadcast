//! An aggregate of tiny NAL units takes many times its wire size once reassembled
//! (#5206: a `Vec` header and the allocator's smallest block for each unit). The
//! in-progress access unit counts [`NAL_UNIT_OVERHEAD`] for each unit against
//! `max_au_bytes`, so the peak heap of a stream of 2-byte units is a small multiple
//! of the cap, where it was about twelve times it.
#![cfg(all(feature = "std", feature = "rtp"))]

use broadcast_core::ids::TrackId;
use isobmff::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
use rtp_packet::payload::NAL_UNIT_OVERHEAD;
use test_alloc::ProcessPeak;
use test_harness::values::timescale;
use transmux::ir::CodecConfig;
use transmux::{Error, RtpMediaKind, RtpStreamDepacketiser, RtpStreamLimits, RtpStreamTrack};

#[global_allocator]
static ALLOC: ProcessPeak = ProcessPeak::new();

const CAP: usize = 1 << 20;
const UNIT: [u8; 2] = [0x41, 0x9A];
const RTP_HEADER: usize = 12;
const STAP_A: u8 = 24;
const SIZE_LEN: usize = 2;
const PACKET_UNITS: usize = 340;
const STAP_A_HEADER: usize = 1;
const PEAK_FACTOR: usize = 2;
const CLOCK: u32 = 90_000;

fn avc() -> CodecConfig {
    CodecConfig::Avc {
        config: AVCConfigurationBox::new(AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 0x42,
            profile_compatibility: 0,
            level_indication: 0x1E,
            length_size_minus_one: 3,
            sps: vec![],
            pps: vec![],
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: vec![],
        }),
        width: 0,
        height: 0,
    }
}

fn stap_packet(seq: u16, marker: bool) -> Vec<u8> {
    let mut p = vec![0x80u8, if marker { 0x80 | 96 } else { 96 }];
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(&CLOCK.to_be_bytes());
    p.extend_from_slice(&[0, 0, 0, 0]);
    p.push(STAP_A);
    for _ in 0..PACKET_UNITS {
        p.extend_from_slice(&u16::try_from(UNIT.len()).unwrap().to_be_bytes());
        p.extend_from_slice(&UNIT);
    }
    p
}

fn depacketiser() -> RtpStreamDepacketiser {
    RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            TrackId::new(1),
            RtpMediaKind::H264,
            avc(),
            timescale(CLOCK),
        )],
        RtpStreamLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_au_bytes(CAP)
            .with_reorder_depth(0),
    )
}

const PACKET_BYTES: usize = RTP_HEADER + STAP_A_HEADER + PACKET_UNITS * (SIZE_LEN + UNIT.len());
const PACKET_COST: usize = PACKET_BYTES + PACKET_UNITS * NAL_UNIT_OVERHEAD;

fn run(packets: usize) -> (usize, Result<usize, Error>) {
    let mut d = depacketiser();
    ALLOC.peak_during(|| {
        let mut samples = 0usize;
        for n in 0..packets {
            let last = n + 1 == packets;
            let seq = u16::try_from(n).unwrap();
            match d.push(TrackId::new(1), &stap_packet(seq, last)) {
                Ok(out) => samples += out.len(),
                Err(e) => return Err(e),
            }
        }
        Ok(samples)
    })
}

#[test]
fn an_aggregate_of_tiny_units_is_counted_by_what_it_takes_in_memory() {
    let under_wire_cap = CAP / PACKET_BYTES;
    let under_cost_cap = CAP / PACKET_COST;
    assert!(under_cost_cap * 2 < under_wire_cap);

    let (peak, result) = run(under_wire_cap);
    println!("wire-size run: peak {peak} for cap {CAP}: {result:?}");
    assert!(peak <= PEAK_FACTOR * CAP, "peak {peak} for cap {CAP}");
    assert!(
        matches!(result, Err(Error::BufferCapExceeded { .. })),
        "{result:?}"
    );

    let (peak, result) = run(under_cost_cap);
    assert!(result.is_ok(), "{result:?}");
    assert!(peak <= PEAK_FACTOR * CAP, "peak {peak} for cap {CAP}");
    println!("cost-size run: peak {peak} for cap {CAP}");
}
