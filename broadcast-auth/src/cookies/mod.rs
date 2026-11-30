//! Cookie jar scoped to the session origin (RFC 6265 sections 5.1.3, 5.1.4, 5.2, 5.3, 5.4).
//!
//! `Set-Cookie` parsing is the `cookie` crate's; domain-match and path-match are
//! `cookie_store`'s pure `CookieDomain`/`CookiePath`; expiry runs on the session's injected
//! microsecond clock. `Expires` is ignored; see `private/specs-verified/ietf/broadcast-client/cookies.md` for the documented deviations.

extern crate alloc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use std::sync::{Arc, Mutex, MutexGuard};

use broadcast_common::units::MICROS_PER_SEC;
use cookie::Cookie;
use cookie_store::{CookieDomain, CookiePath};
use http::HeaderMap;
use http::header::SET_COOKIE;
use url::{Origin, Url};

use crate::AuthLimits;

const SECURE_PREFIX: &str = "__secure-";
const HOST_PREFIX: &str = "__host-";
const ROOT_PATH: &str = "/";
const HTTPS: &str = "https";
const PAIR_SEPARATOR: &str = "; ";

#[derive(Clone)]
struct Stored {
    name: String,
    value: String,
    domain: CookieDomain,
    path: CookiePath,
    secure: bool,
    expires_us: Option<u64>,
}

impl Stored {
    fn expired_at(&self, now_us: u64) -> bool {
        self.expires_us.is_some_and(|at| now_us >= at)
    }
}

pub(crate) struct CookieJar {
    origin: Origin,
    host_only: CookieDomain,
    root: CookiePath,
    cookies: Arc<Mutex<Vec<Stored>>>,
    limits: AuthLimits,
}

/// A second handle on this jar: what one writes, the other reads (an
/// [`AuthState`](crate::AuthState) clone shares its session's cookies, RFC 6265
/// §5.3).
impl Clone for CookieJar {
    fn clone(&self) -> Self {
        Self {
            origin: self.origin.clone(),
            host_only: self.host_only.clone(),
            root: self.root.clone(),
            cookies: Arc::clone(&self.cookies),
            limits: self.limits,
        }
    }
}

impl CookieJar {
    pub(crate) fn new(origin: &Url, limits: AuthLimits) -> Self {
        Self {
            origin: origin.origin(),
            host_only: CookieDomain::host_only(origin).unwrap_or(CookieDomain::NotPresent),
            root: CookiePath::new(ROOT_PATH, origin),
            cookies: Arc::new(Mutex::new(Vec::new())),
            limits,
        }
    }

    pub(crate) fn seed(&mut self, pairs: &[(String, String)]) {
        let https = matches!(&self.origin, Origin::Tuple(scheme, _, _) if scheme == HTTPS);
        for (name, value) in pairs {
            if name.len().saturating_add(value.len()) > self.limits.max_cookie_bytes {
                continue;
            }
            let prefixed = has_prefix(name, SECURE_PREFIX) || has_prefix(name, HOST_PREFIX);
            if prefixed && !https {
                continue;
            }
            self.insert(Stored {
                name: name.clone(),
                value: value.clone(),
                domain: self.host_only.clone(),
                path: self.root.clone(),
                secure: prefixed,
                expires_us: None,
            });
        }
    }

    pub(crate) fn receive(&mut self, url: &Url, headers: &HeaderMap, now_us: u64) {
        if url.origin() != self.origin {
            return;
        }
        for line in headers.get_all(SET_COOKIE) {
            let Ok(line) = line.to_str() else {
                continue;
            };
            self.receive_line(url, line, now_us);
        }
    }

