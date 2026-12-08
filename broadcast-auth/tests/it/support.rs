use broadcast_auth::{AuthLimits, DigestLimits};
use std::time::Duration;

pub const LIMITS: AuthLimits = AuthLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_cookie_bytes(4096)
    .with_max_cookies(50)
    .with_max_path_bytes(1024)
    .with_max_header_bytes(16 * 1024)
    .with_max_challenges(16);

pub const DIGEST: DigestLimits = DigestLimits::for_profile(broadcast_core::Profile::Headend)
    .with_nonce_lifetime(Duration::from_secs(3600))
    .with_nc_capacity(65_536);
