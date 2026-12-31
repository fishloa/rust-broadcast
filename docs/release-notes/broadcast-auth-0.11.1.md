# broadcast-auth 0.11.1

_Released 2026-12-30._

For servers and clients that verify HTTP or RTSP Digest authentication. A server that offers both `auth` and `auth-int` is now answered with `auth`, and a client asking for `auth-int` gets the right digest. Two small additions serve RTSP servers that track users.

## Fixed

- Digest: a server offering `qop="auth,auth-int"` is answered with `auth`, whatever the request body (#5152). `http-auth` 0.1 took `auth-int` over `auth` whenever it was given a body, which `RequestContext::new` always did (`Some(&[])`), hashed the body itself where the digest puts the body hash, and the response never verified. When only `auth-int` is offered it is now computed correctly (MD5, SHA-256, SHA-512-256; an absent body is empty).
- `AuthState::handle_unauthorized` decides on a replay only when the credentials can answer the challenge with an `Authorization` header; otherwise it returns `Wait` with `AuthRejected` (#5334). Credentials that cannot be sent in a header (a bearer token outside ASCII, for example) used to be answered with `Replay` every time, so a client sent the same request again without them.

## New

- `Error::LoginRefused`: the server refused the credentials, or asked for some when there are none (#5276).
- `Verifier::user`: who sent a request that `verify` accepted, for a server that keeps something per user (#5136).

## Upgrading

No API break. If your server answered Digest clients with `auth-int` before, the client side now verifies.

---

Published from tag `broadcast-auth-v0.11.1`.
