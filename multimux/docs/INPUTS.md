# multimux: inputs

[multimux README][crate-readme] · [docs.rs](https://docs.rs/multimux) · Other pages: [Getting started][getting_started] · [Configuration][configuration] · **Inputs** · [Outputs][outputs] · [Security][security] · [Admin API][admin_api] · [Recording][recording] · [Production][production] · [Standards][standards]

After this page you can configure any input `multimux` accepts: the smallest working example,
the keys it takes, and what to do when it does not deliver.

## How they differ

An input is either **pulled** (multimux connects to the source: RTSP, RTP, TS over UDP or HTTP,
HLS, DASH, Smooth, SRT caller, a file) or **received** (multimux listens and a publisher connects:
RTMP, SRT listener, WHIP, DASH-IF ingest). Every failure of a pulled source is retried with
the delays set by `reconnect_first_wait_secs`, `reconnect_max_wait_secs` and `reconnect_growth`.
A received source waits for its publisher. One route serves one publisher: the first one wins.

## What several inputs share

Each input object has a `type`. A few keys are the same on several types and are explained
once here:

- **`auth`**: the login of a source. Three keys: `username` and `password` (answered as Basic
  or Digest, whichever the server asks for), or `bearer_token` (RFC 6750; a bearer token has no
  URL form). It wins over `user:password@` in the URL. A push output (`dashif_push`,
  `dashif_cmaf_push`) takes the same `auth` for its receiver.
- **UDP socket options**: `recv_buffer_bytes`, `reuse_address`, `reuse_port`, `send_ttl`,
  `send_interface` and `multicast_interface`. Any of them left out keeps the system's value.

### `login`

The keys of an `auth` (a source's, or a push output's):

| Key | Default | Meaning |
|---|---|---|
| `username` | — | The account name. |
| `password` | — | Its password. |
| `bearer_token` | — | A bearer token; the only way to give one. |

### `udp socket options`

| Key | Default | Meaning |
|---|---|---|
| `recv_buffer_bytes` | system value | Requested `SO_RCVBUF` in bytes. The kernel may grant less; the log names the granted size. A live link at broadcast bitrates needs this sized for the longest burst the process can be late reading. |
| `reuse_address` | `false` | `SO_REUSEADDR` on the socket. |
| `reuse_port` | `false` | `SO_REUSEPORT` on the socket. |
| `send_ttl` | system value | Requested outgoing TTL. |
| `send_interface` | system value | Requested outgoing interface: an IPv4 address or an IPv6 interface index. |
| `multicast_interface` | system value | The local interface to join a group on. Refused for `srt`: SRT does not join a group. |

## `rtsp`

Pull an RTSP camera or media server: RTSP 1.0 or 2.0, media over the control connection.

```json fragment
{
  "name": "cam1",
  "input": { "type": "rtsp", "url": "rtsp://user:password@192.168.1.20/stream1" },
  "outputs": ["llhls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `url` | required | `rtsp://` or `rtsps://` address. |
| `auth` | from the URL | Login: see `login`. |
| `rtsp_version` | `"auto"` | `"auto"`, `"1.0"` or `"2.0"`; any other value is refused naming the key. |
| `ca_certificate_pem_file` | system trust store | CA certificates for `rtsps://`. |
| `client_certificate` | none | Client certificate for `rtsps://`: an object with `certificate_pem_file` and `private_key_pem_file`. |

`rtsp_version` chooses the RTSP version. `"auto"` (RTSP 2.0 preferred, RFC 7826) first sends an `OPTIONS` in RTSP 2.0 without credentials: a server that answers in 2.0 is played in 2.0, one that answers in 1.x or 505 is played in 1.0 on the same connection, and one that closes or does not answer within 2 seconds (or before `start_timeout` if shorter) is played in 1.0 on one more connection; once that connection has produced a sample the server is taken as a 1.0 server for the session and later reconnects send 1.0 without probing. A party on the path can close or drop the probe and so force 1.0: the route logs the version, the reason and a downgrade at info once per connection, and the status shows them; use `"2.0"` or `rtsps://` where that matters. `"1.0"` sends RTSP 1.0 only and probes nothing. `"2.0"` plays RTSP 2.0 only: a server that answers 1.0 or 505, or does not answer, is not played. Basic credentials are never sent in the clear over 2.0 (RFC 7826 §19.1), only over `rtsps://`. RTSP 2.0 headers and the probe are in `rtsp-runtime` (`private/specs-verified/rtp/rtsp2/`).

For `rtsps://` the server's certificate and name are always verified; a refused certificate ends
the attempt. The certificate files are read when the configuration is checked and again for each
connection, so a renewed certificate is used at the next one. They are confined by
`admin.allowed_roots`, and refused on an `rtsp://` address.

The camera must send H.264 or H.265 video. AAC sound is passed on; a camera without sound works, and sound in
another codec (many cameras send G.711) is left out with a warning in the log. What a browser can play: H.264 in
every browser (HLS and DASH); H.265 only in browsers that support HEVC (Safari on Apple
devices), and not on `ts_hls`, which refuses HEVC. An H.265 camera that signals
`sprop-max-don-diff` above 0 or a `tx-mode` other than `SRST` is refused by name. A refusing
camera shows in the log as `failed to connect` with the cause:

```text
failed to connect error=connect failed: rtsp stream read: connect 127.0.0.1:8554: Connection refused (os error 61) attempt=1
```

| What the log says | What to do |
|---|---|
| `connect ...: Connection refused` | Wrong address or port, or a firewall. |
| `authentication error: ... 401 Unauthorized` | Wrong user or password. |
| `no media within ...` | The camera is silent: check its encoder settings or its key-frame interval. |
| `DESCRIBE failed: non-success status Bad Request` | The camera refused the stream path; check the path in the URL. |

The log never repeats the password, path or query of the URL.

## `rtp`

Receive raw RTP over UDP or multicast. Depayloaded for low-delay H.264 and one AAC access unit
per packet. The codec and the parameter sets come from an SDP, because raw RTP has no DESCRIBE.

```json fragment
{
  "name": "cam1",
  "input": {
    "type": "rtp",
    "addr": "127.0.0.1:5004",
    "sdp": "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1;sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n"
  },
  "outputs": ["ts_hls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `addr` | required | `host:port` to bind. |
| `sdp` | required | Inline SDP text, or `@path` to a file with the SDP (read again on each attempt). |
| `multicast_group` | none | Multicast group to join; a multicast address of the address's family. |
| `multicast_interface` | none | See `udp socket options`. |
| `recv_buffer_bytes` | none | See `udp socket options`. |
| `reuse_address` | `false` | See `udp socket options`. |
| `reuse_port` | `false` | See `udp socket options`. |
| `send_ttl` | none | See `udp socket options`. |
| `send_interface` | none | See `udp socket options`. |

Packets must arrive in order; a reordered or lost packet drops the picture it belongs to. If no
picture arrives, check that the sender targets the address and port in `addr` and that the SDP
names the same payload type the sender uses.

## `ts_udp`

Receive an MPEG-2 Transport Stream over UDP or multicast. The programme is described in the
stream's own PMT, so no SDP is needed.

```json fragment
{
  "name": "cam1",
  "input": { "type": "ts_udp", "addr": "127.0.0.1:5005" },
  "outputs": ["llhls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `addr` | required | `host:port` to bind. |
| `multicast_group` | none | Multicast group to join. `239.10.0.5` produces nothing if the host has not joined the group on the right interface (IGMP). |
| `multicast_interface` | none | See `udp socket options`. |
| `recv_buffer_bytes` | none | See `udp socket options`. |
| `reuse_address` | `false` | See `udp socket options`. |
| `reuse_port` | `false` | See `udp socket options`. |
| `send_ttl` | none | See `udp socket options`. |
| `send_interface` | none | See `udp socket options`. |

A multicast group that is not joined gives no error: the route stays empty. Check the interface
with `multicast_interface` and the host's firewall.

## `ts_http`

Pull an MPEG-2 Transport Stream from a streaming HTTP GET.

```json fragment
{
  "name": "cam1",
  "input": { "type": "ts_http", "url": "http://encoder.example/stream.ts" },
  "outputs": ["llhls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `url` | required | `http://` or `https://` address. |
| `auth` | from the URL | Login: see `login`. |

The response must stay open; a finite response is read to its end and the source is opened again.
A server that answers in `gzip` is refused with `the server answered with Content-Encoding gzip`:
multimux asks for `Accept-Encoding: identity` and decodes nothing.

## `hls_pull`

Pull a remote HLS or Low-Latency HLS media playlist.

```json fragment
{
  "name": "upstream",
  "input": { "type": "hls_pull", "url": "https://origin.example/live/master.m3u8" },
  "outputs": ["llhls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `url` | required | The media playlist (or master playlist) address. |
| `auth` | from the URL | Login: see `login`. |

Segments encrypted with `METHOD=AES-128` are decrypted. Other key methods fail with a typed error.
`fMP4` segments are read; a playlist of `ts` segments is read as MPEG-TS.

## `dash_pull`

Pull a remote MPEG-DASH presentation, every Period, static or dynamic.

```json fragment
{
  "name": "upstream",
  "input": {
    "type": "dash_pull",
    "url": "https://origin.example/manifest.mpd",
    "allow_cross_origin": true
  },
  "outputs": ["llhls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `url` | required | The MPD address. |
| `auth` | from the URL | Login: see `login`. |
| `allow_cross_origin` | `false` | Let the MPD name URLs on another origin (a CDN). |

By default every URL the MPD names must stay on the MPD's own origin (scheme, host and port); a
Representation that leaves it is dropped. Turn `allow_cross_origin` on for an MPD served from one
host whose segments live on a CDN. A live MPD takes its clock from `UTCTiming`, else the host's
UTC clock, else the response `Date`. A live stream plays in whole segments, without low latency.
Encrypted, subtitle and MPEG-TS tracks are skipped and reported.

## `smooth_pull`

Pull a remote Microsoft Smooth Streaming client Manifest.

| Key | Default | Meaning |
|---|---|---|
| `url` | required | The client Manifest address. |
| `auth` | from the URL | Login: see `login`. |

Protected (PlayReady) streams are refused rather than misplayed. Text streams are not played.

## `rtmp`

Accept RTMP publishers, as streaming software does. Video H.264 and audio AAC; the container is
FLV.

```json fragment
{
  "name": "cam1",
  "input": { "type": "rtmp", "listen": "127.0.0.1:1935", "app": "live", "stream_key": "change-me" },
  "outputs": ["llhls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `listen` | required | `host:port` to listen on (`0.0.0.0:1935` is the usual RTMP port). |
| `app` | any | If set, the publisher's `connect` app name must match. |
| `stream_key` | none | If set, the publisher's stream key must match. Without it anyone who reaches the port may publish, so a non-loopback address is refused unless `allow_open_ingest` is true. |

One route serves the first publisher that connects. With ffmpeg as the publisher:

```console
$ ffmpeg -re -f lavfi -i testsrc2=size=1280x720:rate=25 -f lavfi -i sine=frequency=440 \
    -c:v libx264 -preset veryfast -tune zerolatency -g 50 -pix_fmt yuv420p -c:a aac \
    -f flv rtmp://127.0.0.1:1935/live/cam1
```

The log warns when a listener has no `stream_key`. A publisher that pauses longer than
`ingest_read_timeout_secs` while its connection stays open is dropped and has to reconnect.

## `srt`

Receive an SRT-carried MPEG-2 Transport Stream, as a listener (a publisher dials in) or as a
caller (multimux dials out). Exactly one of `listen` and `remote` is set.

```json fragment
{
  "name": "cam1",
  "input": {
    "type": "srt",
    "listen": "127.0.0.1:9000",
    "passphrase": "at-least-ten-bytes"
  },
  "outputs": ["llhls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `listen` | none | `host:port` to listen on. Mutually exclusive with `remote`. |
| `remote` | none | `host:port` to dial. Mutually exclusive with `listen`. |
| `stream_id` | none | Stream id to advertise to a caller-mode server. |
| `latency` | handshake default | TSBPD latency in whole milliseconds. |
| `multicast_interface` | none | See `udp socket options`. |
| `passphrase` | none | 10 to 79 bytes. Encrypts the link; the other end needs the same one. |
| `pbkeylen` | 16 | AES key length in bytes: 16, 24 or 32. A listener takes the caller's. |
| `recv_buffer_bytes` | none | See `udp socket options`. |
| `reuse_address` | `false` | See `udp socket options`. |
| `reuse_port` | `false` | See `udp socket options`. |
| `send_ttl` | none | See `udp socket options`. |
| `send_interface` | none | See `udp socket options`. |

With a `passphrase` there is no fallback: a peer with another passphrase or none is refused, and
the log names the reason once and then every 10 s (`the caller has another passphrase`,
`no answer: too many wrong passphrases from this address`). A refused caller logs the peer's
answer: `REJ_BADSECRET` (another passphrase) or `REJ_UNSECURE` (a passphrase on one side only).
The passphrase is never in a URL (refused there), a log line, an error or the admin API (shown
as `***`).

A listener without a `passphrase` accepts any caller; on a non-loopback address that is refused
unless `allow_open_ingest` is true. A live link at broadcast bitrates needs `recv_buffer_bytes`
sized for the longest burst the process can be late reading; the startup log names the granted
size.

## `file`

Play a media file from disk as a live source. TS, FLV, MP4, fragmented MP4, Matroska/WebM and
MPEG-PS are identified from a prefix and streamed in bounded memory, whatever the file's size.
The file is played at normal speed.

```json fragment
{
  "name": "slate",
  "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts", "loop": true },
  "outputs": ["llhls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `path` | required | The file path. |
| `loop` | `true` | Restart from the beginning at the end of the file. |

A missing or unreadable file is logged and retried:

```text
failed to connect error=failed to read file "nope.ts": No such file or directory (os error 2)
```

## `dashif_ingest`

Receive DASH-IF Live Media Ingest, Interface 1 (CMAF): an encoder or packager POSTs a manifest,
a CMAF header for every track, then segments or chunks. Every output of the route serves it.

```json fragment
{
  "name": "cam1",
  "input": {
    "type": "dashif_ingest",
    "listen": "127.0.0.1:8081",
    "publishing_point": "/ingest",
    "auth": { "scheme": "basic", "username": "encoder", "password": "secret" }
  },
  "outputs": ["llhls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `listen` | required | `host:port` to listen on. |
| `publishing_point` | `"/"` | The path prefix every object is sent under. |
| `auth` | none | Login gating every ingest request: any `output_auth` scheme. Without it the listener is open, so a non-loopback address needs `allow_open_ingest`. |
| `max_object_bytes` | 64 MiB | Largest object accepted, in bytes. |
| `body_timeout_secs` | 30 | Deadline to receive one object's body. |

What the sender gets back:

| Object | How it is recognised | Answer |
|---|---|---|
| probe | empty body | `200` |
| manifest | `.mpd` or `.m3u8` (an HLS playlist is accepted and ignored) | `200`, or `400` when the MPD breaks DASH-IF ingest §6.2.16 (several Periods, a `BaseURL`, templates that differ between AdaptationSets) |
| CMAF header | the MPD's `SegmentTemplate@initialization` | `200`; a repeat is ignored, a changed header is `400` while the source runs |
| segment or chunk | the MPD's `SegmentTemplate@media` (`$Number$` or `$Time$`) | `200`; `412` before a header; a repeat of the same number is accepted and published once |

- Order: the manifest first, then a header for every track, then segments. The programme is
  announced once all headers are in; earlier segments are held and then refused with `500`.
- A segment sent with `Transfer-Encoding: chunked` is published chunk by chunk while the request
  is still open and served as an LL-HLS part. A second concurrent segment for the same track is
  `409`; a stalled body is `408`; an oversized one is `400`.
- A body with `Content-Encoding: gzip` is decompressed; the size cap applies to the decompressed
  bytes.
- No login is `401` with `WWW-Authenticate` (RFC 9110), not the `403` DASH-IF §5.3.4 names.
- An encoder that stops and starts again with other settings (picture size, codec, track set)
  replaces the old session with its first segment, once the old source has been silent for three
  of its segments and at least 10 s and at most 30 s. Post every track's header again then; a
  segment sent before them gets the header refused.
- Not covered: TLS on the listener (put a reverse proxy in front), redundant ingest sources.
- The route fails if the stream carries codecs an output cannot carry; see
  [Outputs][outputs].

## `dashif_interface2`

Receive DASH-IF Live Media Ingest, Interface 2: a source PUTs a finished DASH or HLS
presentation and the listener holds the objects and serves them back as received on the same
address. Nothing is repackaged, so the route has `"outputs": []`.

```json fragment
{
  "name": "store",
  "outputs": [],
  "input": {
    "type": "dashif_interface2",
    "listen": "127.0.0.1:8082",
    "publishing_point": "/live",
    "on_full": "evict_oldest_media"
  }
}
```

| Key | Default | Meaning |
|---|---|---|
| `listen` | required | `host:port` to listen on. |
| `publishing_point` | `"/"` | The path prefix every object lives under; an object outside it is `403`. |
| `auth` | none | Login guarding PUT, POST and DELETE. GET and HEAD are open for players, and gated by the route's `output_auth`. |
| `max_object_bytes` | 64 MiB | Largest object accepted, in bytes. |
| `max_stored_objects` | server preset | Objects held at once. |
| `max_stored_bytes` | server preset | Bytes held at once. |
| `on_full` | `"evict_oldest_media"` | What a full store does: `evict_oldest_media` drops the least recently written media object no held manifest names; `refuse` answers `507`. |
| `body_timeout_secs` | 30 | Deadline to receive one object's body. |
| `max_in_flight_bytes` | 64 MiB | Bytes of request bodies held at once across every upload; `503` over it. |

| Request | Answer |
|---|---|
| `PUT` or `POST` of a manifest or media object | `200`; the same path again overwrites |
| `DELETE` | `200`, also for a path not held; an emptied folder goes too |
| `GET` or `HEAD` | the object with its type, or was sent with; `404` when not held |
| a path outside `publishing_point`, or with a dot or an empty segment | `403` |
| an extension or `Content-Type` interface 2 does not name | `415` |
| an object over `max_object_bytes` | `400` |
| a full store with `on_full: "refuse"` | `507` |
| any other method | `405` with `Allow` |

An object still uploading is served with the bytes so far, and the response follows the upload.
Every answer carries `X-Content-Type-Options: nosniff`. A media playlist naming a segment, map or
key not received yet is stored and logged.

## `whip`

Accept a WHIP (RFC 9725) publisher over HTTP, ICE and DTLS-SRTP. H.264 video only. Needs the
`whip` feature, which `cargo install multimux` builds in.

```json fragment
{
  "name": "cam1",
  "input": { "type": "whip", "listen": "127.0.0.1:8083" },
  "outputs": ["llhls"]
}
```

| Key | Default | Meaning |
|---|---|---|
| `listen` | required | `host:port` of the WHIP endpoint. Any path is accepted. |

A session is a resource at `/whip/session/<id>`, the `Location` of the `201` answer: its `ETag`
is carried by `PATCH` for Trickle ICE (`application/trickle-ice-sdpfrag`, answered `204`), and
`If-Match: *` is an ICE restart (answered `200` with new credentials, candidates and `ETag`).
`DELETE` ends the session (`200`; a repeat is `404`). There is no login check on a WHIP input:
a non-loopback `listen` needs `allow_open_ingest`. An offer is answered `413` over
`signalling_max_body_bytes` and closed `408` after `signalling_read_timeout_secs`; a session
that has not finished its DTLS handshake in `signalling_establish_timeout_secs` ends. A peer
whose DTLS certificate is on a curve that cannot be verified (P-224, as a GnuTLS-built ffmpeg
offers) is refused and counted as `multimux_webrtc_dtls_refused_total`.

The input asks the publisher for a keyframe (a Picture Loss Indication, RFC 4585 §6.3.1) when the stream needs one: video arriving without a keyframe yet, a lost picture, or no keyframe for the route's `target_duration_secs` (HLS and DASH segments cut at keyframes are then at most that long). Two requests are at least a second apart and repeat while unanswered. The answer carries the offer's `a=rtcp-fb` lines for the chosen payload type (and `*`), and a PLI is sent only when the offer offered `nack pli`; a publisher that sends keyframes often enough (inside `target_duration_secs`) gets none. A WHEP viewer of the route starts on the next keyframe after it connected, and a viewer's PLI is not passed to the publisher.

## `custom`

An input built by a plug-in scheme registered with `SchemeRegistry` (library use only): see
`multimux/examples/custom_scheme.rs`. `type_tag` names the factory; `params` is passed on
unchanged.

| Key | Default | Meaning |
|---|---|---|
| `type_tag` | required | The plug-in factory name. |
| `params` | `{}` | Passed to the plug-in unchanged. |

## What every input does with damage

A source that loses or cannot read media reports it: counted as
`multimux_source_damage_total{route,source,kind,severity}`, logged (the first of each kind at
once, then one summary line per `damage_log_interval_secs`), and shown in the admin route status
as `source_error` for a source that does not deliver. `damage_policy` on the route decides
what a report means; see
[Production][production].
A refused login, a wrong path and no answer are `multimux_source_failures_total{route,cause}`
with `cause` `login_refused`, `not_found`, `config` or `other`.

[admin_api]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md
[configuration]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/CONFIGURATION.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/README.md
[getting_started]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/GETTING-STARTED.md
[outputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md
[production]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md
[recording]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md
[security]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md
[standards]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/STANDARDS.md
