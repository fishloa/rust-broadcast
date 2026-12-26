# multimux: configuration

[multimux README](https://github.com/fishloa/rust-broadcast/blob/main/multimux/README.md) · [docs.rs](https://docs.rs/multimux) · Other pages: [Getting started](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/GETTING-STARTED.md) · **Configuration** · [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md) · [Outputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md) · [Security](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md) · [Admin API](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md) · [Recording](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md) · [Production](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md) · [Standards](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/STANDARDS.md)

After this page you can write a configuration file: one object for the server, a list of
routes, each route one input and its outputs, and the defaults and limits that apply to both.

## The file

`multimux --config <FILE>` reads one JSON object. The file is read and checked before any socket
is bound: a mistake stops the start with a message naming the key and its place.

```json
{
  "bind": "127.0.0.1:18080",
  "routes": [
    { "name": "cam1", "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" } }
  ]
}
```

A route is a `name` (the first part of every URL it serves), one `input`, and an `outputs` list
that defaults to `["llhls"]`. A name may not contain a slash, may be at most 255 bytes long, and
is compared to other names without regard to case. An `@` in a name is refused (the DVR uses
`route@program` for the archives of a multi-programme stream).

## Keys

Every option of the file is listed once below, under the object it belongs to. A key an object
does not have is an error at every level: the file is not loaded, `POST /admin/routes` and
`POST /admin/reload` answer `400`, and the message names the key, its place and, where one is
close, the right key or object, never a value:

```console
$ multimux --config broken.json
error: failed to parse config file "broken.json": unknown key `routes[0].input.auht`: did you mean `auth`?
```

What a plug-in scheme reads goes inside its `params` key, which is passed to the plug-in
unchanged.

### Server

| Key | Default | Meaning |
|---|---|---|
| `bind` | `0.0.0.0:8080` | `host:port` the HTTP origin binds. |
| `routes` | none, required | The routes. At least one. |
| `target_duration_secs` | `4.0` | Target duration of a full segment, in seconds. |
| `part_target_ms` | `500` | Target duration of an LL-HLS part, in milliseconds. |
| `window_segments` | `8` | Full segments kept in memory for each route. |
| `playlist_name` | `"media.m3u8"` | Name of the media playlist under `/{name}/`. Must end in `.m3u8`, contain no slash, and not be `master.m3u8` or `iframe.m3u8`. |
| `program_date_time` | `"arrival"` | Where live HLS playlists get `EXT-X-PROGRAM-DATE-TIME`: `"arrival"` (wall clock at arrival) or `"off"` (none). |
| `hold_cold_playlist` | `true` | Hold a media-playlist request made before the first segment closes until one closes (`503` after the blocking-reload timeout). `false` answers at once with what exists. |
| `output_auth` | none | One credential for every media output. See [Security](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md). |
| `admin` | none | The admin listener. See [Admin API](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md). |
| `allow_open_ingest` | `false` | Allow an input that accepts any publisher on a non-loopback address. See [Security](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md). |
| `request_timeout_secs` | `10.0` | Per-request HTTP timeout, in seconds. Must exceed `blocking_wait_timeout_secs` and 5. |
| `max_concurrent_requests` | `4096` | Requests served at once across every route. Over it a request waits `concurrency_queue_timeout_secs`, then gets `503`. |
| `max_concurrent_requests_per_ip` | none | Requests one client address may hold at once (IPv6 by /64). None leaves the whole pool open to one address. |
| `concurrency_queue_timeout_secs` | `5.0` | How long a request waits for a free place before `503`. |
| `max_blocking_reloads_per_route` | `1024` | LL-HLS blocking-reload requests parked at once on one route. |
| `max_concurrent_warms_per_route` | `8` | Cold catch-up reads one route prepares at once. |
| `max_request_body_bytes` | `16384` | Largest accepted request body, in bytes. |
| `idle_write_timeout_secs` | `30.0` | How long a client may take nothing of a response before its connection is closed. |
| `h2_idle_timeout_secs` | `60.0` | How long an HTTP/2 connection with no open stream may stay open. |
| `whep_media_sockets_per_ip` | `8` | UDP media sockets a WHEP output binds per address; viewers are spread over them. |
| `ingest_connect_timeout_secs` | `10.0` | Connect and handshake timeout for every input. |
| `ingest_read_timeout_secs` | `30.0` | How long an input may deliver nothing before the attempt fails. |
| `healthy_connection_secs` | `30.0` | How long a connection must stay up before its reconnect delay starts again from the first step. |
| `reconnect_first_wait_secs` | `0.5` | First wait before an input is opened again. |
| `reconnect_max_wait_secs` | `30.0` | Longest wait before an input is opened again. |
| `reconnect_growth` | `2.0` | Factor each further wait is multiplied by. Must be at least 1. |
| `blocking_wait_timeout_secs` | `5.0` | How long a request may wait for a part, segment or playlist not yet written. |
| `damage_log_interval_secs` | `10.0` | How often damage reports are summarised in the log. See [Production](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md). |
| `max_ingest_pes_unit_bytes` | `4194304` | Largest PES unit a network TS input may collect for one PID; `null` removes the limit. |
| `damaged_units` | `"deliver-flagged"` | What a TS input does with a unit that lost packets: `"deliver-flagged"` delivers it marked damaged, `"drop"` drops it. |
| `max_http_body_bytes` | `67108864` | Largest manifest or segment body a pull input reads, in bytes. |
| `max_inflight_fetches` | `8` | Fetches one pull input runs at once. |
| `live_event_queue_bytes` | `33554432` | Sample bytes a live input may hold waiting for the origin. |
| `signalling_max_pending_requests` | `256` | WHIP and WHEP offers handled at once. |
| `signalling_max_body_bytes` | `65536` | Largest WHIP or WHEP offer body, in bytes (`413` over it). |
| `signalling_read_timeout_secs` | `10.0` | How long one WHIP or WHEP request may take (`408` after). |
| `signalling_establish_timeout_secs` | `15.0` | How long a WHIP or WHEP session may take from `201` to a finished DTLS handshake. |

### Route

| Key | Default | Meaning |
|---|---|---|
| `name` | none, required | The served name, the first part of every URL of the route. |
| `input` | none, required | The source. See [Inputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md). |
| `outputs` | `["llhls"]` | What is served from it. See [Outputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md). |
| `declared_bandwidth_bps` | none | Peak bitrate in bits per second for the master playlist until a segment measures it. Must be above 0 and at most 4294967295. |
| `dvr` | disabled | Recording and catch-up. See [Recording](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md). |
| `subtitles` | `true` | Serve teletext subtitle pages as WebVTT subtitle renditions, one per page the stream's PMT lists as subtitles. |
| `ts_hls_cut` | `"idr_only"` | Which pictures a `ts_hls` segment may start on: `"idr_only"` or `"any_rap"`. |
| `ts_hls_idr_fallback` | `"auto"` | What `ts_hls` does when the stream has no IDR picture: `"auto"` (after 3 target durations, at least 6 s), `"never"`, or `{"targets": N}`. |
| `damage_policy` | report | What a damage report means. See [Production](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md). |
| `audio_renditions` | `[]` | Audio renditions advertised in the HLS master playlist. |
| `audio_rendition_sources` | `[]` | For each rendition in `audio_renditions`, the source audio track it serves as a playlist of its own. |
| `closed_caption_overrides` | `[]` | `NAME` and `LANGUAGE` for detected closed captions. |
| `audio_profiles` | `[]` | HE-AAC declarations for ADTS audio tracks. |

`audio_rendition_sources` needs an `llhls` route and nothing else; the primary playlist then
stops carrying those audio tracks. A rendition's `language`, `name`, `characteristics` and
`channels` may be left empty and are then taken from the stream's PMT and codec config; a value
you set wins.

`audio_profiles` names a track and gives it explicit HE-AAC signalling: `"audio_profile": "he-aac"`
(SBR) or `"he-aac-v2"` (SBR and parametric stereo). ADTS carries only the AAC-LC core, so without
the declaration the init segment and `CODECS` say AAC-LC (`mp4a.40.2`); with it they say
`mp4a.40.5` or `mp4a.40.29`.

### `audio_renditions`

| Key | Default | Meaning |
|---|---|---|
| `group_id` | none, required | `GROUP-ID` of the rendition group. |
| `name` | `""` | `NAME` of the rendition; empty derives it from the track (` (AD)` marks an audio-description track). |
| `language` | `""` | `LANGUAGE` of the rendition, BCP 47; empty derives it from the PMT. |
| `default` | `false` | `DEFAULT` attribute. |
| `autoselect` | `false` | `AUTOSELECT` attribute. |
| `channels` | none | `CHANNELS` attribute, such as `"2"`; empty derives the channel count. |
| `characteristics` | `[]` | `CHARACTERISTICS` values; empty derives `public.accessibility.describes-video` for an audio-description track. |
| `uri` | `""` | The playlist path under the route. |

### `closed_caption_overrides`

| Key | Meaning |
|---|---|
| `instream_id` | The caption service: `CC1` to `CC4` or `SERVICE1` to `SERVICE63`. |
| `name` | `NAME` in the playlist; empty keeps the `INSTREAM-ID`. |
| `language` | `LANGUAGE` in the playlist; empty leaves it out. |

### `audio_rendition_sources`, `audio_profiles`, `audio_profiles[].track`

| Key | Meaning |
|---|---|
| `index` | Zero-based position among the route's audio tracks. |
| `track_id` | The source track id. |
| `track` | In an `audio_profiles` entry: the audio track, given as `{ "index": N }` or `{ "track_id": N }`. |
| `audio_profile` | In an `audio_profiles` entry: `"he-aac"` (SBR) or `"he-aac-v2"` (SBR and parametric stereo). |

### `damage_policy`

| Key | Default | Meaning |
|---|---|---|
| `informational` | `"report"` | What an informational report means: `"report"` or `"fail"`. |
| `degraded` | `"report"` | What a degraded report means: `"report"` or `"fail"`. |
| `kinds` | none | Per-kind overrides, applied after the severities: a list of two-element lists, `["<Kind>", "report" or "fail"]`, with the kind spelled `MediaUnitDropped`, `MediaUnitDamaged`, `MetadataSkipped`, `MetadataUninterpreted`, `Resynchronised`, `InputTruncated`, `TimelineRepaired`, `TrackDropped` or `LimitReached`. |

### `ts_hls_idr_fallback`

| Key | Meaning |
|---|---|
| `auto` | `"auto"`: fall back after 3 target durations, at least 6 s. |
| `never` | `"never"`: wait for an IDR picture forever. |
| `targets` | `{"targets": N}`: fall back after N target durations. |

### `output_auth`

Both `output_auth` and `admin.auth` hold one credential, selected by `scheme`: `"basic"`, `"digest"`,
`"bearer"`, `"forwarded"`, `"signed_url"` or `"custom"`. See
[Security](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md) for what each
one does.

| Key | Meaning |
|---|---|
| `scheme` | The login scheme: `basic`, `digest`, `bearer`, `forwarded`, `signed_url` or `custom`. |
| `username` | The account name, for `basic` and `digest`. |
| `password` | The password, for `basic` and `digest`. |
| `token` | The token, for `bearer`. |
| `user_header` | For `forwarded`: the header naming the user the proxy authenticated. Default `X-Forwarded-User`. |
| `forwarded_for_header` | For `forwarded`: the header the proxy sets with the client address; `null` leaves it unread. Default `X-Forwarded-For`. |
| `trusted_proxies` | For `forwarded`: addresses and CIDR blocks of the proxies trusted to set `user_header`. Omitted is loopback only. |
| `keys` | For `signed_url`: the signing keys. |
| `kid` | In a `keys` entry: the key id, the `kid` of the query string. |
| `secret` | In a `keys` entry: the signing secret, at least 32 bytes. |
| `type_tag` | For `custom`: the name of the registered scheme. |
| `params` | For `custom`: what the scheme reads. |

### `admin`

| Key | Default | Meaning |
|---|---|---|
| `bind` | none, required | `host:port` of the admin listener. Must differ from the media `bind`. |
| `auth` | none, required | The admin credential. A key of its own: never share it with `output_auth`. |
| `allowed_roots` | `[]` | Directories within which the paths of every route must lie (file inputs, SDP files, DVR archives, certificates). Empty allows any path and logs a warning. |

The `admin` object is also documented in
[Admin API](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md).

## Reload

`POST /admin/reload` re-reads the file the process was started with. Routes added, removed and
changed are applied; a route whose configuration is unchanged is never restarted. A file that
cannot be read or fails validation leaves every running route as it was. The response lists the
four sets of names; see [Admin API](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md).
Without the `admin` block there is no reload: stop the process and start it again, which drops
every viewer for a moment.

## What is checked when the file is loaded

- Every key is known and of the right type.
- At least one route; names unique without regard to case; names without `/` or `@`.
- `outputs` not empty unless the input is `dashif_interface2`, which serves what it receives.
- `ts_hls` not mixed with `llhls`, `dash`, `ll_dash` or `smooth` on one route: one route has one
  container (MPEG-TS or fMP4). Run two routes on the same source if both are needed.
- `catchup` needs a `dvr` with `enabled` true.
- Two outputs on one route may not serve the same path; `playlist_name` may not be one of them.
- A push output may share a position with another push output, but not twice the same output.
- `request_timeout_secs` above `blocking_wait_timeout_secs` and above 5; every timeout positive.
- An input without login on a non-loopback address is refused unless `allow_open_ingest` is true;
  see [Security](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md).
- The files a route names (certificates, SDP) exist and can be read; with `admin.allowed_roots`
  each must lie within a root.
- A DVR with `enabled` true names an `archive_root` and at least one retention limit. See
  [Recording](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md).

## Ready-made files

Under `examples/` in the repository:

| File | Shows |
|---|---|
| `multi-output.json` | One input served as LL-HLS, DASH and LL-DASH at once. |
| `file-slate.json` | Two files as sources, one looping, one not, and a custom `playlist_name`. |
| `webcam-fleet-40.json` | Forty cameras on one `bind`, one shared `output_auth`. |
| `reverse-proxy.json` | Outputs behind a reverse proxy that authenticates the viewer. |
| `broadcast-origin.json` | Eight sources over seven transports, three delivery protocols, signed URLs, and the admin API. Its companion `broadcast-origin.md` explains the values. |
| `custom-scheme.json` | A route built by a plug-in scheme, with `custom_scheme.rs`. |
