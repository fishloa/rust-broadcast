//! Stream T2-MI packets from a capture with `T2miEventStream` and tally the
//! packet types.
//!
//! Run with: `cargo run -p dvb-stream --example t2mi_events`

use std::collections::BTreeMap;

use dvb_stream::T2miEventStream;
use futures_util::StreamExt;
use mpeg_ts::pid::Pid;

const T2MI_PID: Pid = Pid::from_const(0x0040);

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let file = tokio::fs::File::open(test_fixtures::path("t2mi/colombia-capital-t2mi.ts")).await?;
    let mut stream = T2miEventStream::new(tokio::io::BufReader::new(file), T2MI_PID);

    let mut by_type: BTreeMap<u8, u32> = BTreeMap::new();
    while let Some(event) = stream.next().await {
        *by_type.entry(event.packet_type()).or_default() += 1;
    }
    if let Some(error) = stream.take_io_error() {
        return Err(error.into());
    }

    for (packet_type, count) in &by_type {
        println!("packet_type 0x{packet_type:02X}: {count}");
    }
    println!("pump  : {:?}", stream.stats());
    println!("resync: {:?}", stream.resync_stats());
    Ok(())
}
