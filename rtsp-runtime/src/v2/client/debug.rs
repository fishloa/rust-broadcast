//! What `Debug` prints of a client: how much there is, since requests, sessions and received bytes hold
//! secrets.

use core::fmt;

use super::Client;

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("config", &self.config)
            .field("is_connected", &self.is_connected())
            .field("sessions", &self.sessions.len())
            .field("writes", &self.writes.len())
            .field("events", &self.events.len())
            .finish_non_exhaustive()
    }
}
