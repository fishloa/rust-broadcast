# multimux: security

[multimux README](https://github.com/fishloa/rust-broadcast/blob/main/multimux/README.md) · [docs.rs](https://docs.rs/multimux) · Other pages: [Getting started](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/GETTING-STARTED.md) · [Configuration](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/CONFIGURATION.md) · [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md) · [Outputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md) · **Security** · [Admin API](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md) · [Recording](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md) · [Production](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md) · [Standards](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/STANDARDS.md)

After this page you know who can watch a stream, how to put a login in front of it, how TLS, tokens
and signed URLs work, what a reverse proxy needs, and what the log and the admin API show.

## Who can watch

Without `output_auth` every output of every route is open to anyone who can reach `bind`;
`/metrics` too. By default `multimux` listens on `0.0.0.0:8080`: everyone on the network can watch.
Use `--bind 127.0.0.1:8080` or a firewall until a login is in place (`output_auth` is on this page
and as the smallest config next).

## One credential for every output

`output_auth` gates every media output of every route — manifests, init segments, segments and
parts alike — and `/metrics`. `/healthz` and `/readyz` are never gated. Schemes are chosen by `scheme`. A complete file:

```json
{
  "bind": "127.0.0.1:18082",
  "output_auth": { "scheme": "basic", "username": "viewer", "password": "s3cret" },
  "routes": [
    { "name": "cam1", "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" } }
  ]
}
```

With `output_auth` set, an unauthenticated request gets `401` with a `WWW-Authenticate` header
for Basic or Digest:

```console
$ curl -s -i http://127.0.0.1:18082/cam1/master.m3u8
HTTP/1.1 401 Unauthorized
www-authenticate: Basic realm="multimux"
```

```console
$ curl -s -u viewer:s3cret -o /dev/null -w "%{http_code}\n" http://127.0.0.1:18082/cam1/master.m3u8
200
```

### The schemes

| `scheme` | Keys | How the caller authenticates |
|---|---|---|
| `"basic"` | `username`, `password` | HTTP Basic (RFC 7617). |
| `"digest"` | `username`, `password` | HTTP Digest (RFC 7616), MD5 `qop=auth`. A fresh nonce on every challenge; an expired nonce is answered `stale=true`, and a compliant client retries without asking again. |
| `"bearer"` | `token` | `Authorization: Bearer <token>` (RFC 6750). |
| `"forwarded"` | `user_header`, `forwarded_for_header`, `trusted_proxies` | A reverse proxy has authenticated the caller; see below. |
| `"signed_url"` | `keys`: a list of `kid` and `secret` (at least 32 bytes each) | The URL carries a token in its query string; no header. Key rotation: more than one key stays valid at once. |
| `"custom"` | `type_tag`, `params` | A scheme from a `SchemeRegistry` plug-in. |

`output_auth` and `admin.auth` take the same keys (the tables below repeat them because the two
places are separate). Never use the same credential for both: the admin API can add and remove
routes, a viewer can only read.

### `output_auth`

| Key | Meaning |
|---|---|
| `scheme` | `basic`, `digest`, `bearer`, `forwarded`, `signed_url` or `custom`. Also `admin.auth`. |
| `username` | The account name, for `basic` and `digest`. Also `admin.auth`. |
| `password` | The password, for `basic` and `digest`. Also `admin.auth`. |
| `token` | The token, for `bearer`. Also `admin.auth`. |
| `bearer_token` | In a push output's `auth`: the token, as for a pull input's `auth`. |
| `user_header` | For `forwarded`: the header naming the authenticated user. Default `X-Forwarded-User`. Also `admin.auth`. |
| `forwarded_for_header` | For `forwarded`: the header the proxy sets with the client address; `null` reads it not at all. Never used for a trust decision. Default `X-Forwarded-For`. Also `admin.auth`. |
| `trusted_proxies` | For `forwarded`: addresses and CIDR blocks of the proxies allowed to set `user_header`. Omitted means loopback only (`127.0.0.0/8`, `::1`). A list must not be empty. Also `admin.auth`. |
| `keys` | For `signed_url`: the signing keys; at least one. Also `admin.auth`. |
| `kid` | In a `keys` entry: the key id, carried as `kid=` in the URL. |
| `secret` | In a `keys` entry: the HMAC secret, at least 32 bytes; checked when the configuration loads. |
| `type_tag` | For `custom`: the registered scheme. Also `admin.auth`. |
| `params` | For `custom`: passed to the scheme unchanged. Also `admin.auth`. |

## Tokens and signed URLs

A signed URL carries three query parameters, plus an optional `ip`:

```text
/cam1/media.m3u8?exp=1798311722&kid=2026-12&sig=7Iw8_ZK25L3GE2VbrN2YzlUd4Xaxv9V1PbnKuOez928
```

| Parameter | Meaning |
|---|---|
| `exp` | Absolute Unix time in seconds. The token is refused after it. No clock-skew grace: pick the window when minting. |
| `kid` | The key id. Unknown `kid` is refused; no fallback to another key. |
| `sig` | HMAC-SHA256 over `GET\n<path>\n<canonical query>`, base64url without padding. |
| `ip` | Optional. When present the request's peer address must equal it. Part of the signature either way. |

The signature covers the method, the path and every query parameter except `sig`. Reordering the
parameters does not break it; adding or removing one does. A token minted for one route does not
verify another. The signed string for the example above:

```text
GET
/cam1/media.m3u8
exp=1798311722&kid=2026-12
```

Compute the `sig` with the key of that `kid`, in any language:

```text
sig = base64url_nopad(HMAC-SHA256(secret, "GET\n/cam1/media.m3u8\nexp=1798311722&kid=2026-12"))
```

To rotate: add a new key with a new `kid`, give out URLs under it, and remove the old key once
every URL signed with it has expired. Listing two keys means both verify.

## TLS

`multimux` serves plain HTTP. TLS is the reverse proxy's job in front of it, or the client's
connection to a source or push target:

- `rtsps://` source, `rtsps://` and `rtmps://` push targets run TLS from the `tls` feature
  (`cargo install multimux` builds it in). The server's certificate and name are always verified
  against the system trust store, or `ca_certificate_pem_file` (a private CA or a self-signed
  certificate). `client_certificate` is presented when the server asks for one. A refused
  certificate, a failed handshake or a server without TLS fails the connection; nothing falls
  back to plain TCP.
- `https://` pull sources (`ts_http`, `hls_pull`, `dash_pull`, `smooth_pull`) verify the server
  the same way.

The certificates are read when the configuration is checked, where an unusable one is an error,
and again for each connection, so a renewed certificate is taken up at the next one.

## Reverse proxy

Put a web server with a certificate (Caddy, nginx) in front; `multimux` itself serves HTTP only.

**Let the proxy's login gate the streams.** Use the `forwarded` scheme: multimux trusts the
proxy's `X-Forwarded-User` header and checks no credential of its own, so there is no second
login:

```json
{
  "bind": "127.0.0.1:18082",
  "output_auth": {
    "scheme": "forwarded",
    "user_header": "X-Forwarded-User",
    "forwarded_for_header": "X-Forwarded-For",
    "trusted_proxies": ["127.0.0.0/8", "::1", "10.20.0.0/16"]
  },
  "routes": [
    { "name": "cam1", "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" } }
  ]
}
```

`trusted_proxies` lists the addresses of the proxies allowed to set `user_header`. A request from
any other address is `401` even with the header set (an IPv4-mapped IPv6 address matches its IPv4
block). `127.0.0.0/8` covers a proxy on the same host over IPv4; `::1` is loopback over IPv6.

The proxy must remove any `user_header` (and `forwarded_for_header`) a client sent, before
forwarding. multimux does not remove them and trusts a listed proxy completely.

**Other proxy notes:**

- Set `max_concurrent_requests_per_ip` only when viewers reach the origin directly. Behind a
  proxy every viewer has the proxy's address, so the limit caps them all together.
- The DASH-IF ingest listeners (`dashif_ingest`, `dashif_interface2`) speak plain HTTP; put a proxy
  with TLS in front where TLS is needed.
- A proxy that answers `gzip` to the pull inputs is refused for `ts_http`: multimux asks for
  `Accept-Encoding: identity`.
- Enable WebSocket or gRPC-style forwarding as for any HTTP/1.1 traffic; HTTP/2 is served on the
  same port.

## Open ingest

A listener that accepts a publisher with no login — an `rtmp` input without a `stream_key`, an
`srt` listener without a `passphrase`, a `dashif_ingest` or `dashif_interface2` without `auth`,
a `whip` input (never authenticates) — on a non-loopback address is refused when the file is
loaded, unless the file sets `"allow_open_ingest": true`. Loopback listeners are always allowed.
An RTMP route with a `stream_key`, an SRT listener with a `passphrase`, a caller-mode SRT input
and every pull input are unaffected. The message names the route and the address:

```text
route "cam1" accepts publishers with no authentication on the non-loopback address "0.0.0.0:1936"; bind a loopback address, set an authentication knob (an RTMP stream_key, an SRT passphrase), or set allow_open_ingest to true to accept the risk
```

Set `allow_open_ingest` only behind something that authenticates publishers.

## Pull credentials

A pull input's `auth` (`username`/`password`, or `bearer_token`) or its URL `user:password@`:
the credential belongs to the source's origin (scheme, host, port). A request to another origin —
an absolute URL on another host, a redirect target — goes without `Authorization`, and a Digest
challenge from a redirect target is not answered. An explicit `auth` wins over the URL's
`user:password@`.

`dash_pull` refuses, by default, any URL its MPD names that leaves the MPD's own origin: a
`BaseURL`, a segment URL, a `<Location>`, a `UTCTiming`, or the MPD's own address after a
redirect. A hostile manifest cannot make the origin fetch a cloud metadata address or another
internal URL. Turn it off only with `allow_cross_origin: true`, and only for an MPD you trust
with a CDN origin (see [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md)).

## What the log hides

No credential reaches a log line, an error message, a `Debug` output or an answer of the admin
API.

- A failing source logs the cause and the scheme, host and port, never the password, path or query
  of its URL, a key or a passphrase, or the address a redirect pointed to.
- A push URL is logged as `scheme://host[:port]/<redacted>`:
  `INFO multimux::origin: RTMP push output starting url=rtmp://127.0.0.1:19350/<redacted>`.
- A configuration error names the key and its place but never a value: a secret of the wrong type
  is `` `output_auth.password` must be a string ``, a key that stands in for a secret in an
  answer read back as a configuration is refused with a message that says so.
- A bad `listen` or `remote` address is reported without the query or `user:password@` written
  in it, which may hold a passphrase.
- The passphrase of an SRT link is not read from a URL (refused there); the admin answer shows
  `***` for it.

## Limits per client

- `max_concurrent_requests` bounds requests served at once across all routes. Over it a request
  waits `concurrency_queue_timeout_secs`, then gets `503`. One peer may hold the whole pool
  unless `max_concurrent_requests_per_ip` is set (an IPv6 peer is counted by its /64): the share
  an address can take, set when viewers reach the origin directly and left unset behind a CDN
  or proxy.
- One peer holds at most 64 connections of the 1024 the listener accepts.
- A client that stops taking its response loses its connection after `idle_write_timeout_secs`
  (30 s). The rule counts bytes at the socket while the origin has bytes to write; a steady
  reader gets the whole segment, and a client reading a byte at a time is bounded by a minimum
  rate of `MIN_WRITE_BYTES_PER_SEC` (1 KiB/s) over each timeout. A slower link needs a higher
  timeout. On HTTP/2 each stream must also take 16 KiB in each timeout.
- An idle HTTP/1.1 connection ends at the header-read deadline (10 s); an idle HTTP/2 connection
  ends `h2_idle_timeout_secs` (60 s) after its last stream.
- `max_request_body_bytes` (16 KiB) caps a request body.

## Secrets in the process

ICE credentials, WHIP and WHEP session ids, `ETag` tokens and RTP SSRCs come from the operating
system's CSPRNG. The process never prints them, and a `Debug` rendering never holds a credential.

## See also

- [Admin API](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md): the admin listener has its own required login.
- [Production](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md): limits and what to alert on.
