use core::ops::{Deref, DerefMut};

use crate::tshttp::config::Config;
use crate::tshttp::{client, policy};
use broadcast_core::stage::Instant;

mod audit_1485;
mod audit_1492;
mod config_table;
mod damage;
mod edge_cases;
mod event_serde;
mod flush;
mod loss_causes;
mod policy_core;
mod policy_tests;
mod real_stream;
mod retry_after;
mod timers;
mod transitions;
mod vod;
mod vod_real;

fn status_of(code: u16) -> http::StatusCode {
    http::StatusCode::from_u16(code).expect("a valid test status code")
}

fn header_map(pairs: &[(String, String)]) -> http::HeaderMap {
    let mut map = http::HeaderMap::new();
    for (name, value) in pairs {
        map.append(
            http::HeaderName::from_bytes(name.as_bytes()).expect("a valid test header name"),
            http::HeaderValue::from_str(value).expect("a valid test header value"),
        );
    }
    map
}

/// The pre-#2685 scripted calls: a bare status code and header pairs, which the
/// policy has since taken as typed `http` values. Tests assert through the real
/// types; only the scripted call shape is adapted.
pub(crate) struct TsHttpClient(client::TsHttpClient);

impl TsHttpClient {
    pub(crate) fn with_seed(
        url: impl Into<String>,
        config: Config,
        now: Instant,
        seed: u64,
    ) -> Self {
        Self::try_with_seed(url, config, now, seed).expect("valid test config")
    }

    pub(crate) fn try_with_seed(
        url: impl Into<String>,
        config: Config,
        now: Instant,
        seed: u64,
    ) -> Result<Self, super::config::ConfigError> {
        Ok(Self(client::TsHttpClient::with_seed(
            url, config, now, seed,
        )?))
    }

    pub(crate) fn on_response(&mut self, status: u16, headers: &[(String, String)], now: Instant) {
        self.0
            .on_response(status_of(status), &header_map(headers), now);
    }
}

impl Deref for TsHttpClient {
    type Target = client::TsHttpClient;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for TsHttpClient {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

pub(crate) struct TsHttpPolicy(policy::TsHttpPolicy);

impl TsHttpPolicy {
    pub(crate) fn new(url: impl Into<String>, config: Config, now: Instant) -> Self {
        Self(policy::TsHttpPolicy::new(url, config, now).expect("valid test config"))
    }

    pub(crate) fn on_response(&mut self, status: u16, headers: &[(String, String)], now: Instant) {
        self.0
            .on_response(status_of(status), &header_map(headers), now);
    }

    pub(crate) fn on_deadline(&mut self, now: Instant) {
        self.0.on_deadline_with(now, |_, _| false);
    }
}

impl Deref for TsHttpPolicy {
    type Target = policy::TsHttpPolicy;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for TsHttpPolicy {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
