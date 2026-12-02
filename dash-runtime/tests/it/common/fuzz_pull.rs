use broadcast_core::stage::Instant;
use dash_runtime::client::{DashClient, Error, FailureClass, PullLimits, ResourceId};
use test_fixtures::fuzz::CAPS;

pub const PENDING_CAP: usize = 4_096;
pub const BASE_URL: &str = "http://example/dash/";
pub const MPD_NAME: &str = "stream.mpd";
const WINDOW_MASK: u8 = 0b11;
const CAP_SHIFT: u32 = 2;
const CAP_MASK: u8 = 0b11;

pub fn pull_limits(flags: u8) -> PullLimits {
    let mut limits = test_harness::dash::pull_limits();
    limits.max_inflight_segments = usize::from(flags & WINDOW_MASK) + 1;
    let cap = CAPS[usize::from((flags >> CAP_SHIFT) & CAP_MASK)];
    limits.max_segment_failures = cap;
    limits.max_init_failures = cap;
    limits
}

pub fn deliver_resource(client: &mut DashClient, now: Instant, id: ResourceId, body: &[u8]) {
    let result = match id {
        ResourceId::Init { .. } => client.on_init(id, body, now),
        ResourceId::Index { .. } => client.on_index(id, body, now),
        _ => client.on_segment(id, body, now),
    };
    if let Err(Error::Rejected { id, class, .. }) = result
        && let FailureClass::Retry { .. } = class
    {
        client.retry(id, now);
    }
}
