//! Recover the inner transport stream carried in a T2-MI capture's BBFrames.
//!
//! Run with: `cargo run -p dvb-t2mi --example recover_inner_ts`

use dvb_t2mi::inner_ts::InnerTsRecovery;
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

    let mut recovery = InnerTsRecovery::new(T2MI_PID);
    let mut inner_packets = 0usize;
    for outer in PacketReader::new(file, READ_CHUNK_LEN, RESYNC) {
        inner_packets += recovery.feed(&outer?).len();
    }

    println!("inner TS packets recovered: {inner_packets}");
    let plps: Vec<u8> = recovery.plps_seen().collect();
    println!("PLPs seen: {plps:?}");
    println!("BBFrames filtered out: {}", recovery.filtered_bbframes());
    Ok(())
}
