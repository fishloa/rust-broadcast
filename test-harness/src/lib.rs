pub mod ac3;
pub mod big_media;
pub mod cli_run;
pub mod client;
pub mod collect;
pub mod damage;
pub mod dash;
pub mod file_playout;
pub mod fmp4_split;
pub mod growth;
pub mod limits;
pub mod ll_hls;
pub mod matroska;
pub mod plane;
pub mod repackage;
pub mod rtmp_play_peer;
pub mod smooth_live;
pub mod still_image;
pub mod ts_timeline;
pub mod values;

extern crate self as test_harness;

#[cfg(doctest)]
#[doc = include_str!("../../docs/GETTING-STARTED.md")]
struct GettingStarted;

#[cfg(doctest)]
#[doc = include_str!("../../docs/guides/read-a-dvb-stream.md")]
struct ReadADvbStream;

#[cfg(doctest)]
#[doc = include_str!("../../docs/guides/repackage-a-file.md")]
struct RepackageAFile;

#[cfg(doctest)]
#[doc = include_str!("../../docs/guides/build-a-player.md")]
struct BuildAPlayer;

pub use collect::{
    amf0_limits, flv_demux_limits, isobmff_limits, pending_limits, pending_limits_with_samples,
    rtmp_chunk_limits, rtmp_client_config, rtmp_server_config,
};
pub use dash::{capture, loopback, synth, world};

/// The step of a sweep over many cases: `usual`, or 1, all of them, under
/// `RUST_BROADCAST_SOAK=1`. A step that shares no factor with the lengths of the sweep's inner
/// lists lets each value meet the others.
#[must_use]
pub fn sweep_step(usual: usize) -> usize {
    if test_fixtures::process::browser::long_runs_enabled() {
        1
    } else {
        usual
    }
}
