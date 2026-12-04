//! Condition a capture with several operations, then flag PCR breaks.
//!
//! Runs `m6-single.ts` through service extraction, PAT regeneration, PCR
//! restamping and null-packet removal, then clears the
//! `discontinuity_indicator` on the France PCR-break capture and shows
//! `honor_pcr_discontinuity` setting it again.
//!
//! ```bash
//! cargo run -p ts-fix --example condition_stream
//! ```

use std::fs::File;
use std::io::{self, Read};

use ts_fix::{PcrRestamp, PidFilter, Stuffing, TsFix};

const TS_PACKET_LEN: usize = 188;
const READ_CHUNK_LEN: usize = 1 << 20;
const PROGRAM_NUMBER: u16 = 1025;
const ADAPTATION_FLAG_BIT: u8 = 0x20;
const DISCONTINUITY_BIT: u8 = 0x80;
const AF_LENGTH_OFFSET: usize = 4;
const AF_FLAGS_OFFSET: usize = 5;
const HEADER_FLAGS_OFFSET: usize = 3;

fn read_packet(reader: &mut impl Read, packet: &mut [u8; TS_PACKET_LEN]) -> io::Result<bool> {
    let mut filled = 0usize;
    while filled < packet.len() {
        let read = reader.read(&mut packet[filled..])?;
        if read == 0 {
            return Ok(false);
        }
        filled += read;
    }
    Ok(true)
}

fn open(rel: &str) -> io::Result<io::BufReader<File>> {
    let file = File::open(test_fixtures::path(rel))?;
    Ok(io::BufReader::with_capacity(READ_CHUNK_LEN, file))
}

fn is_flagged(packet: &[u8]) -> bool {
    packet[HEADER_FLAGS_OFFSET] & ADAPTATION_FLAG_BIT != 0
        && packet[AF_LENGTH_OFFSET] > 0
        && packet[AF_FLAGS_OFFSET] & DISCONTINUITY_BIT != 0
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut reader = open("ts/m6-single.ts")?;
    let mut engine = TsFix::builder()
        .filter_pids(PidFilter::service(PROGRAM_NUMBER))
        .regen_psi()
        .restamp_pcr(PcrRestamp::interpolate())
        .stuffing(Stuffing::drop_nulls())
        .build()?;
    let (mut packets_in, mut packets_out) = (0usize, 0usize);
    let mut packet = [0u8; TS_PACKET_LEN];
    while read_packet(&mut reader, &mut packet)? {
        packets_in += 1;
        engine.push(&packet, |_| packets_out += 1)?;
    }
    engine.finish(|_| packets_out += 1);
    println!("service {PROGRAM_NUMBER}: {packets_in} packets in, {packets_out} out");

    let mut reader = open("ts/france-pcr-discontinuity.ts")?;
    let mut engine = TsFix::builder().honor_pcr_discontinuity().build()?;
    let (mut flagged_before, mut flagged_after) = (0usize, 0usize);
    while read_packet(&mut reader, &mut packet)? {
        flagged_before += usize::from(is_flagged(&packet));
        if packet[HEADER_FLAGS_OFFSET] & ADAPTATION_FLAG_BIT != 0 && packet[AF_LENGTH_OFFSET] > 0 {
            packet[AF_FLAGS_OFFSET] &= !DISCONTINUITY_BIT;
        }
        engine.push(&packet, |out| flagged_after += usize::from(is_flagged(out)))?;
    }
    engine.finish(|out| flagged_after += usize::from(is_flagged(out)));
    println!(
        "discontinuity flags: {flagged_before} in the capture, {flagged_after} restored after clearing them"
    );
    Ok(())
}
