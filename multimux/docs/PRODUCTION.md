# multimux: production

[multimux README][crate-readme] · [docs.rs](https://docs.rs/multimux) · Other pages: [Getting started][getting_started] · [Configuration][configuration] · [Inputs][inputs] · [Outputs][outputs] · [Security][security] · [Admin API][admin_api] · [Recording][recording] · **Production** · [Standards][standards]

After this page you can put `multimux` behind a reverse proxy, watch it with Prometheus, probe it
for health, bound its resources, run many cameras in one process, and upgrade it without
surprises.

## Behind a reverse proxy

The rules are in [Security][security#reverse-proxy].
In short: `multimux` serves HTTP only, so terminate TLS at a proxy; with the `forwarded` output
scheme the proxy's login gates every stream; leave `max_concurrent_requests_per_ip` unset behind
a proxy (every viewer arrives from its address). The DASH-IF ingest listeners speak plain HTTP:
put the same proxy in front of them for TLS.

## Health and readiness

On the media listener, at the root, never gated by `output_auth`:

| Address | Answer |
|---|---|
| `GET /healthz` | `200` while the process runs. |
| `GET /readyz` | `200` once at least one route is serving (live, or ended with its media kept); `503` before, or when every route is down. Never `200` for zero routes. |
| `GET /metrics` | Prometheus text exposition. Gated by `output_auth` when it is set, and counted against the concurrency limit. |

`/readyz` is about live serving: a push output that is down does not make it not ready. Its body
says how many routes are served and not fully recorded (DVR archive unreadable or recorder that
cannot be created) or have an output that cannot listen (a WHEP address that cannot be bound):

```console
$ curl -s -w "%{http_code}\n" http://127.0.0.1:18080/readyz
200
```

Start sending traffic when it answers `200`; alert when it stays `503` and `/healthz` answers
`200`.

## Metrics

The metrics listed below are the ones this program records. `route` is a configured route name (or the fixed
token `"unknown"`), `path` is one of `playlist`, `segment`, `part`, `init`, `metrics`, `health`
or `other`, never a raw URI, so the number of series is bounded by the configuration.

### Ingest health

| Metric | Type | Labels | What it is |
|---|---|---|---|
| `multimux_route_up` | gauge | `route` | 1 while the route is serving (live, or ended with its media kept), else 0. |
| `multimux_source_failures_total` | counter | `route`, `cause` | Attempts to open the source that failed before it delivered media. `cause`: `login_refused`, `not_found`, `config`, `other`. |
| `multimux_source_reconnects_total` | counter | `route` | Times a route's supervisor started a new attempt after a loss or an ended attempt. |
| `multimux_source_media_stalls_total` | counter | `route` | Times an HLS, DASH or Smooth pull gave no new media for longer than the read timeout while its manifests still arrived. |
| `multimux_source_damage_total` | counter | `route`, `source`, `kind`, `severity` | Damage reports of an input: content lost (`degraded`) or metadata not interpreted (`informational`). `source` is the input kind. |
| `multimux_ts_backlog_dropped_total` | counter | none | TS samples dropped (oldest first) because the demux replayed more before its track set resolved than the ingest session holds. |
| `multimux_webrtc_dtls_refused_total` | counter | `protocol`, `reason`, `curve` | A WHIP or WHEP peer whose DTLS certificate key is on a curve that cannot be verified (`unsupported_certificate_curve`, P-224 from a GnuTLS-built ffmpeg). |

### HTTP serving

| Metric | Type | Labels | What it is |
|---|---|---|---|
| `multimux_http_requests_total` | counter | `route`, `path`, `status` | Requests served. |
| `multimux_http_request_duration_seconds` | histogram | `route`, `path` | Request duration, in seconds. |
| `multimux_bytes_served_total` | counter | `route`, `path` | Response bytes served. |
| `multimux_http_shed_total` | counter | `kind` | Requests shed with `503` by the concurrency bound before reaching a route. `kind`: `ordinary` or `blocking_reload`. |
| `multimux_active_blocking_requests` | gauge | none | LL-HLS blocking requests parked awaiting new data, process-wide. |
| `multimux_parts_produced_total` | counter | `route` | LL-HLS parts published into the route's trunk. |
| `multimux_segments_produced_total` | counter | `route` | Segments published into the route's trunk. |
| `multimux_ts_hls_non_idr_total` | counter | `route`, `mode` | A `ts_hls` output passed its IDR-wait bound without an IDR picture: `fell_back` (now cutting on non-IDR random-access points) or `awaiting` (serving nothing). |

### Push outputs

| Metric | Type | Labels | What it is |
|---|---|---|---|
| `multimux_push_output_state` | gauge | `route`, `kind`, `output`, `state` | One series per state; 1 for the state the output is in, else 0: `connecting`, `live`, `backing_off`, `refused`, `given_up`. |
| `multimux_push_output_units_sent_total` | counter | `route`, `kind`, `output` | Samples delivered (media objects for the DASH-IF pushes). |
| `multimux_push_output_units_dropped_total` | counter | `route`, `kind`, `output` | Samples dropped while disconnected, or segments given up or lost before upload. |
| `multimux_push_output_bytes_sent_total` | counter | `route`, `kind`, `output` | Payload bytes delivered. |
| `multimux_push_output_reconnects_total` | counter | `route`, `kind`, `output` | Connections made again after the first. |
| `multimux_push_interleave_damage_total` | counter | none | Damage reports of a push's decode-order interleave (samples released out of order at its count limit, or a silent track given up on past its lead bound). |

`output` is the output's position in the route's `outputs`, from 0; no label holds a URL, host,
path or key. A removed or replaced output leaves its series at 0.

### DVR recording

| Metric | Type | Labels | What it is |
|---|---|---|---|
| `multimux_dvr_archive_unreadable` | gauge | `route` | 1 while the route, or a programme of it, is served and not recorded because an archive could not be read when it started. |
| `multimux_dvr_recorder_uncreatable` | gauge | `route` | 1 while the route, or a programme of it, is served and not recorded because no recorder can be created. |
| `multimux_dvr_archive_read_errors_total` | counter | `route` | Catch-up requests answered `500` because an archive period could not be read. |
| `multimux_dvr_archive_locked_total` | counter | `route` | Recorder create attempts refused because another recorder holds the archive lock. |
| `multimux_dvr_gap_segments_total` | counter | `route` | Segments the live ring evicted before the recorder read them: holes in the archive. |
| `multimux_dvr_pin_rearmed_total` | counter | `route` | Times a `stall`-policy pin was force-expired by the safety valve and the recorder re-armed; each is a recording gap. |
| `multimux_dvr_si_errors_total` | counter | `route` | EPG programme changes the recorder could not act on (it retries on the next feed). |
| `multimux_dvr_predecessor_flush_failed_total` | counter | `route` | Replaced programmes whose last segments could not be archived. |
| `multimux_dvr_failed_total` | counter | `route` | Times a recorder was abandoned because a failed write left its state suspect; recording stops for that route. |

### WebRTC

| Metric | Type | Labels | What it is |
|---|---|---|---|
| `multimux_whep_listening` | gauge | `route`, `listen` | 1 while a WHEP output listens, 0 while its address cannot be bound and is tried again. |

## What to alert on

| Alert | Why it matters |
|---|---|
| `multimux_route_up == 0` for longer than you can wait | A route serves nothing. Look at `multimux_source_failures_total{route}` and `source_error` in the admin status to see why. |
| `multimux_source_failures_total{route,cause="login_refused"}` rising | A wrong password or token, which never fixes itself. |
| `multimux_source_media_stalls_total` rising | The encoder paused; media will be missing when it returns. |
| `multimux_http_shed_total` rising | Requests are dropped with `503`: the concurrency bound is too tight or one address holds the pool (`max_concurrent_requests_per_ip`). |
| `multimux_dvr_archive_unreadable` or `multimux_dvr_recorder_uncreatable` = 1 | The route serves but records nothing. |
| `multimux_dvr_gap_segments_total` or `multimux_dvr_failed_total` rising | Holes in the archive, or recording stopped for a route. |
| `multimux_push_output_state{state="given_up"}` = 1, or `refused` | A push output stopped, or the destination refuses it. `last_error` in the admin status says why. |
| `multimux_whep_listening == 0` | A WHEP address cannot be bound. |

## Damage reports

Why a source does not deliver (a refused login, a wrong path, no answer) is `source_error` in
the admin route status, in the log and in `multimux_source_failures_total{route,cause}`.

Every input's damage reports are counted as `multimux_source_damage_total{route,source,kind,severity}`.
The log is limited: the first report of each kind on a route is logged at once, the rest of each
`damage_log_interval_secs` (10 s) as one line with the number of each kind, and what is left
when the pull ends as a last line; an interval without reports logs nothing. A route's
`damage_policy` decides what a report means. Its keys:

| Key | Default | Meaning |
|---|---|---|
| `informational` | `"report"` | What an informational report means: `"report"` (count, log, keep ingesting) or `"fail"` (end this input's run, which the supervisor restarts). |
| `degraded` | `"report"` | What a degraded report means. |
| `kinds` | none | Per-kind overrides, applied after the severities: a list of `["<Kind>", "report" or "fail"]` pairs. |

The policy acts on the `hls_pull`, `dash_pull` and `smooth_pull` inputs; every other input
(WHIP among them) counts and logs its reports, and a strict policy never ends one of them.

## Limits

Every limit is a configuration key with its default in
[Configuration][configuration]. Where each applies:

- **HTTP listener**: `max_concurrent_requests` and `max_concurrent_requests_per_ip` bound
  requests served; `concurrency_queue_timeout_secs` how long a request waits for a free place;
  `request_timeout_secs` the request; `max_request_body_bytes` the body;
  `idle_write_timeout_secs` a client that stops taking its response; `h2_idle_timeout_secs` an
  idle HTTP/2 connection; `max_blocking_reloads_per_route` blocked LL-HLS reloads per route;
  `max_concurrent_warms_per_route` catch-up reads prepared per route at once;
  `whep_media_sockets_per_ip` UDP sockets per IP for a WHEP output.
- **Waiting for media**: `blocking_wait_timeout_secs` bounds a request that waits for a
  playlist, part, segment, DASH or Smooth answer. `request_timeout_secs` must exceed it and 5.
- **Pulls**: `max_http_body_bytes`, `max_inflight_fetches` and `live_event_queue_bytes` bound
  each pull input.
- **WHIP and WHEP**: `signalling_max_pending_requests`, `signalling_max_body_bytes`,
  `signalling_read_timeout_secs` and `signalling_establish_timeout_secs` bound offers and
  sessions.
- **Ingest**: `ingest_connect_timeout_secs` and `ingest_read_timeout_secs` on every source;
  `max_ingest_pes_unit_bytes` bounds a PES unit on every network TS source (`null` removes it);
  `damaged_units` (`deliver-flagged` by default, or `drop`) sets what a TS demuxer does with an
  access unit that lost packets.
- **Reconnect**: `reconnect_first_wait_secs`, `reconnect_max_wait_secs`, `reconnect_growth`, and
  `healthy_connection_secs`: a connection that lives at least that long restarts the series
  from its first step.

## Many cameras

Run many routes in one process. Each route is served under its own name (`/cam1/…`,
`/cam2/…`) and is supervised on its own; one route failing does not affect another.

```json
{
  "bind": "127.0.0.1:18096",
  "output_auth": { "scheme": "digest", "username": "ops", "password": "hunter2" },
  "routes": [
    { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://cam1.local/stream" } },
    { "name": "cam2", "input": { "type": "rtsp", "url": "rtsp://cam2.local/stream" } }
  ]
}
```

One `output_auth` gates every camera. Each route costs one ring of `window_segments` segments
(times its tracks); adding viewers to a route costs little: a cursor is per distinct consumer,
not per viewer.

`examples/webcam-fleet-40.json` is such a fleet, with a sample input of each kind.

## Upgrades

- **Stopping**: Ctrl-C or `SIGTERM` drains in-flight requests and every route's source before
  exit. Restarting drops every viewer for a moment.
- **Changing routes without a restart**: use the admin API (`POST /admin/reload`,
  `POST /admin/routes`, `DELETE /admin/routes/{name}`); an unchanged route is never restarted.
- **Configuration**: at start, a key `multimux` does not know is refused with a message naming
  the key and its place. Check the new file before you stop the old process, or keep the old
  version at hand. A configuration that needs a missing Cargo feature (for example a `whip`
  input in a build without `whip`) is refused naming the feature.
- **DVR archives** stay readable across releases of the same format; archives of multimux 0.20
  and earlier (`pN.idx`) are not. An archive of a newer format is not touched: the route is
  served live and not recorded until you run the newer version (see
  [Recording][recording]).
- **Features**: `cargo install multimux` builds `cli`, `tls`, `whip` and `whep`. A build with
  `--no-default-features` and a feature list takes what it names.

[admin_api]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md
[configuration]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/CONFIGURATION.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/README.md
[getting_started]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/GETTING-STARTED.md
[inputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md
[outputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md
[recording]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md
[security]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md
[security#reverse-proxy]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md#reverse-proxy
[standards]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/STANDARDS.md
