//! The scheme-agnostic credential model shared by every auth-facing client.

use crate::constant_time_eq;

/// Credentials for one of the supported auth schemes.
///
/// The variant is the caller's choice of wire scheme, and a server's challenge
/// never overrides it: [`Credentials::Basic`] answers only a Basic challenge,
/// [`Credentials::Digest`] only a Digest one, so a Digest-only caller is never
/// downgraded to a cleartext Basic by whoever sends the `401`.
/// [`Credentials::Password`] (what [`Credentials::new`] builds) is the explicit
/// opt-in to either: the strongest scheme the server offers.
#[non_exhaustive]
#[derive(Clone)]
pub enum Credentials {
    /// Username/password for HTTP Basic auth (RFC 7617) — or RTSP's reuse of
    /// it (RFC 2326 §14/§16).
    Basic {
        /// Account username.
        username: String,
        /// Account password.
        password: String,
    },
    /// Username/password for HTTP Digest auth (RFC 7616) — or RTSP's reuse of
    /// it (RFC 2326 §14).
    Digest {
        /// Account username.
        username: String,
        /// Account password.
        password: String,
    },
    /// Username/password the caller allows to answer a Basic or a Digest
    /// challenge, whichever the server offers, Digest preferred.
    Password {
        /// Account username.
        username: String,
        /// Account password.
        password: String,
    },
    /// A bearer token (RFC 6750) — sent verbatim as `Authorization: Bearer
    /// <token>` with no challenge round-trip required.
    Bearer {
        /// The opaque bearer token.
        token: String,
    },
}

/// Constant-time in the secret (`password`/`token`) bytes via
/// `subtle::ConstantTimeEq`, so comparing two credentials does not leak the
/// length of a matching prefix (issue #1142). Usernames are not secret. Two
/// different variants are never equal.
impl PartialEq for Credentials {
    fn eq(&self, other: &Self) -> bool {
        let ct = |a: &str, b: &str| constant_time_eq(a.as_bytes(), b.as_bytes());
        match (self, other) {
            (
                Credentials::Basic {
                    username: ua,
                    password: pa,
                },
                Credentials::Basic {
                    username: ub,
                    password: pb,
                },
            )
            | (
                Credentials::Digest {
                    username: ua,
                    password: pa,
                },
                Credentials::Digest {
                    username: ub,
                    password: pb,
                },
            )
            | (
                Credentials::Password {
                    username: ua,
                    password: pa,
                },
                Credentials::Password {
                    username: ub,
                    password: pb,
                },
            ) => ua == ub && ct(pa, pb),
            (Credentials::Bearer { token: a }, Credentials::Bearer { token: b }) => ct(a, b),
            _ => false,
        }
    }
}

impl Eq for Credentials {}

/// Wipe the password/token on drop (issue #1142) so it does not linger in
/// freed memory.
impl Drop for Credentials {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        match self {
            Credentials::Basic { password, .. }
            | Credentials::Digest { password, .. }
            | Credentials::Password { password, .. } => {
                password.zeroize();
            }
            Credentials::Bearer { token } => token.zeroize(),
        }
    }
}

impl Credentials {
    /// Convenience constructor for the common password-based case: a
    /// [`Credentials::Password`], which answers whichever of Basic or Digest
    /// the server's `WWW-Authenticate` challenge offers (Digest preferred).
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Credentials::Password {
            username: username.into(),
            password: password.into(),
        }
    }

    /// Constructs a bearer-token credential (RFC 6750).
    pub fn bearer(token: impl Into<String>) -> Self {
        Credentials::Bearer {
            token: token.into(),
        }
    }

    /// Returns the `(username, password)` pair for a password-based scheme,
    /// or `None` for `Bearer`.
    pub(crate) fn username_password(&self) -> Option<(&str, &str)> {
        match self {
            Credentials::Basic { username, password }
            | Credentials::Digest { username, password }
            | Credentials::Password { username, password } => Some((username, password)),
            Credentials::Bearer { .. } => None,
        }
    }
}

/// Manual `Debug` (rather than `#[derive(Debug)]`): every scheme carries a
/// secret (`password`/`token`) that must never render verbatim. Usernames are
/// not secret and are shown as-is to keep the output useful for diagnostics.
impl core::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Credentials::Basic { username, .. } => f
                .debug_struct("Credentials::Basic")
                .field("username", username)
                .field("password", &"***")
                .finish(),
            Credentials::Digest { username, .. } => f
                .debug_struct("Credentials::Digest")
                .field("username", username)
                .field("password", &"***")
                .finish(),
            Credentials::Password { username, .. } => f
                .debug_struct("Credentials::Password")
                .field("username", username)
                .field("password", &"***")
                .finish(),
            Credentials::Bearer { .. } => f
                .debug_struct("Credentials::Bearer")
                .field("token", &"***")
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Equality is constant-time in the secret (#1142) but must stay exact: a
    // difference in the last byte, in length, in username, or in variant is
    // never equal.
    #[test]
    fn equality_is_exact_across_secret_username_and_variant() {
        let base = Credentials::new("admin", "s3cr3t-password");
        assert_eq!(base, Credentials::new("admin", "s3cr3t-password"));
        assert_ne!(base, Credentials::new("admin", "s3cr3t-passworD"));
        assert_ne!(base, Credentials::new("admin", "s3cr3t-passwor"));
        assert_ne!(base, Credentials::new("admin2", "s3cr3t-password"));
        assert_ne!(
            base,
            Credentials::Basic {
                username: "admin".into(),
                password: "s3cr3t-password".into(),
            }
        );
        assert_eq!(Credentials::bearer("tok"), Credentials::bearer("tok"));
        assert_ne!(Credentials::bearer("tok"), Credentials::bearer("tol"));
        assert_ne!(Credentials::bearer("tok"), base);
    }

    // Security-blocker regression (pre-release audit): `Credentials` must
    // never render a secret via `{:?}`. Must FAIL if `Debug` reverts to a
    // plain `#[derive(Debug)]`.
    #[test]
    fn basic_debug_redacts_password_but_keeps_username() {
        let creds = Credentials::Basic {
            username: "admin".to_string(),
            password: "s3cr3t-password".to_string(),
        };
        let debug = format!("{creds:?}");
        assert!(!debug.contains("s3cr3t-password"), "leaked: {debug}");
        assert!(
            debug.contains("admin"),
            "username should be visible: {debug}"
        );
        assert!(debug.contains("***"), "expected redaction marker: {debug}");
    }

    #[test]
    fn digest_debug_redacts_password_but_keeps_username() {
        let creds = Credentials::Digest {
            username: "camera-user".to_string(),
            password: "hunter2-super-secret".to_string(),
        };
        let debug = format!("{creds:?}");
        assert!(!debug.contains("hunter2-super-secret"), "leaked: {debug}");
        assert!(
            debug.contains("camera-user"),
            "username should be visible: {debug}"
        );
        assert!(debug.contains("***"), "expected redaction marker: {debug}");
    }

    #[test]
    fn bearer_debug_redacts_token() {
        let creds = Credentials::bearer("super-secret-bearer-token-xyz");
        let debug = format!("{creds:?}");
        assert!(
            !debug.contains("super-secret-bearer-token-xyz"),
            "leaked: {debug}"
        );
        assert!(debug.contains("***"), "expected redaction marker: {debug}");
    }
}
