//! Drive a `MatroskaDemux` sequential stage over a whole in-memory image.

use broadcast_core::stage::{Instant, Stage};
use transmux::DemuxEvent;
use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};

/// Every event the stage published and the error its end-of-input step gave,
/// if any.
pub struct SequentialOutcome {
    /// Events in publication order.
    pub events: Vec<DemuxEvent>,
    /// The error from a feed or from `finish`.
    pub error: Option<transmux::Error>,
}

/// Feed `bytes` in `chunk`-byte pieces, then signal EOF and finish.
#[must_use]
pub fn drive_sequential(bytes: &[u8], chunk: usize) -> SequentialOutcome {
    let config = MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(crate::collect::matroska_limits())
        .with_max_held_bytes(64 << 20)
        .with_max_unspaced_hold_bytes(64 << 20);
    let mut demux = MatroskaDemux::sequential(config);
    let mut events = Vec::new();
    let mut error = None;
    let drain = |demux: &mut MatroskaDemux, events: &mut Vec<DemuxEvent>| {
        while let Some(event) = demux.poll() {
            events.push(event);
        }
    };
    for piece in bytes.chunks(chunk.max(1)) {
        if let Err(why) = demux.feed(MatroskaInput::Next(piece), Instant::ZERO) {
            error = Some(why);
            break;
        }
        drain(&mut demux, &mut events);
    }
    if error.is_none() {
        if let Err(why) = demux.feed(MatroskaInput::Eof, Instant::ZERO) {
            error = Some(why);
        }
        drain(&mut demux, &mut events);
    }
    if error.is_none() {
        if let Err(why) = demux.finish() {
            error = Some(why);
        }
        drain(&mut demux, &mut events);
    }
    SequentialOutcome { events, error }
}
