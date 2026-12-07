//! Decode the L1-pre signalling and the DVB-T2 timestamps from a T2-MI capture.
//!
//! Run with: `cargo run -p dvb-t2mi --example l1_and_timestamp`

use dvb_t2mi::payload::AnyPayload;
use dvb_t2mi::pump::T2miPump;
use mpeg_ts::pid::Pid;
use mpeg_ts::reader::PacketReader;

const T2MI_PID: Pid = Pid::from_const(0x0040);

/// Bytes one read asks the source for: this program's trade between syscall
/// cost and memory.
const READ_CHUNK_LEN: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(1 << 20) {
    Some(n) => n,
    None => std::num::NonZeroUsize::MIN,
};

/// Lock after five consecutive sync bytes at a 188-, 192- or 204-byte stride:
/// this program's choice of how a capture is framed.
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::standard()
    .with_confirmations(
        match core::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
            Some(n) => n,
            None => core::num::NonZeroUsize::MIN,
        },
    )
    .with_strides(&mpeg_ts::resync::PacketStride::ALL)
    .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("t2mi/colombia-capital-t2mi.ts");
    let file = std::fs::File::open(&path)?;

    let mut pump = T2miPump::new(T2MI_PID);
    let mut first_l1 = true;
    let mut timestamps = 0u32;
    for packet in PacketReader::new(file, READ_CHUNK_LEN, RESYNC) {
        for event in pump.feed_ts(&packet?) {
            let Ok(payload) = event.payload() else {
                continue;
            };
            match payload {
                AnyPayload::L1Current(l1) if first_l1 => {
                    first_l1 = false;
                    let pre = l1.l1_pre()?;
                    println!("guard interval : {}", pre.guard_interval);
                    println!("pilot pattern  : {}", pre.pilot_pattern);
                    println!("cell id        : {}", pre.cell_id);
                    println!("num RF         : {}", pre.num_rf);
                }
                AnyPayload::Timestamp(ts) => {
                    if timestamps == 0 {
                        println!("first emission offset: {:?}", ts.emission_offset());
                    }
                    timestamps += 1;
                }
                _ => {}
            }
        }
    }
    println!("timestamp packets: {timestamps}");
    Ok(())
}
