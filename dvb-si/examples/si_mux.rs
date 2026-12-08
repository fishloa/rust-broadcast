//! Build a PAT and a PMT, schedule them with [`SiMux`] and read the packets
//! back with [`SiDemux`].
//!
//! Run with: `cargo run -p dvb-si --example si_mux`
//!
//! `SiMux` re-sends each registered section at its maximum repetition interval
//! and keeps every PID's continuity counter continuous. The caller owns the
//! clock: each [`SiMux::poll`] is given the current [`Instant`] and returns the
//! 188-byte packets due by then.

use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_core::Serialize;
use broadcast_core::stage::Instant;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::DescriptorLoop;
use dvb_si::mux::{SiMux, SiMuxLimits};
use dvb_si::tables::pat::{PatEntry, PatSection};
use dvb_si::tables::pmt::{PmtSection, PmtStream, StreamType};
use dvb_si::tables::{AnyTableSection, SectionVersion};
use mpeg_ts::pid::Pid;

const PROGRAM_NUMBER: u16 = 1;
const TRANSPORT_STREAM_ID: u16 = 0x0042;
const PMT_PID: Pid = Pid::from_const(0x0100);
const VIDEO_PID: Pid = Pid::from_const(0x0101);
const AUDIO_PID: Pid = Pid::from_const(0x0102);
const MAX_REJECTED: NonZeroUsize = NonZeroUsize::MIN.saturating_add(15);
const STEP: Duration = Duration::from_millis(100);
const RUN_FOR: Duration = Duration::from_secs(2);

fn to_bytes(section: &impl Serialize<Error = dvb_si::Error>) -> Result<Vec<u8>, dvb_si::Error> {
    let mut bytes = vec![0u8; section.serialized_len()];
    section.serialize_into(&mut bytes)?;
    Ok(bytes)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pat = PatSection::new(
        TRANSPORT_STREAM_ID,
        0,
        true,
        0,
        0,
        vec![PatEntry::new(PROGRAM_NUMBER, PMT_PID)],
    );
    let pmt = PmtSection::new(
        PROGRAM_NUMBER,
        SectionVersion::new(0, true, 0, 0),
        VIDEO_PID,
        DescriptorLoop::new(&[]),
        vec![
            PmtStream::new(StreamType::H264, VIDEO_PID, DescriptorLoop::new(&[])),
            PmtStream::new(StreamType::AacAdts, AUDIO_PID, DescriptorLoop::new(&[])),
        ],
    );

    let mut mux = SiMux::new(
        SiMuxLimits::for_profile(broadcast_core::Profile::Headend).with_max_rejected(MAX_REJECTED),
    );
    mux.upsert_pat(to_bytes(&pat)?)
        .map_err(|rejection| format!("PAT refused: {rejection}"))?;
    mux.upsert_pmt(PMT_PID, to_bytes(&pmt)?)
        .map_err(|rejection| format!("PMT refused: {rejection}"))?;

    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(NonZeroUsize::MAX),
    );
    let mut elapsed = Duration::ZERO;
    let mut packets = 0usize;
    while elapsed <= RUN_FOR {
        for packet in mux.poll(Instant::after_epoch(elapsed)) {
            packets += 1;
            for event in demux.feed(&packet) {
                match event.table_section()? {
                    AnyTableSection::PatSection(pat) => {
                        println!("{elapsed:>6.1?}  PAT: {} programme(s)", pat.entries.len());
                    }
                    AnyTableSection::PmtSection(pmt) => {
                        println!(
                            "{elapsed:>6.1?}  PMT programme {}: {} stream(s)",
                            pmt.program_number,
                            pmt.streams.len()
                        );
                    }
                    other => println!("{elapsed:>6.1?}  {other:?}"),
                }
            }
        }
        elapsed += STEP;
    }
    println!("\n{packets} packets emitted in {RUN_FOR:?}");
    Ok(())
}
