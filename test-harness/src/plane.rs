use crate::values::nz;
use core::num::NonZeroUsize;
use core::time::Duration;

use media_plane::ingress::{HandshakePolicy, IngestConfig};
use media_plane::trunk::{TrunkConfig, TrunkLimits};

const TIMED: usize = 64;
const SPARSE: usize = 16;
const SEGMENT: usize = 8;
const EVENT: usize = 64;
const PART: usize = 64;
const WAITERS: usize = 65_536;
const PROGRAMS: usize = 64;
const HANDOVERS: usize = 32;
const TRACK_CHANGES: usize = 1024;
const STALL_WAIT: Duration = Duration::from_secs(2);

pub fn trunk_limits() -> TrunkLimits {
    TrunkLimits::for_profile(broadcast_core::Profile::Headend)
        .with_timed_capacity(nz(TIMED))
        .with_sparse_capacity(nz(SPARSE))
        .with_segment_capacity(nz(SEGMENT))
        .with_event_capacity(nz(EVENT))
        .with_part_capacity(nz(PART))
        .with_waiter_capacity(nz(WAITERS))
        .with_handover_log_capacity(nz(HANDOVERS))
        .with_track_change_log_capacity(nz(TRACK_CHANGES))
        .with_stall_ingest_max_wait(STALL_WAIT)
}

pub fn trunk_config() -> TrunkConfig {
    TrunkConfig::new(trunk_limits())
}

pub fn max_programs() -> NonZeroUsize {
    nz(PROGRAMS)
}

pub fn ingest_config(handshake: HandshakePolicy) -> IngestConfig {
    IngestConfig::for_profile(broadcast_core::Profile::Headend, handshake)
        .with_trunk(trunk_config())
        .with_max_programs(max_programs())
}
