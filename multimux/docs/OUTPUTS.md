# multimux: outputs

[multimux README](https://github.com/fishloa/rust-broadcast/blob/main/multimux/README.md) · [docs.rs](https://docs.rs/multimux) · Other pages: [Getting started](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/GETTING-STARTED.md) · [Configuration](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/CONFIGURATION.md) · [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md) · **Outputs** · [Security](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md) · [Admin API](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md) · [Recording](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md) · [Production](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md) · [Standards](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/STANDARDS.md)

After this page you know which outputs a route can name, what each one serves at which address,
its keys, and which players read it.

## What a route can name

`outputs` is a list of strings, or objects with one key for an output that takes settings:

```json fragment
{
  "name": "cam1",
  "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" },
  "outputs": ["llhls", "dash", { "srt_push": { "url": "srt://relay.example:9000" } }]
}
```

Each row is what `outputs` can name. A route has one container: `llhls`, `dash`, `ll_dash`, `smooth`, `catchup` and the fMP4 pushes
read fMP4/CMAF segments; `ts_hls` and the TS pushes read MPEG-TS. `ts_hls` cannot share a route
with `llhls`, `dash`, `ll_dash` or `smooth`. All the outputs on a route are fed from the same
segments: no re-mux per output.

| Key | What it is | Container |
|---|---|---|
| `llhls` | Low-Latency HLS | fMP4 |
| `dash` | MPEG-DASH | fMP4 |
| `ll_dash` | Low-Latency DASH | fMP4 |
| `smooth` | Microsoft Smooth Streaming | fMP4 |
| `ts_hls` | Classic HLS with MPEG-TS segments | MPEG-TS |
| `catchup` | Catch-up and VOD from the DVR archive | as recorded |
| `srt_push` | Relay to an SRT listener | MPEG-TS |
| `rtmp_push` | Relay to an RTMP server | MPEG-TS |
| `rtsp_push` | Relay to an RTSP server | MPEG-TS |
| `udp_push` | Relay as MPEG-TS or RTP over UDP | MPEG-TS |
| `dashif_cmaf_push` | Push CMAF tracks to DASH-IF Ingest Interface 1 | fMP4 |
| `dashif_push` | Push an HLS or DASH presentation to DASH-IF Ingest Interface 2 | fMP4 |
| `whep` | WHEP viewers (feature `whep`) | video only |
| `custom` | A plug-in output | whatever the plug-in does |

## `llhls`

Low-Latency HLS (RFC 8216bis), fMP4, with parts, preload hint and blocking reload.

| Address | What it is |
|---|---|
| `GET /{name}/master.m3u8` | The master playlist: one variant, its `CODECS`, `RESOLUTION`, `BANDWIDTH`, and the I-frame playlist; the audio and subtitle renditions when configured or found. |
| `GET /{name}/media.m3u8` | The media playlist (or the configured `playlist_name`). Blocking reload with `_HLS_msn` and `_HLS_part`, delta updates with `_HLS_skip=YES`. |
| `GET /{name}/iframe.m3u8` | The I-frame playlist for fast seek and trick play (`404` for audio only). |
| `GET /{name}/init-{track}.mp4`, `/{name}/init-{track}-{instance}-{generation}.mp4` | Init segment. The playlist names the instance-named one; the bare name follows the current one. |
| `GET /{name}/seg-{track}-{instance}-{msn}.m4s`, `/{name}/seg-{track}-{msn}.m4s` | A full segment, served whole once closed or chunked while in progress. |
| `GET /{name}/part-{track}-{seq}.{part}.m4s` | A partial segment of the segment in progress. |
| `GET /{name}/subs-{n}.m3u8` | A WebVTT subtitle rendition from a teletext page (`route.subtitles`). |

The master playlist answers `503 not serving yet` until one segment has closed, unless
`declared_bandwidth_bps` is set. The variant's `BANDWIDTH` is the measured rate once a segment
exists. Sound-only and IP cameras without teletext are unaffected by `subtitles`.

A broadcast stream that has no IDR pictures, only recovery points, may not start in Apple's player
over `llhls`; use [`ts_hls`](#ts_hls) for it.

Players: Safari and iOS/macOS natively; Chrome, Edge, Firefox with hls.js; `ffplay`. A player
begins at a key frame: a camera should send one every 1 to 2 s.

## `dash`

MPEG-DASH (ISO/IEC 23009-1), fMP4, one `Period` per programme run.

| Address | What it is |
|---|---|
| `GET /{name}/manifest.mpd` | The live MPD: one `AdaptationSet` per video, audio and subtitle track, `SegmentTemplate` with `$Number$` and a `SegmentTimeline` that states each segment's own start (`S@t`, its earliest presentation time) and length (`S@d`). A request made before the first segment has closed is held, then answered `503` with `Retry-After`. |
| `GET /{name}/track-{track}-init-{instance}-{generation}.mp4` | Init segment of the track, named by `SegmentTemplate@initialization`. |
| `GET /{name}/track-{track}-seg-1-{n}.m4s` | The segment of one track taken out of the shared segment, named by `SegmentTemplate@media`. When the track has no sample in it (its source was silent), a fragment that states the track empty for that time. |

Each track is an `AdaptationSet` of its own and its init and segments are the track taken out of
the shared segment; they are not stored twice (at most 8 are kept for each programme; older ones
are made again when asked). A programme with one track keeps the shared names (`seg-…`).
`availabilityStartTime` is the instant the programme's `Trunk` began; `startNumber` is the oldest
segment of the Period the window still holds. `timeShiftBufferDepth` is the time the listed segments
span; until the window has filled once it is at least the window's capacity in target durations.
`minimumUpdatePeriod` is `PT0S`: a new MPD may come at any time. A Period starts where its first
segment lies on the presentation, so a hole after a break is stated once, in `Period@start`.

Played in dash.js and Shaka Player with audio and video. dash.js 5.2.0 refreshes the MPD only when
it sees the video's play event: let it start playback itself (`true` as the third argument of
`initialize`) or call `play()` after `STREAM_INITIALIZED`, otherwise it stands after one segment.

## `ll_dash`

Low-Latency DASH: the same `$Number$` `SegmentTemplate`, its segments served over HTTP chunked
transfer while still being produced.

| Address | What it is |
|---|---|
| `GET /{name}/manifest-ll.mpd` | The live MPD, `minimumUpdatePeriod` the part target, `ServiceDescription` with the latency target. It states the closed segments as `dash` does and lists the segment being cut last, as long as the target (or as the media it holds and one part more, when that is longer), with `availabilityTimeOffset` and `availabilityTimeComplete="false"`; the next MPD states its real length, and no stated time moves. `suggestedPresentationDelay` is the length stated for the segment being cut plus the `availabilityTimeOffset`, so it grows with a long segment; `timeShiftBufferDepth` is never less. Held like `manifest.mpd` before the first segment. |

Players: dash.js.

## `smooth`

Microsoft Smooth Streaming (MS-SSTR), fMP4.

| Address | What it is |
|---|---|
| `GET /{name}/Manifest` | The client Manifest (`text/xml`), one `StreamIndex` per track. |
| `GET /{name}/QualityLevels({bitrate})/Fragments({type}={start time})` | A fragment: the shared fMP4 segment, addressed by Smooth time. |

H.264 and AAC only. Read by `ffprobe` and players built on the Smooth protocol.

## `ts_hls`

Classic HLS whose media segments are whole MPEG-2 Transport Stream packets (RFC 8216 §3): no
`EXT-X-MAP`, no low-latency parts. AV1 and HEVC are refused (Apple's rules: those codecs are
fMP4 only), and such a programme fails the output: the admin route status shows `output_error`.

| Address | What it is |
|---|---|
| `GET /{name}/master.m3u8` | The master playlist. |
| `GET /{name}/media.m3u8` | The media playlist (or `playlist_name`). `_HLS_msn` and `_HLS_part` are accepted and render at once. |
| `GET /{name}/seg-{track}-{seq}.ts` | One self-contained segment (`video/mp2t`) with its own PAT and PMT. |

| Key | In | Default | Meaning |
|---|---|---|---|
| `ts_hls_cut` | the route | `"idr_only"` | A segment starts on an IDR picture (`idr_only`, Apple HLS Authoring §7.4) or on any random-access point (`any_rap`). |
| `ts_hls_idr_fallback` | the route | `"auto"` | For a stream with no IDR picture: `"auto"` falls back to any random-access point after 3 target durations (at least 6 s), `"never"` keeps waiting and serves nothing, `{"targets": N}` falls back after N target durations. Reported as `ts_hls_idr` (`fell_back` or `awaiting`) and counted as `multimux_ts_hls_non_idr_total{route,mode}`. |

## `catchup`

Catch-up, time-shift and finished-programme VOD from the route's DVR archive. Needs
`dvr.enabled: true`; the rest, the disk layout and retention are on
[Recording](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md).

| Address | What it is |
|---|---|
| `GET /{name}/catchup.m3u8[?window_secs=N]` | The archive plus the live tail since it was last written, one continuous sequence. `window_secs` bounds it to the last N seconds. |
| `GET /{name}/vod/p{K}.m3u8` | One archived period: `ENDLIST` and `PLAYLIST-TYPE:VOD` once a later period exists, otherwise still growing. |
| `GET /{name}/catchup/seg-{seq}.{ext}` | A segment the playlists name: read from disk when archived, else from the live origin. |
| `GET /{name}/catchup/init-p{K}.mp4` | The init segment of archived period K (`404` for a TS route or an unknown period). |

On a multi-programme stream each programme has its own archive; add `?program=<program_number>`
(the DVB `service_id`) to every address above to read one. A playlist lists the parameter on
every address it names.

## Push outputs

A push output relays the route to another server. It reconnects with its own backoff. Samples
are dropped until the first video sync sample after a reconnect, so the receiver never starts
mid-GOP. Only `"format": "ts"` is implemented; `"mp4"` and `"mkv"` are refused at load time.

A push output takes `url` (the destination), `format` (the container pushed; `"ts"`, the only
one implemented), `reconnect` (see below), and the keys of its own section. The UDP socket
options and `passphrase`/`pbkeylen` are the same as on a UDP or SRT input: see
[Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md).

### `reconnect`

The backoff of a push output, and how many attempts it makes:

| Key | Default | Meaning |
|---|---|---|
| `backoff` | 1 s doubling to 30 s | `steps` and `cap`. |
| `max_attempts` | `null` | `null` retries for ever; a number gives up after that many attempts (`given_up`). |

### `backoff`

| Key | Default | Meaning |
|---|---|---|
| `steps` | none | The list of wait durations, one `duration` each: the next retry waits the first entry, then the second, and so on. |
| `cap` | none | The longest wait, a `duration`: every attempt past the list waits this. |

### `duration`

A length of time, written as an object of seconds and nanoseconds:

| Key | Default | Meaning |
|---|---|---|
| `secs` | `0` | Whole seconds. |
| `nanos` | `0` | Nanoseconds. |

### `pacer`

Overrides of the PCR pacer of `rtsp_push` and `udp_push`; anything left out keeps the live-edge
preset.

| Key | Default | Meaning |
|---|---|---|
| `max_anchor_offset_secs` | preset | How far the anchor may be offset. |
| `drift_rebase_interval_secs` | preset | How often the clock anchor is rebased. |
| `drift_rebase_tolerance_secs` | preset | How far a rebase may move the anchor. |
| `pcr_step_max_secs` | preset | The largest PCR step followed as one time base. |
| `behind_threshold_secs` | preset | How far behind the live edge the pacer may fall before catching up. |
| `offset_settle_secs` | preset | How long the anchor settles before it is used. |
| `latency_budget_secs` | preset | The latency budget; zero is the live edge. |
| `latency_decay_windows` | preset | Windows over which the budget decays. |
| `max_slew_rate_secs` | preset | The largest slew rate of the clock. |

### `client_certificate`

Presented to an `rtmps://` or `rtsps://` server that asks for one:

| Key | Default | Meaning |
|---|---|---|
| `certificate_pem_file` | required | The client certificate file. |
| `private_key_pem_file` | required | Its private key file. |

### `srt_push`

Push to an SRT listener, as caller. `passphrase` and `pbkeylen` encrypt it; without them it is in
clear. A listener refuses a caller with another passphrase (`REJ_BADSECRET` in the log and in the
admin API's `push_outputs[].last_error`).

| Key | Default | Meaning |
|---|---|---|
| `url` | required | The SRT listener: `srt://host:port`. |
| `format` | `"ts"` | The container pushed. |
| `reconnect` | 1 s doubling to 30 s, for ever | See `reconnect`. |
| `passphrase` | none | 10 to 79 bytes; encrypts the link. |
| `pbkeylen` | `16` | AES key length in bytes: 16, 24 or 32. |
| `recv_buffer_bytes` | none | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |
| `reuse_address` | `false` | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |
| `reuse_port` | `false` | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |
| `multicast_interface` | none | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |
| `send_ttl` | none | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |
| `send_interface` | none | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |

```json fragment
{
  "name": "cam1",
  "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" },
  "outputs": [{ "srt_push": { "url": "srt://relay.example:9000", "passphrase": "another passphrase", "pbkeylen": 32 } }]
}
```

### `rtmp_push`

Push to an RTMP server, as a publishing client. `rtmps://` runs over TLS (port 443 when the
address names none) with the server's certificate verified against the system trust store or
`ca_certificate_pem_file`, and presents `client_certificate` if set. It never falls back to plain
TCP. A server error status (`NetStream.Publish.BadName`, ...) ends the connection at once.

| Key | Default | Meaning |
|---|---|---|
| `url` | required | The RTMP server: `rtmp://host/app/stream` or `rtmps://...`. |
| `format` | `"ts"` | The container pushed. |
| `reconnect` | 1 s doubling to 30 s, for ever | See `reconnect`. |
| `ca_certificate_pem_file` | system trust store | CA certificates for an `rtmps://` destination. |
| `client_certificate` | none | Present this certificate to the server (`client_certificate`). |

```json fragment
{
  "name": "cam1",
  "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" },
  "outputs": [{ "rtmp_push": { "url": "rtmp://relay.example/live/cam1" } }]
}
```

### `rtsp_push`

Push to an RTSP server: `ANNOUNCE` and `RECORD`, RTSP 1.0 only (RFC 7826 §13 has no ANNOUNCE or RECORD, `private/specs-verified/rtp/rtsp2/rfc7826-13-methods.md`). `rtsps://` runs over TLS (port 322 when the
address names none), verified as for `rtmp_push`. PCR-paced; the `pacer` keys override its
defaults.

| Key | Default | Meaning |
|---|---|---|
| `url` | required | The RTSP server: `rtsp://host/path` or `rtsps://...`. |
| `format` | `"ts"` | The container pushed. |
| `reconnect` | 1 s doubling to 30 s, for ever | See `reconnect`. |
| `pacer` | live edge | Overrides of the PCR pacer: see `pacer`. |
| `ca_certificate_pem_file` | system trust store | CA certificates for an `rtsps://` destination. |
| `client_certificate` | none | Present this certificate to the server (`client_certificate`). |

### `udp_push`

Push MPEG-2 TS in UDP datagrams (`udp://host:port`) or RFC 2250 RTP (`rtp://host:port`, payload
type 33, 90 kHz). For `rtp://` the RTP data goes to `port` and RTCP sender reports to `port + 1`
(RFC 3550 §11: no RTCP-mux, so port 65535 is refused). `send_ttl` (1 to 255) is the multicast
hop limit; `send_interface` is an IPv4 address or a v6 interface index.

| Key | Default | Meaning |
|---|---|---|
| `url` | required | `udp://host:port` (raw TS) or `rtp://host:port` (RTP). |
| `format` | `"ts"` | The container pushed. |
| `reconnect` | 1 s doubling to 30 s, for ever | See `reconnect`. |
| `datagram_packets` | `7` | Whole 188-byte TS packets per datagram, 1 to 7 (RFC 2250 §2). |
| `pacer` | live edge | Overrides of the PCR pacer: see `pacer`. |
| `recv_buffer_bytes` | none | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |
| `reuse_address` | `false` | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |
| `reuse_port` | `false` | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |
| `multicast_interface` | none | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |
| `send_ttl` | none | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |
| `send_interface` | none | See the UDP socket options on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#udp-socket-options). |

### `dashif_cmaf_push`

Push the route's tracks, one CMAF track each, to a DASH-IF Live Media Ingest Interface-1
receiver: a CMAF header per track, then segments or chunks as `$Number$`.

| Key | Default | Meaning |
|---|---|---|
| `url` | required | The receiver's publishing point. |
| `naming` | `"streams"` | `"streams"`: no manifest, each track's objects at `Streams(<id>.<ext>)`. `"manifest"`: a manifest whose one template pair is the same for every track. |
| `auth` | none | Login for the receiver: see `login` on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#login). |
| `client_certificate` | none | Client certificate for the receiver. |

Video starts on a key frame; lost video up to 10 s is filled with the last picture, labelled
`slat`; any other loss is a jump in `tfdt` with the sequence going on. The last segment of a
stopping output is labelled `lmsg`.

### `dashif_push`

Push the route as an HLS (or DASH) presentation to a DASH-IF Live Media Ingest Interface-2
receiver: under `<url>/<session start in Unix seconds>/` it uploads `init-N.init`,
`segment-N.m4s` and `media.m3u8` (or the manifest chosen by `manifest`), each segment then the
playlist. A failed segment is retried until its duration has passed, then left out with
`EXT-X_DISCONTINUITY` and sent again later. A failed or refused upload does not stop the
output: it backs off under its `reconnect` policy.

| Key | Default | Meaning |
|---|---|---|
| `url` | required | The receiver's base address. |
| `manifest` | `"hls"` | `"hls"` (a playlist) or `"dash"` (an MPD). |
| `playlist_name` | `"media.m3u8"` | The playlist's name. |
| `delete_after_secs` | none | Ask the receiver to delete a period this long after it ends. |
| `auth` | none | Login for the receiver: see `login` on [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md#login). |
| `client_certificate` | none | Client certificate for the receiver. |

### `whep`

Serve WHEP (draft-ietf-wish-whep) viewers: `POST /whep` with an SDP offer on its own `listen`
address, H.264 video only, feature `whep`, which `cargo install multimux` builds in. Sessions are
resources at `/whep/session/<id>` as for WHIP. An address that cannot be bound is tried again
under `reconnect_first_wait_secs` and friends. It is reported as `output_error` in the admin
route status, by `multimux_whep_listening{route,listen}` (1 while listening) and in the body of
`/readyz`.

| Key | Default | Meaning |
|---|---|---|
| `listen` | required | `host:port` of the WHEP endpoint. Any path is accepted. |

### `custom`

An output built by a plug-in scheme registered with `SchemeRegistry`: `type_tag` names it,
`params` is passed on unchanged.

| Key | Default | Meaning |
|---|---|---|
| `type_tag` | required | The plug-in factory name. |
| `params` | `{}` | Passed to the plug-in unchanged. |

## What a push output shows while it runs

Each push output (`srt_push`, `rtmp_push`, `rtsp_push`, `udp_push`, `dashif_cmaf_push`,
`dashif_push`) reports while it runs, not when it ends:

| Metric | Type | What it is |
|---|---|---|
| `multimux_push_output_state` | gauge | `1` for the state the output is in, else `0`: `connecting`, `live`, `backing_off`, `refused`, `given_up`. |
| `multimux_push_output_units_sent_total` | counter | Samples delivered (media objects for the DASH-IF pushes). |
| `multimux_push_output_units_dropped_total` | counter | Samples dropped while disconnected, or segments given up or lost before upload. |
| `multimux_push_output_bytes_sent_total` | counter | Payload bytes delivered (bodies of accepted requests). |
| `multimux_push_output_reconnects_total` | counter | Connections made again after the first. |

The series are labelled `route`, `kind` (the output type) and `output` (the output's position in
the route's `outputs`, from 0), so they hold no URL, host, path or key. A removed or replaced
output leaves its series at 0. The admin route status has the same as `push_outputs`:
`output`, `kind`, `state`, `units_sent`, `units_dropped`, `bytes_sent`, `reconnects` and
`last_error` (the last error text with the destination's secrets removed). A push output that
is down does not make a route not ready.
