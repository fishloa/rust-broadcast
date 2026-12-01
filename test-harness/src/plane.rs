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

fn nz(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap_or(NonZeroUsize::MIN)
}

pub fn trunk_limits() -> TrunkLimits {
    TrunkLimits {
        timed_capacity: nz(TIMED),
        sparse_capacity: nz(SPARSE),
        segment_capacity: nz(SEGMENT),
        event_capacity: nz(EVENT),
        part_capacity: nz(PART),
        waiter_capacity: nz(WAITERS),
        handover_log_capacity: nz(HANDOVERS),
        track_change_log_capacity: nz(TRACK_CHANGES),
        stall_ingest_max_wait: STALL_WAIT,
    }
}

pub fn trunk_config() -> TrunkConfig {
    TrunkConfig::new(trunk_limits())
}

pub fn max_programs() -> NonZeroUsize {
    nz(PROGRAMS)
}

pub fn ingest_config(handshake: HandshakePolicy) -> IngestConfig {
    IngestConfig::new(handshake, trunk_config(), max_programs())
}
