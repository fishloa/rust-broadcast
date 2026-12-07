//! `watch_offline` — the state behind `media-doctor watch`, fed from a file
//! instead of a UDP socket, and rendered as Prometheus text.
//!
//! [`WatchState::feed_datagram`] takes one datagram's payload and its arrival
//! time; it resynchronises on the TS packets inside, runs the TR 101 290
//! monitor, tracks SCTE-35 cues and PTS/DTS anomalies, and
//! [`WatchState::snapshot`] reports the totals. [`render_metrics`] produces the
//! exposition text the `watch` command serves on `/metrics`. The capture is cut
//! into seven-packet datagrams at 1 ms intervals, as a 10 Mbit/s multicast feed
//! would arrive.
//!
//! ```text
//! cargo run -p media-doctor --features metrics --example watch_offline
//! ```

use std::num::NonZeroUsize;
use std::time::Duration;

use media_doctor::{WatchLimits, WatchState, render_metrics};

const DATAGRAM_BYTES: usize = 7 * 188;
const DATAGRAM_INTERVAL: Duration = Duration::from_millis(1);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let limits = WatchLimits::for_profile(broadcast_core::Profile::Headend)
        .with_si_gate_capacity(NonZeroUsize::new(1024).ok_or("non-zero")?)
        .with_conformance_keys(NonZeroUsize::new(1024).ok_or("non-zero")?)
        .with_scte35(
            scte35_splice::TrackerLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_open_events(NonZeroUsize::new(64).ok_or("non-zero")?),
        );
    let mut state = WatchState::new(limits);
    let capture = test_fixtures::read("ts/h264-aac.ts");
    for (i, datagram) in capture.chunks(DATAGRAM_BYTES).enumerate() {
        state.feed_datagram(datagram, DATAGRAM_INTERVAL * u32::try_from(i)?);
    }

    let snapshot = state.snapshot();
    println!(
        "{} datagrams, {} packets, in sync: {}, {} TR 101 290 indicator(s) raised",
        snapshot.datagrams,
        snapshot.packets,
        snapshot.in_sync,
        snapshot.conformance.len()
    );
    let text = render_metrics(&state);
    for line in text
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .take(4)
    {
        println!("  {line}");
    }
    if !snapshot.in_sync || snapshot.packets == 0 {
        return Err("expected the capture to lock and be counted".into());
    }
    Ok(())
}