    fn receive_line(&mut self, url: &Url, line: &str, now_us: u64) {
        let Ok(parsed) = Cookie::parse(line) else {
            return;
        };
        let (name, value) = parsed.name_value_trimmed();
        if name.len().saturating_add(value.len()) > self.limits.max_cookie_bytes {
            return;
        }
        let secure = parsed.secure().unwrap_or(false);
        if secure && url.scheme() != HTTPS {
            return;
        }
        if has_prefix(name, SECURE_PREFIX) && !secure {
            return;
        }
        if has_prefix(name, HOST_PREFIX)
            && !(secure && parsed.path() == Some(ROOT_PATH) && parsed.domain().is_none())
        {
            return;
        }
        let domain = match CookieDomain::try_from(&parsed) {
            Ok(domain @ CookieDomain::Suffix(_)) if domain.matches(url) => domain,
            Ok(CookieDomain::NotPresent | CookieDomain::Empty) => self.host_only.clone(),
            _ => return,
        };
        let path = CookiePath::new(parsed.path().unwrap_or_default(), url);
        if path.len() > self.limits.max_path_bytes {
            return;
        }
        let expires_us = match parsed.max_age() {
            Some(age) => {
                let secs = age.whole_seconds();
                if secs <= 0 {
                    self.remove(name, &path);
                    return;
                }
                let delta = u64::try_from(secs)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(MICROS_PER_SEC);
                Some(now_us.saturating_add(delta))
            }
            None => None,
        };
        self.insert(Stored {
            name: name.to_string(),
            value: value.to_string(),
            domain,
            path,
            secure,
            expires_us,
        });
    }

    /// The stored cookies. A poisoned lock is treated as an empty jar: a
    /// cookie that could not be read is a missing cookie, never a panic in the
    /// request path.
    fn store(&self) -> MutexGuard<'_, Vec<Stored>> {
        self.cookies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn remove(&mut self, name: &str, path: &CookiePath) {
        self.store()
            .retain(|c| !(c.name == name && c.path == *path));
    }

    fn insert(&mut self, cookie: Stored) {
        let mut store = self.store();
        if let Some(slot) = store
            .iter_mut()
            .find(|c| c.name == cookie.name && c.path == cookie.path)
        {
            *slot = cookie;
            return;
        }
        store.push(cookie);
        if store.len() > self.limits.max_cookies {
            store.remove(0);
        }
    }

    pub(crate) fn header_for(&mut self, url: &Url, now_us: u64) -> Option<String> {
        if url.origin() != self.origin {
            return None;
        }
        let mut store = self.store();
        store.retain(|c| !c.expired_at(now_us));
        let secure = url.scheme() == HTTPS;
        let mut matching: Vec<&Stored> = store
            .iter()
            .filter(|c| (secure || !c.secure) && c.domain.matches(url) && c.path.matches(url))
            .collect();
        if matching.is_empty() {
            return None;
        }
        matching.sort_by_key(|c| core::cmp::Reverse(c.path.len()));
        let mut header = String::new();
        for cookie in matching {
            let pair = format!("{}={}", cookie.name, cookie.value);
            let separator = if header.is_empty() {
                0
            } else {
                PAIR_SEPARATOR.len()
            };
            if header
                .len()
                .saturating_add(separator)
                .saturating_add(pair.len())
                > self.limits.max_header_bytes
            {
                continue;
            }
            if separator > 0 {
                header.push_str(PAIR_SEPARATOR);
            }
            header.push_str(&pair);
        }
        (!header.is_empty()).then_some(header)
    }

    pub(crate) fn export(&self, now_us: u64) -> Vec<(String, String)> {
        self.store()
            .iter()
            .filter(|c| !c.expired_at(now_us))
            .map(|c| (c.name.clone(), c.value.clone()))
            .collect()
    }
}

impl core::fmt::Debug for CookieJar {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CookieJar")
            .field("cookies", &self.store().len())
            .finish_non_exhaustive()
    }
}

fn has_prefix(name: &str, prefix: &str) -> bool {
    name.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

#[cfg(test)]
mod clock;
#[cfg(test)]
mod differential;
#[cfg(test)]
mod legacy;
#[cfg(test)]
mod sibling;
