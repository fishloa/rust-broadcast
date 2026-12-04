//! The numbers the in-crate tests run on: the library supplies none.

use core::time::Duration;

use crate::driver::DriverBounds;
use crate::stack::StackBounds;
use crate::transport::TransportBounds;

pub const DEFAULT_POLL_INTERVAL: Duration = TransportBounds::en50221_host().poll_interval;
pub const DEFAULT_REPLY_TIMEOUT: Duration = TransportBounds::en50221_host().reply_timeout;
pub const MAX_SETUP_ATTEMPTS: u8 = TransportBounds::en50221_host().max_setup_attempts;
pub const MAX_REASSEMBLY_LEN: usize = TransportBounds::en50221_host().max_reassembly_len;
pub const MAX_OUTBOUND_QUEUE: usize = TransportBounds::en50221_host().max_outbound_queue;
pub const MAX_SESSIONS: usize = StackBounds::en50221_host().max_sessions;
pub const MAX_PENDING_NOTIFICATIONS: usize = DriverBounds::en50221_host().max_pending_notifications;
pub const SLOT_READY_GRACE: Duration = DriverBounds::en50221_host().slot_ready_grace;
pub const MAX_STALLED_WRITES: u32 = 20;

pub const TRANSPORT: TransportBounds = TransportBounds::en50221_host();
pub const STACK: StackBounds = StackBounds::en50221_host();
pub const DRIVER: DriverBounds = DriverBounds::en50221_host();

#[cfg(test)]
mod constructor_use_tests {
    const EXAMPLES: &[(&str, &str)] = &[
        ("trace", include_str!("../examples/trace_session.rs")),
        ("mock cam", include_str!("../examples/mock_cam_session.rs")),
        ("sans io", include_str!("../examples/sans_io_core.rs")),
        ("crate docs", include_str!("lib.rs")),
    ];

    #[test]
    fn callers_use_named_device_constructors() {
        for (name, source) in EXAMPLES {
            assert!(
                source.contains("::en50221_host()"),
                "{name} must use the named constructor"
            );
            assert!(
                !source.contains("poll_interval: Duration::from_millis("),
                "{name} still hand-copies the poll interval"
            );
        }
    }
}
