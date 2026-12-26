# multimux

[![crates.io](https://img.shields.io/crates/v/multimux.svg)](https://crates.io/crates/multimux)
[![docs.rs](https://img.shields.io/docsrs/multimux)](https://docs.rs/multimux)

Multi-input, multi-output just-in-time repackaging origin. It pulls or receives live media over any of eleven network ingest transports (RTSP, RTP, TS over UDP, TS over HTTP, HLS pull, DASH pull, Smooth pull, RTMP, WHIP, DASH-IF ingest, SRT), a file, or a `Custom` plug-in, and serves each stream as any combination of low-latency delivery protocols, from one in-process tokio + axum HTTP origin. Library crate; the `multimux` binary is `multimux-cli`.

```text
  RTSP   ─┐                                          ┌─▶  LL-HLS   (media.m3u8 + parts, fMP4)
  RTP    ─┤                                          ├─▶  DASH     (manifest.mpd, fMP4)
  TS/UDP ─┤                                          ├─▶  LL-DASH  (manifest-ll.mpd, fMP4)
  TS/HTTP─┼─▶  ingest  ─▶  transmux (depay/segment) ──┼─▶  Smooth   (Manifest, fMP4)
  SRT    ─┤         one route = one ingest,           ├─▶  TS-HLS   (media.m3u8, classic .ts)
  HLS-pull┤         one container, N outputs          ├─▶  catch-up (catchup.m3u8, DVR archive)
  DASH-pull┤                                          ├─▶  SRT / RTMP / RTSP push
  Smooth  ─┤                                          └─▶  WHEP     (feature whep)
  RTMP   ─┤
  WHIP   ─┤  (feature whip)
  file   ─┘
```

## What it does / what it does not

**Does:** run many independent routes (one ingest, its served outputs) in one process, so a single instance can serve dozens of unrelated cameras or feeds. Every route is supervised (capped exponential-backoff reconnect), shares one optional output credential across all routes (Basic, Digest, Bearer, reverse-proxy Forwarded, or signed URLs), and can persist finished segments to disk for catch-up and VOD. Ingest once, many outputs: LL-HLS, DASH, LL-DASH and Smooth read the exact same segmented CMAF, with no per-output re-mux. A runtime admin API adds, removes and lists routes and reloads the config without dropping other routes' viewers. Third-party crates can add an input, output or output-auth scheme through a plugin registry without editing this crate.

**Signals:** HDR10, HLG, HDR10+ and Dolby Vision on HEVC routes (init-segment `colr`/`mdcv`/`clli`/`dvcC`/`dvvC` boxes and multivariant `VIDEO-RANGE`/`SUPPLEMENTAL-CODECS`), WebVTT subtitle renditions from DVB teletext pages, and a monotonic DTS on RTSP/RTP/WHIP video with B-frames.

**Does not:** transcode (samples are opaque and pass through), do per-viewer sessions, server-side ad insertion, manifest rewrites or trick-play, serve both fMP4 and classic TS from one route (the `Trunk` has one segment ring per program: `ts_hls` is mutually exclusive with `llhls`, `dash`, `ll_dash` and `smooth`, and `Config::validate` rejects the mix; run two routes if both are needed), or implement adaptive-bitrate ladders (one route is one rendition). It is not a CDN: put one in front for scale. Every HTTP listener serves HTTP/1.1 and HTTP/2 (RFC 9113) on the same port, including h2c prior-knowledge connections.

## Security defaults

- `Config::allow_open_ingest` is `false`: `Config::validate` refuses an ingest listener that admits a publisher with no authentication (an RTMP route without `stream_key`, a WHIP route, a listener-mode SRT route without `passphrase`) on a non-loopback address unless the config sets `"allow_open_ingest": true`. Loopback listeners, RTMP routes with a `stream_key`, SRT routes with a `passphrase` and caller-mode SRT are unaffected.
- Pull credentials are origin-scoped: HLS, DASH and Smooth pull and TS-over-HTTP credentials are bound to the (scheme, host, port) of the configured source URL; a request to any other origin (an absolute URL on another host, a redirect target) goes without `Authorization`, and a Digest challenge from a redirect target is not answered.
- The admin API is opt-in, binds a listener that must differ from the media listener, and requires its own auth (see below).
- ICE credentials, WHIP/WHEP session ids, `ETag` tokens and RTP SSRCs come from the OS CSPRNG; `Debug` never prints a secret.
- The per-client request share is opt-in: `max_concurrent_requests_per_ip` (IPv6 peers keyed by their /64) is absent by default so existing configurations start unchanged. Set it when viewers reach the origin directly, or one address can hold the whole `max_concurrent_requests` pool; leave it unset behind a CDN or proxy, where every viewer shares the proxy's address.
- One peer holds at most 64 connections of the 1024 the listener accepts, where an IPv6 peer is its /64 and an IPv4 client of a dual-stack (`[::]`) listener is its IPv4 address.
- A client that stops taking its response loses its connection after `idle_write_timeout_secs` (30 s), which frees the connection slot and every request permit on it. The rule counts bytes at the socket while the origin has bytes to write, up to the last byte of the last response, on HTTP/1.1 and HTTP/2.
  - A steady reader gets the whole of any segment, however long that takes. The bound on one that reads a byte at a time is a minimum rate: `MIN_WRITE_BYTES_PER_SEC` (1 KiB/s) averaged over each timeout, 30 KiB in 30 s. A client whose receive buffer is full reports progress in larger steps, on Linux up to about 400 kB with nothing in between, during which it looks like one that reads nothing. With the default timeout a reader of a long segment at 20 kB/s was measured to keep going on Linux and macOS (longest silence 20 s), and one at 10 kB/s can be cut on Linux (up to 39 s). Raise the timeout for slower links.
  - On HTTP/2 each stream must also take 16 KiB in each timeout, so a stream whose flow-control window stays shut ends its connection while other streams are served.
  - The rule does not run while there is nothing to write. An idle HTTP/1.1 connection, and one whose whole response fits the kernel's buffer, ends at the 10 s request-header deadline; an idle HTTP/2 connection ends `h2_idle_timeout_secs` (60 s) after its last stream, or one write-stall deadline later if the client does not answer the shutdown; a blocking reload and a segment in progress are bounded by `blocking_wait_timeout_secs`.

## Standards supported

CMAF output is the segments `transmux` writes: accepted by Apple's `mediastreamvalidator` and read back by GPAC, Bento4 and FFmpeg, with constraints from DASH-IF IOP v4.3 and CTA-5001-E. ISO/IEC 23000-19 is not held beyond partial previews and no clause of it is claimed.

| Standard | Edition | Scope here | Status | Notes |
|---|---|---|---|---|
| IETF HLS 2nd edition `draft-pantos-hls-rfc8216bis` | `-22`, 1 May 2026 (vendored) | LL-HLS output: parts, preload hint, blocking reload (§6.2.5.2), server control; HLS pull input (incl. `METHOD=AES-128` segment decryption; other methods fail with a typed error) | Partial | Playlist Delta Updates (`_HLS_skip=YES`, proved by `origin_hls_skip::hls_skip_yes_returns_ext_x_skip`) and `EXT-X-RENDITION-REPORT` for the split-audio and I-frame playlists (`split_audio::split_audio_each_playlist_carries_rendition_reports`, `origin_iframe::iframe_rendition_report_uses_configured_playlist_name`) are served; see `hls-runtime` |
| IETF RFC 8216 HLS | RFC 8216 (vendored) | Classic TS-segment HLS output (`ts_hls`), catch-up playlists | Full for the served shape | |
| ISO/IEC 23009-1 MPEG-DASH, ETSI TS 103 285 | ISO/IEC 23009-1:2026 not vendored (edition unverified); TS 103 285 v1.4.1 vendored | `dash` and `ll_dash` output (live MPD, `availabilityStartTime`, `SegmentTemplate`), DASH pull incl. `SegmentTimeline` | Partial | Chunked-transfer LL-DASH |
| Microsoft MS-SSTR Smooth Streaming | Vendored | Smooth output and pull | Partial | H.264 and AAC only |
| IETF RFC 2326 RTSP 1.0 | RFC 2326 (vendored) | RTSP pull (`rtsp`, `rtsps://`) and RTSP push (ANNOUNCE/RECORD; `rtsp`, `rtsps://`) | Partial | Via `rtsp-runtime` |
| Adobe RTMP 1.0 | Vendored | RTMP publish ingest and RTMP push | Partial | Publish only; via `rtmp-runtime` |
| SRT, `draft-sharabayko-srt-01` | -01 (vendored) | SRT caller and listener ingest, SRT push | Partial | Encryption with a passphrase, AES-128/192/256 (§6); no rendezvous, no bonding |
| IETF RFC 9725 WHIP, `draft-ietf-wish-whep` | RFC 9725; WHEP draft -04 | Feature `whip` ingest (H.264 only), feature `whep` egress, session resources, Trickle ICE, ICE restart | Partial | RFC 8445/5764/3711 via `webrtc-runtime` |
| DASH-IF Live Media Ingest 1.3 (Interface-1, CMAF ingest) | 1 Sep 2026 (transcribed) | `dashif_ingest` push input: HTTP/1.1 POST/PUT of MPD, CMAF headers and segments/chunks (incl. HTTP chunked, gzip request bodies, Basic/Digest/Bearer auth), §5.3 status codes | Partial | Receiver (`dashif_ingest`) and sender (`dashif_cmaf_push` output); no TLS on the listener (terminate at a proxy), no redundant-source failover; see [DASH-IF ingest](#dash-if-live-media-ingest) |
| DASH-IF Live Media Ingest 1.3 (Interface-2, DASH and HLS ingest) | 1 Sep 2026 (transcribed) | `dashif_interface2` input: PUT/POST/DELETE of manifests and media objects held and served back as received, Table 6 extensions and media types, §5.3 status codes, §7.3.4 order report; `dashif_push` output: the route's fMP4 segments uploaded as an HLS presentation in the §7.3.4 order with the §7.1.3 retry rules | Partial | No TLS on the listener; see [Interface-2](#dash-if-interface-2) |
| IETF RFC 3550 RTP, RFC 6184 | As numbered | Raw RTP/UDP ingest with SDP, low-delay H.264 and one-AAC-AU-per-packet depayload, in-order only | Partial | |
| ISO/IEC 13818-1 MPEG-2 TS | 08/2023 (vendored) | TS over UDP, HTTP and SRT; TS output via `ts_hls` and push | Full for carriable codecs | |
| IETF RFC 7617 / 7616 / 6750 / 7235 | Not vendored, unverified here | Pull-side client auth and output-side verify, via `broadcast-auth` | Full | Digest is MD5 `qop=auth` only |

## Checked against outside implementations

These routes are exercised against tools that share no code with this workspace, and each test skips loudly when its tool is missing (a hard failure under `tools/run-oracles.sh`):

- `rtp` input: ffmpeg's RTP muxer (video and AAC, with its own SDP) served as TS-HLS and read back by ffprobe (`rtp_ffmpeg_route`).
- `whip` input: ffmpeg's `whip` muxer (FFmpeg 7.1 or later) over ICE and DTLS-SRTP (`whip_ffmpeg`), and a headless browser where Playwright is installed (`whip_ingest`). The browser tests (`whip_ingest`, `whep_egress`, `lldash_dashjs`, and `dash_av_dashjs` with dash.js and Shaka Player) run in the CI job `browser tests`; see `docs/README.md`, "CI browser tests".
- `whep` output: mediamtx's WHEP source over ICE and DTLS-SRTP (`whep_mediamtx`), and a headless browser (`whep_egress`). `webrtc-runtime`'s WHIP client and WHEP player are checked against mediamtx as the server (`webrtc_client_mediamtx`).
- `rtsp-runtime`'s server session: ffmpeg and mediamtx as RTSP clients (`rtsp_server_ffmpeg`); `rtsp_push` against mediamtx as the server (`push_rtsp`).
- `srt` input and `srt_push` with encryption: libsrt's `srt-live-transmit` as the caller and as the listener, on a lossy link, with key refresh, a reconnect and a wrong passphrase (`srt_encryption`).

## Inputs x outputs

Every input feeds one `Trunk` per program; every output reads from it, so any input can feed any allowed output set. Limits come from the input's container and codec support, and from the output.

| Input (`type`) | `llhls` / `dash` / `ll_dash` | `smooth` | `ts_hls` | `catchup` | `srt_push` / `rtsp_push` | `rtmp_push` | `whep` |
|---|---|---|---|---|---|---|---|
| `rtsp`, `rtp` | yes | AVC + AAC | yes | with DVR | TS-carriable codecs | AVC + AAC | H.264 |
| `ts_udp`, `ts_http`, `srt` | yes | AVC + AAC | yes | with DVR | TS-carriable codecs | AVC + AAC | H.264 |
| `hls_pull`, `dash_pull`, `smooth_pull` | yes | AVC + AAC | yes | with DVR | TS-carriable codecs | AVC + AAC | H.264 |
| `rtmp` (FLV, AVC + AAC only) | yes | yes | yes | with DVR | yes | yes | H.264 |
| `file` | yes | AVC + AAC | yes | with DVR | TS-carriable codecs | AVC + AAC | H.264 |
| `dashif_ingest` | yes | AVC + AAC | yes | with DVR | TS-carriable codecs | AVC + AAC | H.264 |
| `dashif_interface2` | no outputs: objects are served as received | | | | | | |
| `whip` (H.264 only) | yes | video only | yes | with DVR | yes | video only | H.264 |
| `custom` | per factory | per factory | per factory | with DVR | per factory | per factory | per factory |

`ts_hls` cannot share a route with the fMP4 outputs in the first column or with `smooth`. `dashif_push` takes any fMP4 route. `catchup` needs `dvr.enabled: true`. The TS-carriable codec set is that of `transmux::TsMuxStage`; the full input and output reference tables follow below.

## Configuration examples

A route is an input plus an optional output list (default `["llhls"]`):

```json
{
  "bind": "0.0.0.0:8080",
  "output_auth": { "scheme": "bearer", "token": "viewer-secret" },
  "routes": [
    { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" }, "outputs": ["llhls", "dash"] },
    { "name": "ingest", "input": { "type": "rtmp", "listen": "0.0.0.0:1935", "app": "live", "stream_key": "s3cret" },
      "outputs": ["llhls", { "srt_push": { "url": "srt://relay.example:9000" } }] },
    { "name": "slate", "input": { "type": "file", "path": "slate.ts" }, "outputs": ["ts_hls"] }
  ]
}
```

Ready-made configs are under `examples/` on GitHub: a 40-camera fleet, a reverse-proxy `forwarded` setup, many outputs from one ingest, a looping file slate, and `broadcast-origin.json` (eight sources over seven transports, three delivery protocols, signed-URL egress and the admin API, explained in `broadcast-origin.md`).

## Features

| Feature | Default | Description |
|---|---|---|
| `tls` | yes | `rtsps://` sources, `rtsps://` and `rtmps://` push targets (rustls through `rtsp-runtime`). |
| `whip` | no | WHIP ingest over HTTP plus ICE and DTLS-SRTP through `webrtc-runtime`'s `media` feature (pulls the ICE/DTLS dependency tree). |
| `whep` | no | WHEP viewer egress (implies `webrtc-runtime/media`, `rtp-packet`). Independent of `whip`. |

The crate is `std` only.

## Quick start

Load, validate and inspect a config in code (the repository's own example config):

```rust
use multimux::config::{Config, InputSpec};

let config = Config::from_json_file(std::path::Path::new("examples/multi-output.json")).unwrap();
config.validate().unwrap();
assert!(!config.routes.is_empty());
assert!(matches!(config.routes[0].input, InputSpec::Rtsp { .. }));

// Running it: `multimux::Server::new(multimux::ServeRequest::new(config)).serve().await`
// (tokio), or `ServeRequest::from_json_file("routes.json")?` so
// `POST /admin/reload` works.
```

An open ingest listener on a public address is refused unless you opt in:

```rust
use multimux::config::Config;

let json = r#"{ "bind": "0.0.0.0:8080",
  "routes": [ { "name": "in", "input": { "type": "rtmp", "listen": "0.0.0.0:1935" } } ] }"#;
let config: Config = serde_json::from_str(json).unwrap();
assert!(config.validate().is_err(), "unauthenticated non-loopback RTMP needs allow_open_ingest");
```

From the shell (the `multimux` binary from `multimux-cli`):

```bash
multimux --rtsp rtsp://cam.local/stream --name cam1     # one camera
curl http://0.0.0.0:8080/cam1/master.m3u8
multimux --config routes.json                           # many routes
```

Runnable library examples: `serve_rtsp` and `custom_scheme` (`cargo run -p multimux --example <name>`).

## WebRTC peers the DTLS library cannot verify

A WHIP publisher or WHEP viewer whose DTLS certificate key is on a curve
`rtc-dtls` cannot verify (P-224, which a GnuTLS-built ffmpeg offers) is
refused by name: the log carries the curve, the session ends, and
`multimux_webrtc_dtls_refused_total` counts it, labelled `protocol`
(`whip` or `whep`), `reason` (`unsupported_certificate_curve`) and `curve`.
Use an OpenSSL-built peer.

## Damage reports

Why a source does not deliver (a refused login, a wrong path, no answer) is
`source_error` in the admin route status, in the log, and counted as
`multimux_source_failures_total{route,cause}`.

Every input's reports are counted as `multimux_source_damage_total`, labelled
`route`, `source` (the input kind, e.g. `hls_pull`, `rtmp`), `kind` and
`severity`. The log is rate limited: the first report of each kind on a route
is logged at once, the rest of each `damage_log_interval_secs` (10 s by
default) as one line with the number of each kind, and what is left when the
pull ends as a last line; nothing is logged for an interval without reports. A route's `damage_policy` decides what a
report means: the default counts it and keeps ingesting, and `{"degraded":
"fail"}` ends that input's run, which the supervisor restarts like any other
input failure — the origin and its other routes carry on. The policy acts on the `hls_pull` and `smooth_pull` inputs; every other input (`whip` among them) counts and logs its reports, and a strict policy never ends one of them. WHIP packet loss is a degraded `media_unit_dropped` report like an RTSP one. A `dashif_push` output logs the segments it lost before upload the same way (first one at once, then a summary).

## Push output status

Every push output (`srt_push`, `rtmp_push`, `rtsp_push`, `udp_push`,
`dashif_cmaf_push`, `dashif_push`) shows while it runs, not when it ends. The
series are labelled `route`, `kind` (the output type) and `output` (the
output's position in the route's `outputs`, from 0), so their number is set by
the configuration and no label holds a URL, host, path or key.

| Metric | Type | Extra label | Meaning |
|---|---|---|---|
| `multimux_push_output_state` | gauge | `state` | `1` for the state the output is in, `0` for the other four: `connecting` (not connected yet), `live`, `backing_off` (the target could not be reached or was lost; the next attempt waits or is in flight), `refused` (the target answered and refused: credentials, tracks, setup), `given_up` (the reconnect policy's attempts are used up) |
| `multimux_push_output_units_sent_total` | counter | | samples delivered (for the DASH-IF pushes, the media objects uploaded: segments, and a CMAF track's header) |
| `multimux_push_output_units_dropped_total` | counter | | samples dropped while disconnected, or segments given up or lost before upload |
| `multimux_push_output_bytes_sent_total` | counter | | payload bytes delivered (for the DASH-IF pushes, the bodies of accepted requests) |
| `multimux_push_output_reconnects_total` | counter | | connections made again after the first (for the DASH-IF pushes, recoveries after a failure or refusal) |

A removed or replaced output leaves its series at `0` in every `state`, as every
other multimux gauge does (the metrics facade cannot remove a series); a
replacement output of the same position takes the series over.

`GET /admin/routes` and `GET /admin/routes/{name}` carry the same per output as
`push_outputs`: `output`, `kind`, `state`, `units_sent`, `units_dropped`,
`bytes_sent`, `reconnects` and `last_error`, the last error's text with the
destination's secrets removed. `/readyz` stays about live serving: a push
output that is down does not make a route not ready.

## Reference

## Inputs

Each route names one ingest transport (`InputSpec`):

| `type` | Transport | Notes |
| --- | --- | --- |
| `rtsp` | RTSP pull (DESCRIBE/SETUP/PLAY, interleaved TCP), via `rtsp-runtime` | optional `auth`; for `rtsps://`, optional `ca_certificate_pem_file` and `client_certificate` |
| `rtp` | Raw RTP over UDP (uni/multicast) | needs an out-of-band SDP (inline or `@path`) for codec/fmtp |
| `ts_udp` | MPEG-2 TS over UDP (uni/multicast) | track set comes from the in-band PMT — no SDP needed |
| `ts_http` | MPEG-2 TS over a streaming HTTP GET (chunked/progressive) | optional `auth` |
| `hls_pull` | Pull a remote (LL-)HLS Media Playlist, via `hls-runtime`'s client | optional `auth` |
| `srt` | MPEG-2 TS over SRT, caller (dial out) or listener (bind + accept), via `srt-runtime` | track set from the in-band PMT; optional `passphrase` and `pbkeylen`, see [SRT encryption](#srt-encryption) |
| `dash_pull` | Pull a remote DASH MPD and its segments (every Period; static and dynamic MPDs), via `dash-runtime`'s client | optional `auth`; `allow_cross_origin` (default `false`) |
| `smooth_pull` | Pull a remote Smooth Streaming manifest and its fragments | optional `auth` |
| `rtmp` | **Push** ingest: binds a listen port and accepts RTMP publishers (FLV), via `rtmp-runtime` | `app`/`stream_key` filters; concurrent publishers |
| `file` | A local media file on disk, identified from a bounded prefix with `container-probe` and demuxed by the matching `transmux` demuxer | `loop` (default `true`); paced to wall clock, including across the loop point. TS, FLV, MP4, PS and Matroska/WebM stream from disk in bounded memory, whatever their size (#4057) |
| `dashif_ingest` | **Push** ingest: binds a `listen` address and accepts DASH-IF Live Media Ingest (Interface-1, CMAF) POST/PUT from an encoder/packager | optional `auth`, `publishing_point`, `max_object_bytes`, `body_timeout_secs` — see [DASH-IF ingest](#dash-if-live-media-ingest) |
| `whip` | **Push** ingest: binds a `listen` address and accepts WHIP (RFC 9725) publishers; H.264 video only (feature `whip`, ICE + DTLS-SRTP via `webrtc-runtime`) | see [WHIP / WHEP](#whip--whep-session-resources) |

`rtsp` accepts `rtsps://` for RTSP over TLS. The server's certificate and name
are always verified, against the operating system's trust store unless
`ca_certificate_pem_file` names a PEM file of the CA certificates to trust for
that server instead (a private CA, or the server's own self-signed
certificate). `client_certificate` is presented to a server that asks for one.
An `rtsp_push` output takes the same two keys, and so does an `rtmp_push` output
to an `rtmps://` server:

```json
{ "name": "cam", "input": {
    "type": "rtsp", "url": "rtsps://cam.example/stream",
    "ca_certificate_pem_file": "/etc/multimux/ca.pem",
    "client_certificate": { "certificate_pem_file": "/etc/multimux/client.pem",
                            "private_key_pem_file": "/etc/multimux/client.key" } } }
```

The files are read when the configuration is checked, where one that cannot be
used is an error, and again for each connection, so a renewed certificate is
taken up at the next one. They are confined by `admin.allowed_roots`, and the
keys are refused on an `rtsp://` or `rtmp://` URL.

#### SRT encryption

`passphrase` (10 to 79 bytes) on an `srt` input, listener or caller, or on an
`srt_push` output encrypts the link; the other end needs the same one.
`pbkeylen` is the AES key length in bytes: 16 (the default, as in libsrt), 24
or 32. The caller chooses the key of a connection, so a listener proposes its
`pbkeylen` and takes the length the caller comes with.

```json
{ "name": "contribution",
  "input": { "type": "srt", "listen": "0.0.0.0:9000",
             "passphrase": "at least ten bytes", "pbkeylen": 32 },
  "outputs": ["llhls", { "srt_push": { "url": "srt://relay.example:9000",
                                       "passphrase": "another passphrase" } }] }
```

There is no fallback in either direction. With a passphrase, a listener refuses
a caller that does not encrypt or has another passphrase, and a caller or push
sends no media to such a listener and takes none from it; without one, a peer
that encrypts is refused. A listener logs who it refused and why, the first at
once and then one line every 10 seconds. A refused caller or push logs the
peer's answer: `REJ_BADSECRET` is another passphrase, `REJ_UNSECURE` is a
passphrase on one side only. For a push the admin API shows it too, in
`push_outputs[].last_error`. Keys are refreshed during a connection by the
sender, and a peer's refresh is followed.

The passphrase is not read from a URL, where one is refused, and does not appear
in the log, in an error, in the metrics or in an answer of the admin API, which
shows `***`.

The push (listener-mode) inputs
are `rtmp`, `whip` and `dashif_ingest`; each binds and accepts, and one stalled
publisher does not block another. SRT can be either caller or listener.

`rtsp`/`ts_http`/`hls_pull`/`dash_pull`/`smooth_pull` each accept an optional `auth` — either
`{ "username": "...", "password": "..." }` (answered as Basic or Digest,
whichever the upstream's own challenge asks for) or `{ "bearer_token":
"..." }` (RFC 6750; the only way to supply a bearer token, since it has no
URL-userinfo form). A username/password may instead ride the route's own
URL userinfo (`rtsp://user:pass@host/...`); an explicit `auth` always wins
over that.

`dash_pull` refuses, by default, any URL its MPD names that leaves the MPD's own
origin: cross-origin redirects of the HTTP client (a change of scheme, host or
port), and MPD-derived URLs on another origin (`BaseURL`, segment URLs, a
`<Location>` redirect, `UTCTiming`, and the MPD's `final_url` after a
redirect). This is a server-side request forgery guard: a hostile or compromised
remote manifest could otherwise make the origin fetch an internal address such
as a cloud metadata endpoint. Refused representations are dropped; if none
remain the attempt ends. An MPD served from one host whose segments live on a
CDN host needs `"allow_cross_origin": true` on the route:

```json
{ "name": "cdn", "input": { "type": "dash_pull",
  "url": "https://origin.example/manifest.mpd", "allow_cross_origin": true },
  "outputs": ["llhls"] }
```

`hls_pull`, `ts_http` and `smooth_pull` have no such flag and follow redirects
as before. A live MPD takes its clock from `UTCTiming`, else the host's UTC
clock, else the response `Date`.

Codecs: H.264 video + AAC audio (whatever `transmux`'s depayload/demux
supports — any missing codec/transport capability is a library gap fixed
upstream, in `transmux` or `rtsp-runtime`, never in this crate).


## Outputs

Each route selects which delivery protocol(s) to serve its ingested media
as (`outputs`, defaulting to `["llhls"]` — every pre-existing config is
unaffected):

| `outputs` token | Served as | Manifest |
| --- | --- | --- |
| `"llhls"` | Low-Latency HLS (RFC 8216bis), fMP4/CMAF | `master.m3u8` + `media.m3u8` (or the configured `playlist_name`) + `iframe.m3u8` |
| `"dash"` | MPEG-DASH, `$Number$`-addressed, fMP4/CMAF | `manifest.mpd` |
| `"ll_dash"` | Low-latency DASH, true chunked-transfer CMAF (whole-segment `$Number$`, served over HTTP chunked transfer while in progress) | `manifest-ll.mpd` |
| `"smooth"` | Microsoft Smooth Streaming (MS-SSTR), fMP4/CMAF | `Manifest` |
| `"ts_hls"` | Classic HLS, whole MPEG-2 TS media segments (RFC 8216 §3, no `#EXT-X-MAP`, no low-latency parts) | `master.m3u8` + `media.m3u8` (or the configured `playlist_name`) |
| `"catchup"` | Catch-up / time-shift / VOD-from-live over the route's DVR archive (requires `dvr.enabled: true` — see [Catch-up / VOD-from-live](#catch-up--vod-from-live)) | `catchup.m3u8` + `vod/p{N}.m3u8` |
| `"srt_push"` | Push re-egress: relay ingested media to a downstream SRT listener, via `srt-runtime`; optional `passphrase` and `pbkeylen`, see [SRT encryption](#srt-encryption) | `url` required |
| `"rtmp_push"` | Push re-egress: relay to a downstream RTMP server (FLV), via `rtmp-runtime`; `rtmps://` runs over TLS (default port 443) with the certificate verified against the OS trust store or `ca_certificate_pem_file`, presents `client_certificate` if set, and never falls back to plain TCP | `url` required |
| `"rtsp_push"` | Push re-egress: relay to a downstream RTSP server (ANNOUNCE/RECORD), via `rtsp-runtime`; `rtsps://` runs over TLS (default port 322) with the certificate verified against the OS trust store or `ca_certificate_pem_file`, presents `client_certificate` if set, and never falls back to plain TCP; PCR-paced (`pacer` keys optional) | `url` required |
| `"udp_push"` | Push re-egress: relay MPEG-2 TS to `udp://host:port` (raw TS, `datagram_packets` 1-7, default 7) or `rtp://host:port` (RFC 2250 RTP, PT 33, 90 kHz; RTCP sender reports go to `port + 1`, RFC 3550 §11, no RTCP-mux, so port 65535 is refused and an odd port is accepted though §11 recommends an even one; raw `udp://` on port 65535 needs no RTCP port); PCR-paced, flush bounded per write by `PUSH_FLUSH_TIMEOUT`; `send_ttl` (1-255, multicast TTL/hops only), `send_interface` (IPv4 address for a v4 destination, interface index for a v6 one), `datagram_packets` and `pacer` keys optional | `url` required |
| `"whep"` | WHEP (draft-ietf-wish-whep) viewer egress on its own `listen` address (feature `whep`); an address that cannot be bound is tried again (`reconnect_*` keys) and reported in `output_error`, `multimux_whep_listening` and `/readyz` | see [WHIP / WHEP](#whip--whep-session-resources) |

`"llhls"`/`"dash"`/`"ll_dash"`/`"smooth"` all read the exact same segmented CMAF —
ingest-once, many-outputs, no per-output re-mux — so a route can enable more
than one of them together (e.g. `["llhls", "dash"]`), and different routes
may enable different sets.

**`ts_hls` cut rule and codecs.** `ts_hls` segments start on an IDR picture by default (Apple HLS Authoring Spec 7.4); set the route option `"ts_hls_cut": "any_rap"` (default `"idr_only"`) to also cut on open-GOP random-access points. A stream with no IDR picture at all (open-GOP H.264) does not stall under `idr_only`: after the `ts_hls_idr_fallback` bound (`"auto"`: 3 target durations, at least 6 s; `{"targets": N}`; `"never"` waits forever) the route falls back to non-IDR random-access points and reports `ts_hls_idr` in the admin route status and `multimux_ts_hls_non_idr_total` in `/metrics`. HEVC is refused on `ts_hls` per Apple HLS Authoring Spec 1.5 (`private/specs-verified/hls/apple/hls-authoring-spec.md`, section 1.5): HEVC video must be fMP4, so use LL-HLS or CMAF HLS. AV1 is refused too (no MPEG-TS segment format). Such a program fails the output, reported as `output_error` in the admin route status.

**`"ts_hls"` is mutually exclusive with the four fMP4-based outputs on the
same route** — `Config::validate()` rejects, at config-load time, a route
that names both `"ts_hls"` and any of `"llhls"`/`"dash"`/`"ll_dash"`/`"smooth"`.
Container (fMP4 vs. classic MPEG-TS) is a **per-route**, not per-output,
property: the ingest pipeline's `Trunk` has exactly one segment ring per
program, so a program's samples are segmented into fMP4 *or* TS, never both,
without a second ring — a legitimate future want, tracked separately, not
something this release does. If both containers are genuinely needed for one
source today, run two routes against it, one per container.


## Served endpoints

One route ("stream") is served per configured `name`, under `/{stream}/...`:

| Endpoint | Description |
| --- | --- |
| `GET /{stream}/master.m3u8` | Master playlist (if `llhls` or `ts_hls` is enabled). |
| `GET /{stream}/media.m3u8[?_HLS_msn=&_HLS_part=]` | Media playlist (or the configured `playlist_name`) — fMP4/CMAF with LL-HLS parts under `llhls`, whole `.ts` segments with no `#EXT-X-MAP` under `ts_hls`. Blocking Playlist Reload (RFC 8216bis §6.2.5.2) via `_HLS_msn`/`_HLS_part` applies to `llhls`; harmless no-ops (render immediately) under `ts_hls`, which has no low-latency parts to block on. |
| `GET /{stream}/iframe.m3u8[?_HLS_msn=]` | I-frame (trick-play) playlist — LL-HLS only (`llhls`); `404` on `ts_hls` and audio-only origins. Blocking reload via `_HLS_msn` only; `_HLS_part` is rejected with `400`. |
| `GET /{stream}/manifest.mpd` | DASH manifest (if `dash` is enabled). |
| `GET /{stream}/manifest-ll.mpd` | Low-latency DASH manifest (if `ll_dash` is enabled). |
| `GET /{stream}/Manifest` | Smooth Streaming client Manifest XML (if `smooth` is enabled). |
| `GET /{stream}/QualityLevels({bitrate})/Fragments({type}={start time})` | Smooth fragment — the same fMP4 segment bytes as the shared resource route, addressed by Smooth time (if `smooth` is enabled). |
| `GET /{stream}/init-{track}.mp4`, `GET /{stream}/init-{track}-{instance}-{generation}.mp4` | fMP4 init segment (`moov`) — shared across every fMP4-based output (`llhls`/`dash`/`ll_dash`). The bare name is the *current* init (revalidated, `no-cache`); the LL-HLS playlist names the **instance-named** one (the origin's instance token differs for every origin built, across reconnects and restarts), which never changes bytes (`immutable`) — a codec change gets a new generation and an `EXT-X-DISCONTINUITY`. Not served under `ts_hls`: a classic `.ts` segment carries its own PAT/PMT and needs no init segment. |
| `GET /{stream}/seg-{track}-{instance}-{msn}.m4s` (playlist form, `immutable`), `seg-{track}-{msn}.m4s` (DASH/Smooth templates, `max-age=10`) | A full fMP4 media segment: served whole (`Content-Length`) once closed, or streamed over **HTTP chunked transfer-encoding** while still in progress (issue #721 — `ll_dash`'s low-latency delivery). |
| `GET /{stream}/seg-{track}-{seq}.ts` | A full whole-packet MPEG-2 TS media segment (`ts_hls` only) — self-contained (its own PAT + PMT, exactly one program per RFC 8216bis §3.1.1), served whole once closed. |
| `GET /{stream}/part-{track}-{seq}.{part}.m4s` | An LL-HLS partial segment of the in-progress segment (also how `ll_dash`'s chunked-transfer path internally sources the bytes it streams — never addressed directly by the LL-DASH MPD itself). Not applicable under `ts_hls`, which never produces parts. |
| `GET /healthz` | Liveness — always `200`. Never gated by `output_auth`. |
| `GET /readyz` | Readiness — `200` once at least one route is live, `503` otherwise. Never gated by `output_auth`. |
| `GET /metrics` | Prometheus metrics. Gated by `output_auth` when it is configured, and counted against the ordinary concurrency limit. |

An unknown stream name, or a filename `multimux` doesn't recognize, returns
`404`.


## DASH-IF Live Media Ingest

`dashif_ingest` turns multimux into the *receiving entity* of the DASH-IF Live Media Ingest protocol (Interface-1, CMAF): an encoder or packager POSTs (or PUTs) the presentation's MPD, one CMAF header per track, then CMAF segments or chunks, and every output on the route serves it like any other input.

```json
{
  "routes": [{
    "name": "cam",
    "input": {
      "type": "dashif_ingest",
      "listen": "0.0.0.0:8081",
      "publishing_point": "/ingest",
      "auth": { "scheme": "basic", "username": "encoder", "password": "..." },
      "max_object_bytes": 67108864,
      "body_timeout_secs": 30
    },
    "outputs": ["llhls"]
  }]
}
```

What an ingest source sends, and what it gets back (DASH-IF 1.3 §5.3):

| Object | Recognised by | Answer |
|---|---|---|
| probe | empty body (§6.2.1) | `200` |
| manifest | `.mpd` / `.m3u8` (HLS is accepted and ignored; a re-sent MPD with the same tracks is ignored) | `200`, or `400` when it breaks §6.2.16 (multiple Periods, a `BaseURL`, templates that differ between AdaptationSets, ...) |
| CMAF header | the MPD's `SegmentTemplate@initialization` | `200`; an identical repeat is a no-op, a *changed* header is `400` while the source runs, see **Restart** |
| segment / chunk | the MPD's `SegmentTemplate@media` (`$Number$` or `$Time$`) | `200`; `412` without a header yet; a re-POST of the same number is accepted and publishes nothing twice |

- **Order**: the MPD first, then a header for **every** track (§6.2.2), then segments. The program is announced once all headers are in; segments that arrive earlier are held (bounded, then `500`).
- **Restart** (#5224): an encoder that starts again with other settings replaces the old session with its first segment: a discontinuity, a new init segment and the new track set in the master playlist and MPD, while old segments stay served and catch-up recording goes on. The specification has no signal for this and redundant sources use the same URLs, so the running source comes first:
  - The old source must have been silent for three of its segments, at least 10 s and at most 30 s, with no upload open. An encoder that starts again sooner has the answer to its changed header, or to a header its new MPD adds, held until then; tracks whose header did not change play meanwhile.
  - Post every track's header again (§6.2 item 19) and wait for the answers: after a quick restart a segment sent before them gets the header refused. A header offered while the running source sends is `400`, as before; try it again.
  - A source that stalls and then goes on where it stopped keeps its stream, whatever another one posted meanwhile. A second sender, a repeated MPD, a header with only another time stamp and an MPD whose URLs clash with the running ones change nothing.
  - An open upload on which nothing arrives for 30 s no longer speaks for the old source. It is dropped when a new session starts and is left alone otherwise.
  - Not detected: a track set that changes without a new MPD. A redundant pair must stop together to change its settings.
- **Low latency**: send a segment with `Transfer-Encoding: chunked` and every complete CMAF chunk (`moof`+`mdat`) is published — and served as an LL-HLS part — *while the request is still open*. A second concurrent segment for the same track is `409`; a stalled body is `408`, an oversized one `400`, with a log line that says so (chunks already published stay published).
- **Auth** (`auth`): Basic, Digest, Bearer or any `OutputAuthSpec`; every request is authenticated before it is read. A challenge is `401` + `WWW-Authenticate` (RFC 9110), not the `403` §5.3.4 names. A non-loopback listener with no `auth` is refused unless `allow_open_ingest` is set.
- **gzip**: request bodies with `Content-Encoding: gzip` are decompressed; the size cap applies to the decompressed bytes.
- One bad request never affects the route: each error is answered to its own sender only.
- **Sending** (`dashif_cmaf_push`, #4882): the route's tracks, one CMAF track each, go to an Interface-1 receiver: a CMAF header first (§6.2 item 1), by default `Streams(<id>.<ext>)` naming with no manifest (§6.2 items 2 and 9), or with `"naming": "manifest"` a §6.2 item 16 manifest whose one `<track>/init.mp4` and `<track>/<number>.m4s` template pair is identical for every track (items 16b-c), each track's header before its segments, one segment per body numbered from its `tfdt` on the Unix epoch (item 16e). Video tracks start on a key frame; lost video up to 10 s is filled with the last picture, labelled `slat` (item 18), any other loss is a jump in `tfdt` with the `mfhd` sequence going on (items 10-11); audio is cut where the video is (§6.9); the last segment of a stopping output is labelled `lmsg` (item 19). `prft` boxes (item 21) and `btrt` (item 12) are not written. The strict Interface-1 receiver refuses a manifest whose templates differ in any character, including the CMAF file extension alone (§6.2 items 16b-c). livesim2 `cmaf-ingest-receiver` v1.15.3 reads the media type from a `.cmf?` extension and therefore does not accept the one-template manifest form with video and audio together; it takes the default `Streams()` naming. Checked against this crate's `dashif_ingest` (manifest mode) and, in CI, livesim2's `cmaf-ingest-receiver` (pinned v1.15.3, default naming, its log read for errors, what it stored decoded by FFmpeg).
- **Not covered**: TLS (terminate at a reverse proxy), redundant ingest sources (§6.8/6.9), SCTE-35 splice conditioning checks (§6.7). The design and increment plan are in [`docs/dashif-ingest/DESIGN.md`](../docs/dashif-ingest/DESIGN.md). Interface-2 is [below](#dash-if-interface-2).

### DASH-IF Interface-2

`dashif_interface2` makes multimux the *receiving entity* of Interface-2 (DASH-IF 1.3 §7): the source sends a finished DASH or HLS presentation, manifests and media objects, and the listener holds them and serves them back with `GET`/`HEAD` on the same address, as received. Nothing is repackaged, so the route has `"outputs": []`.

```json
{ "routes": [{ "name": "store", "outputs": [],
  "input": { "type": "dashif_interface2", "listen": "0.0.0.0:8082",
             "publishing_point": "/live", "on_full": "evict_oldest_media" } }] }
```

| Request | Answer |
|---|---|
| `PUT`/`POST` of a Table 6 extension under `publishing_point` | `200`; the same path again overwrites (§7.1.2) |
| `DELETE` | `200`, also for a path not held; the emptied folder goes too (§7.1.1) |
| `GET`/`HEAD` | the object with its Table 6 type (or the type it was sent with); `404` when not held |
| a path outside `publishing_point`, or with a dot or empty segment | `403` |
| an extension Table 6 does not name, or a `Content-Type` it does not allow | `415` |
| an object over `max_object_bytes` | `400` (§5.3 item 5e) |
| a full store with `on_full: "refuse"` | `507` |
| any other method | `405` with `Allow` |

An HLS media playlist naming a segment, map or key not received yet is stored and logged (§7.3.4 binds the source). With `evict_oldest_media` (the default) a full store drops the least recently written media object that no held manifest names, or a manifest (which then names nothing), never what the incoming manifest names. `auth` guards the writes (wrong credentials `403`, §5.3 item 4); reads go through the route's `output_auth`. Every answer carries `X-Content-Type-Options: nosniff`. An object still uploading is served with its bytes so far, and the response follows the upload. Bodies in flight share `max_in_flight_bytes` (`503` over it).

`dashif_push` is the sending side (`"manifest": "dash"` for an MPD, `auth`, `client_certificate`): `{ "dashif_push": { "url": "http://receiver/live", "delete_after_secs": 30 } }` uploads the route's fMP4 segments under `<url>/<session start in Unix seconds>/` as `init-N.init`, `segment-N.m4s` and `media.m3u8`, each segment then the playlist (§7.3.4). A failed segment is retried until its duration has passed, then left out with `EXT-X-DISCONTINUITY` and sent again later; a `403` stops the session; redirects are followed. ffmpeg 8 pushes to the receiver and ffprobe reads the result back in `seam_tests::dashif_interface2_e2e`, which also pushes a file route to it.

## WHIP / WHEP session resources

With the `whip` / `whep` Cargo features, a route can accept a WebRTC publisher
(`POST /whip`) or serve viewers (`POST /whep`). Sessions are real resources
(RFC 9725 sections 4.2, 4.3, 8 and draft-ietf-wish-whep):

- The `201 Created` `Location` is a per-session resource,
  `/whip/session/<id>` / `/whep/session/<id>` (a 32-character unguessable id
  from the OS CSPRNG); the id-less paths no longer exist (`404`). Clients must
  follow `Location` rather than hard-code a path. Both `201`s carry the
  `ETag` the state machine owns.
- `DELETE` on the resource ends the session (`200`): the media task drops the
  transport (WHIP also releases the published program), the `Trunk` cursor
  (WHEP) and the capacity slot; a repeated `DELETE`, or one for a session that
  already ended, is `404`.
- `PATCH` carries Trickle ICE (`application/trickle-ice-sdpfrag`, optional
  `If-Match`): candidates are added to the live transport (`204`); a wrong
  `Content-Type` is `415`, an `If-Match` naming another entity-tag `412`, an
  unparsable fragment / one for another ICE generation / with nothing to add
  `400`, an unknown resource `404`.
- `If-Match: *` is an **ICE restart** (RFC 9725 section 4.3.2): the PATCH
  carries the client's new `ice-ufrag`/`ice-pwd`; the server restarts ICE in
  place under new credentials of its own (DTLS/SRTP untouched, media keeps
  flowing) and answers `200` with a new `ETag` and an sdpfrag holding its new
  credentials and candidates. A restart fragment that keeps the ufrag or lacks
  a pwd is `400`; afterwards the old `ETag` is `412`.


## DASH timeline

`MPD@availabilityStartTime` is the program's **presentation origin** (the
instant its `Trunk` was minted, `RouteHandle::presentation_origin(program)`),
not the route's construction time, so `AST + (N - startNumber) * duration`
holds across a reconnect that restarts at segment 1 (ISO/IEC 23009-1:2026 §5.3.1.2,
§5.3.9.5.3); before a program is published the MPD answers `503`. A live
`SegmentTimeline` (`$Time$`) MPD refresh in DASH pull is extended by time
(`S@t` is absolute), and a negative `S@r` is resolved to the next `@t`/Period
end; tests use real DASH-IF livesim2 MPDs. The `xs:duration` spelling is the one
shared `transmux::dash::xs_duration`.


## Catch-up / VOD-from-live

`"catchup"` (`outputs`, above) serves the route's durable DVR archive
(`routes.dvr`) for time-shift, a catch-up window, and finished-programme
VOD — a route must have `routes.dvr.enabled: true` (and at least one
retention limit) for it to have anything to serve; `Config::validate()`
rejects a route naming `"catchup"` without it.

| Endpoint | Description |
| --- | --- |
| `GET /{stream}/catchup.m3u8[?window_secs=N]` | A live-continuing playlist spanning the archive plus whatever the live `Trunk` has closed since the archive was last written — one continuous, gap-free sequence across that boundary, never two disjoint playlists. `window_secs` bounds it to the trailing N seconds; omitted, the whole archive plus the live tail. |
| `GET /{stream}/vod/p{N}.m3u8` | One archived period's segments as a standalone playlist — `#EXT-X-ENDLIST` + `PLAYLIST-TYPE:VOD` once that period is definitively finished (a later period exists on disk), otherwise the same still-growing shape as `catchup.m3u8` restricted to that period. |
| `GET /{stream}/catchup/seg-{seq}.{ext}` | The segment bytes either playlist above references — read straight off disk when archived, or resolved through the same live `HlsOrigin` every other output shares when not (the still-unarchived tail). |
| `GET /{stream}/catchup/init-p{N}.mp4` | An archived fMP4 period's init segment — the byte range that period's playlist names in its `EXT-X-MAP`; every archived segment in the catch-up playlists maps to its own period's init. `404` for a TS route or an unknown period. |

On a multi-program (MPTS) route each program has its own archive (see
[DVR recording](#dvr-recording)). Every endpoint above takes an optional
`program` query parameter naming a program by its MPEG-2 `program_number`
(the DVB `service_id`, `catchup.m3u8?program=1538`), which reads
`<route>@<program_number>`; absent or `0` reads `<route>/` with the URLs
above unchanged, and `?program=<dvb_service_id>` is an alias of it. A named
program's playlists carry the parameter on every URI they list, and a
live-tail init the shared resource route does not serve is listed as
`catchup/init-….mp4?program=N`. A program with archived segments but no
live program (gone after a replace, or not yet announced since a restart) is
served from its archive alone; a `program_number` the route neither serves
nor found archived answers `404`.

Shares `output_auth` with every other output — no separate credential or
auth path for catch-up.


## Shared output auth

One credential can gate **every** media output route (manifests and
init/segment/part bytes alike) across **every** configured route — e.g. 40
cameras under `/camN/media.m3u8`, one shared login — via `Config::output_auth`.
Independent of, and unrelated to, each route's own ingest `auth`. `None`
(the default) leaves every route open.

```json
{ "output_auth": { "scheme": "basic", "username": "ops", "password": "hunter2" } }
```

Schemes (`scheme` tag): `"basic"` / `"digest"` (username + password),
`"bearer"` (token), `"forwarded"` (see below), `"signed_url"` (CDN-style HMAC-SHA256 query tokens with key rotation across `kid`s, so a player needs no `Authorization` header) and `"custom"` (a registered plugin scheme).

### Reverse-proxy deployment (`forwarded`)

When multimux sits behind a reverse proxy that already terminates TLS and
authenticates the caller (its own login, mTLS, an SSO gateway, ...), the
`forwarded` scheme trusts the proxy's own `X-Forwarded-User` (configurable)
header instead of checking a credential itself — no second login,
no `WWW-Authenticate` round-trip a direct client could answer:

```json
{
  "output_auth": {
    "scheme": "forwarded",
    "user_header": "X-Forwarded-User",
    "forwarded_for_header": "X-Forwarded-For",
    "trusted_proxies": ["127.0.0.0/8", "::1", "10.20.0.0/16"]
  }
}
```

`trusted_proxies` lists the IPs and CIDR blocks of the proxies allowed to set
`user_header`; a request from any other transport peer is `401` even with the
header present (IPv4-mapped IPv6 peers match their IPv4 block). Omit it to
trust loopback only (`127.0.0.0/8` and `::1`), which suits a proxy on the same
host. An explicit list must not be empty.

The proxy must still strip any client-supplied copies of `user_header` (and
`forwarded_for_header`, if set) before forwarding: multimux does not, and
trusts the header completely from a listed peer.


## Runtime admin API

Add/remove/list routes and reload the config file **without restarting the
origin** — restarting drops every live viewer on every route, not just the
one being changed. Opt-in: omit `admin` from the config (the default) and no
admin listener is ever bound, no admin route ever exists.

```json
{
  "bind": "0.0.0.0:8080",
  "admin": {
    "bind": "127.0.0.1:9090",
    "auth": { "scheme": "bearer", "token": "admin-secret" }
  },
  "routes": [ /* ... */ ]
}
```

### Security posture — read this before enabling it

- **Separate listener, always.** `admin.bind` **must differ** from `bind`
  (enforced by `Config::validate` — a config with the two equal is rejected
  at load time). The admin API is never reachable on the public media port.
  Bind it to `127.0.0.1` or a private management network, never `0.0.0.0`
  on a box with a public media port, unless a firewall in front of it
  already restricts access.
- **Auth is mandatory, not optional.** `admin.auth` is a plain
  `OutputAuthSpec` (same schemes as `output_auth` — Basic/Digest/Bearer/
  Forwarded/Custom), **not** `Option<OutputAuthSpec>`: a config that sets
  `admin.bind` without `admin.auth` fails to parse before the process ever
  binds a socket. There is no way to run an unauthenticated admin listener.
  Use a *different* credential from `output_auth` — the admin API can add
  and remove routes; media playback can only read them.
- **Filesystem access is confineable.** An added route can name a local
  `File` input, an `@path` SDP reference, a DVR `archive_root`, or the
  certificate and key files of an `rtsps://` input or a push output. Set
  `admin.allowed_roots` (a list of existing directories) to reject any route
  whose path resolves outside them; it is enforced for startup configs,
  `POST /admin/routes` and `POST /admin/reload`. Leaving it empty keeps the
  admin caller's filesystem access unrestricted, so treat the admin
  credential as equivalent to shell access on the box; the origin logs a
  warning at startup.

- **No answer holds a secret.** A push URL is shown as
  `scheme://host[:port]/<redacted>` when it has a path, query or login, and a
  `passphrase`, a push's `auth` and a plug-in's `params` as `***`; of an input
  only the kind is shown. A route that is sent back with such a placeholder is
  refused with `400`, so read a route here and keep its secrets elsewhere.

### Endpoints

| Method | Path | |
| --- | --- | --- |
| `GET` | `/admin/routes` | List every route + live status (`name`, input kind, outputs, health, `created_at`). |
| `GET` | `/admin/routes/{name}` | One route's status, or `404`. |
| `POST` | `/admin/routes` | Add a route. Body: the same `Route` JSON shape a config file's `routes[]` entries use. `409 Conflict` if `name` already exists (the existing route is left untouched); `400` if the body is malformed, has an unknown key or fails validation (the route list is left exactly as it was). |
| `DELETE` | `/admin/routes/{name}` | Remove a route. `404` if unknown. New requests for `{name}` 404 immediately; any request already being served from it (an open LL-HLS long-poll, e.g.) completes normally against whatever had already landed — a graceful drain, not a dropped connection. Every *other* route keeps serving uninterrupted. |
| `POST` | `/admin/reload` | Re-read the config file this process was started with (`--config <FILE>` / `ServeRequest::from_json_file`) and converge: routes added, removed, and changed are applied; **a route whose config is byte-for-byte unchanged is never restarted.** `400` if the file cannot be parsed or fails validation (every running route is left as it was). Returns a summary: `{ "added": [...], "removed": [...], "changed": [...], "unchanged": [...] }`. |

Every mutation is validated *before* it is applied — a malformed or
unbuildable route never leaves the origin half-converged.

```bash
curl -u admin:hunter2 http://127.0.0.1:9090/admin/routes
curl -X POST -H 'Content-Type: application/json' \
  -d '{"name":"cam41","input":{"type":"rtsp","url":"rtsp://cam41.local/stream"}}' \
  http://127.0.0.1:9090/admin/routes
curl -X DELETE http://127.0.0.1:9090/admin/routes/cam41
curl -X POST http://127.0.0.1:9090/admin/reload
```

`POST /admin/reload` only works when the process knows its own config file
path (`multimux --config routes.json`, or `ServeRequest::from_json_file`); an
origin started from an in-memory `Config` (`ServeRequest::new`, no file)
rejects reload with a clear error — add/remove/list still work normally.


## Config shape

```json
{
  "bind": "0.0.0.0:8080",
  "target_duration_secs": 4.0,
  "part_target_ms": 500,
  "window_segments": 8,
  "request_timeout_secs": 10.0,
  "max_concurrent_requests": 4096,
  "max_request_body_bytes": 16384,
  "max_ingest_pes_unit_bytes": 4194304,
  "ingest_connect_timeout_secs": 10.0,
  "ingest_read_timeout_secs": 30.0,
  "blocking_wait_timeout_secs": 5.0,
  "damage_log_interval_secs": 10.0,
  "signalling_max_pending_requests": 256,
  "signalling_max_body_bytes": 65536,
  "signalling_read_timeout_secs": 10.0,
  "signalling_establish_timeout_secs": 15.0,
  "max_http_body_bytes": 67108864,
  "max_inflight_fetches": 8,
  "live_event_queue_bytes": 33554432,
  "reconnect_first_wait_secs": 0.5,
  "reconnect_max_wait_secs": 30.0,
  "reconnect_growth": 2.0,
  "healthy_connection_secs": 30.0,
  "playlist_name": "media.m3u8",
  "output_auth": null,
  "admin": null,
  "routes": [
    {
      "name": "cam1",
      "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
      "outputs": ["llhls"],
      "declared_bandwidth_bps": null,
      "audio_renditions": []
    }
  ]
}
```

A key an object does not have is an error, at every level: the config is not
loaded, `POST /admin/routes` and `POST /admin/reload` answer `400` (a refused
reload leaves the running routes alone), and the message names the key, its
place and, where one is close, the right key or the right object, never a
value: ``unknown key `routes[2].input.auht`: did you mean `auth`?``. What a
plug-in scheme reads goes inside its `params`, which is passed to the plug-in
unchecked.

Every field except `routes` has a default (`Config::default()`); every
route's `outputs` defaults to `["llhls"]`. `request_timeout_secs` must
exceed 5.0 (the LL-HLS blocking-reload cap) or a legitimate long-poll
request would be cut off by the HTTP layer before the LL-HLS engine gets a
chance to resolve it.

`hold_cold_playlist` (default `true`) holds a media-playlist request made before the first segment closes until one closes, then answers with at least one `EXTINF` (a `503` with `Retry-After` after the blocking-reload timeout); set it `false` to answer at once: the playlist as it stands, which may hold only Partial Segments, or an immediate `503` before the route has announced its program.

With `audio_rendition_sources` set (separate audio renditions, #1428), a
rendition's `language`, `name`, `characteristics` and `channels` may be left
empty: they are derived from the stream's PMT (ISO 639-2 language code, canonicalised to a
BCP 47 language tag for `LANGUAGE`,
`public.accessibility.describes-video` for an audio-description track, the
codec's channel count); values you set win. Each audio group's variant
advertises `CODECS` with the audio codec and a `BANDWIDTH` of the video peak
plus the group's largest audio peak; `declared_bandwidth_bps` floors the video
part only.

A route whose ADTS audio is HE-AAC declares it per track with `audio_profiles`
(#1428): `"audio_profiles": [{"track": {"index": 0}, "audio_profile": "he-aac"}]`
(`"he-aac-v2"` for SBR+PS; `track` takes `index` or `track_id` like
`audio_rendition_sources`). ADTS carries only the AAC-LC core and the SBR data
sits inside the raw data block, which is never decoded, so without the
declaration the init's `AudioSpecificConfig` and the `CODECS` say AAC-LC
(`mp4a.40.2`). With it they carry explicit hierarchical signalling and
`mp4a.40.5` / `mp4a.40.29`, as Apple's HLS authoring rules require. HE-AAC v1 is reachable only through this declaration: the PMT `AAC_descriptor`
values for v1 are also what plain AAC-LC streams must signal, so they prove
nothing. A descriptor naming HE-AAC v2 (which always implies SBR) is honoured
without config; the declaration wins over it.

### DVR recording

A route can persist finished segments to disk for catch-up / VOD:

```json
{
  "routes": [
    {
      "name": "cam1",
      "input": { "type": "rtsp", "url": "rtsp://host/stream" },
      "dvr": {
        "enabled": true,
        "archive_root": "/data/dvr",
        "period_duration_secs": 10800,
        "retention_periods": 8,
        "retention_bytes": 0,
        "overrun": "gap"
      }
    }
  ]
}
```

- `enabled` (default `false`): opt-in.
- `archive_root`: filesystem directory; one subdirectory per route (and
  per program on a multi-program route, see the layout below).
- `period_duration_secs` (default **10800** = 3 hours): a new period
  container file is started when this much wall-clock time elapses.
  The default keeps a feature film in one file. Retention quantises to
  the period — a truncation costs up to one period.
- `retention_periods`: keep at most this many period files (0 = unlimited).
- `retention_bytes`: keep at most this many total bytes (0 = unlimited),
  per program archive on a multi-program route.
  At least one retention axis must be non-zero when DVR is enabled.
- `overrun` (default `"gap"`): what happens when the live ring evicts a
  segment before the recorder consumes it:
  - `"gap"` — the recording gets a hole; live ingest is unaffected.
    **The default.**
  - `"stall"` — publication blocks until the recorder catches up.
    The archive is lossless, but can stall live output.
  - `"terminate"` — the recorder's pin is dropped; recording stops and
    existing files are kept.
- `store_retries` (default **3**): how many times a segment whose write
  failed is retried before it is dropped as a counted gap.
- `lock_retry_first_ms` / `lock_retry_max_ms` (defaults **250** / **30000**):
  how long a recorder whose archive directory another recorder holds waits
  before it tries again, doubling per refusal up to the maximum. A waiting
  recorder pins nothing, so it never stalls live output.
- `final_poll_attempts` (default **2**): how many final polls a recorder
  gets when its program ends (a reconnect, a removed route, shutdown) before
  what it could not archive is counted as lost.
- `index_cache_entries` / `index_cache_segments` (defaults **4096** /
  **65536**): the bounds of one catch-up archive reader's parsed-playlist
  cache.
- `catchup_concurrent_scans` (default **4**, at least 1): how many catch-up
  archive reads of the route run on the blocking pool at once.

#### On-disk layout

```text
<archive_root>/<route>/
├── p0.m4s          ← period 0 media file (init at head, then fragments)
├── p0.m3u8         ← period 0 index: an HLS media playlist with EXT-X-BYTERANGE
├── p1.m4s
├── p1.m3u8
├── …
```

On a multi-program (MPTS) route every program records into its own archive,
and every archive holds exactly one service, chosen by service, never by the
program's position in the PAT. `<archive_root>/<route>/` holds:

- on a non-TS source, its single program, as before;
- on a TS input with `dvb_service_id` set, only the program whose
  `program_number` is that service id, wherever it sits in the PAT;
- on a TS input without `dvb_service_id`, its program only while the input
  carries exactly one program, so an SPTS records exactly as before. Once
  the input announces a second program (or the route finds per-program
  archives at start), every numbered program moves to its own archive from
  its next archive poll, the one that was in `<route>/` included; its earlier
  recording stays there.

**Set `dvb_service_id` on an MPTS input** to choose which service the
default catch-up URL (no `program` parameter) serves. Every other program
records into the sibling `<archive_root>/<route>@<program_number>/` (its
`program_number`, the DVB `service_id`, in decimal, e.g. `news@1538`); a
non-default program without a `program_number` is not recorded. A route name
cannot contain `@`, so a program archive never collides with another
route's, and a route with DVR enabled is at most 249 bytes long so the
longest program archive name still fits one 255-byte path component. Each
program archive has its own writer lock, its own sequence floor (a restarted
route numbers each program above what its own archive holds), its own
retention and its own EIT tracker (every other program tracks its own
service when `dvb_service_id` is set). **Retention applies per program
archive**: `retention_periods` and `retention_bytes` bound each program
archive separately, so a route can use up to its number of programs times
`retention_bytes` of disk. Removing or replacing the route treats every
program archive as it treats the default one; on a replace or reconnect each
archive's recorder passes to the program of the same service, and a service
missing from the successor's announcement is archived to its last segment
and released.

An archive that cannot be read when the route starts keeps only its own
program from being recorded, until it can be read: `recording_error` in the
admin route status, `multimux_dvr_archive_unreadable{route}` and the body of
`/readyz` say so. A recorder that cannot be created while the route runs is the same
state, with the gauge `multimux_dvr_recorder_uncreatable{route}`.

The archive format is owned by the [`dvr-runtime`](../dvr-runtime) crate;
multimux records through its `FsRecorder` and serves catch-up through its
`FsArchive`. For **fMP4**, each period holds exactly one init, written at the
head of the media file and named by one `EXT-X-MAP` with a byte range, so a
raw period file stays playable (init + concatenated fragments). For **TS**,
segments are natively concatenable 188-byte packets.

Each period playlist is a standard `PLAYLIST-TYPE:EVENT` media playlist,
appended one segment record at a time and closed with `#EXT-X-ENDLIST`; any
HLS tool can read it. A vendor tag carries each segment's exact Trunk timing,
and an EIT programme boundary (`dvb_service_id`) is an `EXT-X-DATERANGE`.
Archives written by multimux 0.20 and earlier (`pN.idx` JSON sidecars) are
not readable.

A new period is rolled on duration expiry, an fMP4 init change, an EIT
programme transition, the byte budget, or a sequence gap.

Recording drains its own pinning `SegmentCursor` on the blocking pool — it
never holds a lock the live-serving path needs and never perturbs live
output.

### 40-camera scenario

Many routes, one shared output credential, one process:

```json
{
  "bind": "0.0.0.0:8080",
  "output_auth": { "scheme": "digest", "username": "ops", "password": "hunter2" },
  "routes": [
    { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://cam1.local/stream" } },
    { "name": "cam2", "input": { "type": "rtsp", "url": "rtsp://cam2.local/stream" } }
    /* … cam3 … cam40 … */
  ]
}
```

Each camera is served at its own `/camN/media.m3u8`, independently
reconnected/supervised, all gated by the one `output_auth` credential.


## External scheme plugin registry

A third-party crate can add a new **input**, **output**, or **output-auth**
scheme without editing multimux at all, wired purely via config JSON:
`InputSpec::Custom { type_tag, params }`, `OutputKind::Custom { type_tag,
params }`, and `OutputAuthSpec::Custom { type_tag, params }`, resolved at
`Server` time against a `registry::SchemeRegistry`
the embedding application builds (`register_input`/`register_output`/
`register_auth`) and passes with `ServeRequest::with_registry`. A request
built by `ServeRequest::new` carries the empty registry — the built-in
schemes only.
See `examples/custom_scheme.rs` for a
complete, runnable example.


## Production hardening

- **Supervised route lifecycle** — each route reconnects with capped
  exponential backoff on connect failure, pipeline error, or source EOF,
  rather than dying on the first failure. The push reconnect backoff (and
  attempt budget) reset only after a connection stays up for
  `healthy_connection_secs` (30 s); a destination that accepts and drops
  within seconds is treated as failing. `reconnect_first_wait_secs` (0.5 s),
  `reconnect_max_wait_secs` (30 s) and `reconnect_growth` (2.0) bound every
  supervised reconnect.
- **HTTP resource limits + ingest timeouts** — per-request timeout,
  concurrency bound, and request-body cap on the listener
  (`request_timeout_secs`/`max_concurrent_requests`/
  `max_request_body_bytes`), an optional per-IP share (`max_concurrent_requests_per_ip`), a write-stall deadline (`idle_write_timeout_secs`, see [Security defaults](#security-defaults)) and an HTTP/2 idle close that counts only open streams, with the protocol sniff bounded as a whole by the header-read deadline; `blocking_wait_timeout_secs` (5 s, which
  `request_timeout_secs` must exceed) bounds a playlist, part, segment, DASH
  and Smooth wait; `max_http_body_bytes`, `max_inflight_fetches` and
  `live_event_queue_bytes` bound each pull input; `signalling_max_pending_requests`,
  `signalling_max_body_bytes` and `signalling_read_timeout_secs` bound WHIP and
  WHEP signalling, and `signalling_establish_timeout_secs` (15 s) an answered
  session until its DTLS handshake completes; connect/read timeouts on every ingest source
  (`ingest_connect_timeout_secs`/`ingest_read_timeout_secs`); SRT inputs take
  `recv_buffer_bytes`, `reuse_address` and `reuse_port`; and a PES unit
  ceiling on every network TS source (`max_ingest_pes_unit_bytes`, default
  4 MiB, `null` for unlimited); `damaged_units` (`"deliver-flagged"` by
  default for the live origin, `"drop"` for the strict choice) sets what every
  TS demuxer does with an access unit that lost packets or ended short of its
  declared length.
- **Structured errors + secret redaction + `tracing`** — no credential ever
  reaches a log line, error message, or `Debug` output.
- **Prometheus metrics + health/readiness** — see the served-endpoints
  table above.
- **Mid-GOP-safe push** — RTMP/SRT/RTSP push drops every sample until the
  first video sync sample after a (re)connect, so a downstream never starts
  mid-GOP; an RTSP interleaved frame whose RTP payload does not parse is
  skipped, logged and counted (`malformed_media_frames`) rather than ending the
  ingest session.
- **Graceful shutdown** — Ctrl-C / `SIGTERM` drains in-flight requests and
  every route's ingest task before exiting.


## v1 limits (still out of scope)

- Per-viewer sessions, server-side ad insertion, manifest rewrites, trick-play, ABR ladders.
- Limits inherited from `transmux`'s `RtpStreamDepacketiser` (raw RTP input): low-delay H.264 only (no B-frame reordering), one AAC access unit per RTP packet, packets must arrive in order.
- WHIP ingest is H.264 video only.

## Design notes

- Blocking playlist reloads wait three published Target Durations (never less than 5 s) before answering `503`, instead of a fixed 5 s (issue #1651).
- Closed captions: `CLOSED-CAPTIONS` renditions take `LANGUAGE` from the ATSC `caption_service_descriptor` in the video's PMT loop (issue #1428); `closed_caption_overrides` still win, and after 10 s of video with no caption found a route declares `CLOSED-CAPTIONS=NONE` on every variant.

One ingest architecture for every input: `media-plane`'s `Dialer` (the inputs that dial out) or `Listener` (RTMP, WHIP push accept) driven by `IngestDriver` / `ListenDriver`, publishing into a per-program `Trunk` that every egress serves from, so there is no second path a sample can take from socket to segment. HTTP outputs resolve through `hls-runtime`'s `HlsOrigin` and the `ServedEgress` trait; the DVR recorder (`dvr-runtime`) drains its own pinning cursor, so it never perturbs live output. Errors are structured (`MultimuxError`), secrets are redacted everywhere, and the config schema is guarded by `multimux/tests/it/example_configs.rs` so the example configs cannot drift. The design documents are `docs/history/specs/2026-07-18-multimux-hub-design.md` and (for the original RTSP-only v1) `2026-07-14-multimux-design.md` in the workspace.

## Related crates

`multimux-cli` (the `multimux` binary). Built on `transmux` (depayload, segmentation, DASH and Smooth packaging), `media-plane` (ingest drivers, `Trunk`, egress shapes), `hls-runtime` (LL-HLS origin and HLS pull), `rtsp-runtime`, `rtmp-runtime`, `srt-runtime`, `webrtc-runtime` (features `whip`, `whep`), `broadcast-auth`, `broadcast-hls`, `container-probe` (file input detection) and `rtp-packet`.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
