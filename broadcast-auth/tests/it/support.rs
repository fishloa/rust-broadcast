use broadcast_auth::{AuthLimits, DigestLimits};
use std::time::Duration;

pub const LIMITS: AuthLimits = AuthLimits {
    max_cookie_bytes: 4096,
    max_cookies: 50,
    max_path_bytes: 1024,
    max_header_bytes: 16 * 1024,
    max_challenges: 16,
};

pub const DIGEST: DigestLimits = DigestLimits {
    nonce_lifetime: Duration::from_secs(3600),
    nc_capacity: 65_536,
};
