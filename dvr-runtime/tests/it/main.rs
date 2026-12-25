mod support;

/// Counts each thread's live bytes, so a test can measure what a call holds;
/// the budget is only a stop for a runaway test.
#[cfg(feature = "fs")]
type Counting = test_alloc::ThreadCapped<{ 8 << 30 }>;
#[cfg(feature = "fs")]
#[global_allocator]
static ALLOCATOR: Counting = Counting::new();

mod config;
mod crash_recovery;
#[cfg(feature = "fs")]
mod discontinuity_count;
mod golden;
mod plan_store;
mod read;
mod recover;
mod writer;

#[cfg(feature = "fs")]
mod catchup_reads;
#[cfg(feature = "fs")]
mod family;
#[cfg(feature = "fs")]
mod floor_repair;
#[cfg(feature = "fs")]
mod fmp4;
#[cfg(feature = "fs")]
mod hls_oracle;
#[cfg(feature = "fs")]
mod lifecycle;
#[cfg(feature = "fs")]
mod period_index;
#[cfg(feature = "fs")]
mod period_reads;
#[cfg(feature = "fs")]
mod real_dvbt;
#[cfg(feature = "fs")]
mod recorder_feed;
#[cfg(feature = "fs")]
mod seed;
#[cfg(feature = "fs")]
mod slot;
#[cfg(feature = "fs")]
mod writer_reader_round_trip;
