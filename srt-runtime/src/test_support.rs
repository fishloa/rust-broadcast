use core::time::Duration;

use broadcast_common::timeouts::Timeouts;

use crate::link::LinkCadence;

pub(crate) const DEFAULT_CADENCE: LinkCadence = LinkCadence {
    handshake_retransmit: Duration::from_millis(250),
    keepalive: Duration::from_secs(1),
    km_resend: Duration::from_millis(500),
    kmreq_min_interval: Duration::from_millis(100),
};

pub(crate) const SRT_TIMEOUTS: Timeouts = Timeouts::new(
    Duration::from_secs(10),
    Duration::from_secs(5),
    Duration::from_secs(5),
    Duration::from_secs(5),
);

#[cfg(feature = "tokio")]
pub(crate) const DEFAULT_MAX_PENDING: usize = 1024;
#[cfg(feature = "tokio")]
pub(crate) const DEFAULT_PENDING_TICK_INTERVAL: Duration = Duration::from_millis(100);
#[cfg(feature = "tokio")]
pub(crate) const DEFAULT_COOKIE_KEY_ROTATION: Duration = Duration::from_secs(60);
#[cfg(feature = "tokio")]
pub(crate) const DEFAULT_RECENT_ACCEPT_TTL: Duration = Duration::from_secs(10);

#[cfg(feature = "tokio")]
pub(crate) const DEFAULT_LISTENER_LIMITS: crate::io::ListenerLimits = crate::io::ListenerLimits {
    max_pending: DEFAULT_MAX_PENDING,
    pending_tick: DEFAULT_PENDING_TICK_INTERVAL,
    cookie_key_rotation: DEFAULT_COOKIE_KEY_ROTATION,
    recent_accept_ttl: DEFAULT_RECENT_ACCEPT_TTL,
};

#[cfg(feature = "tokio")]
pub(crate) fn io_config() -> crate::io::IoConfig {
    crate::io::IoConfig::new(1500, SRT_TIMEOUTS, DEFAULT_CADENCE, DEFAULT_LISTENER_LIMITS)
}
