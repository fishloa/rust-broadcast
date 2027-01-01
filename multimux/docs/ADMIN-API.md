# multimux: admin API

[multimux README][crate-readme] · [docs.rs](https://docs.rs/multimux) · Other pages: [Getting started][getting_started] · [Configuration][configuration] · [Inputs][inputs] · [Outputs][outputs] · [Security][security] · **Admin API** · [Recording][recording] · [Production][production] · [Standards][standards]

After this page you can list, add and remove routes and reload the configuration file while the
origin runs, without dropping the viewers of the routes you did not touch.

## Turn it on

The admin API is off until the configuration has an `admin` block. It binds its own listener,
never the media port, and requires a login of its own:

```json
{
  "bind": "127.0.0.1:8080",
  "admin": {
    "bind": "127.0.0.1:9090",
    "auth": { "scheme": "bearer", "token": "admin-secret" }
  },
  "routes": [
    { "name": "cam1", "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" } }
  ]
}
```

### `admin`

The keys of the `admin` object:

| Key | Default | Meaning |
|---|---|---|
| `bind` | required | `host:port` of the admin listener. Must differ from the media `bind`. |
| `auth` | required | The admin login: the same keys as `output_auth` (`scheme`, `username`, `password`, `token`, `user_header`, `forwarded_for_header`, `trusted_proxies`, `keys`, `type_tag`, `params`). There is no way to run an admin listener without it. |
| `allowed_roots` | `[]` | Directories within which every path a route names must lie: a file input, an SDP file, a DVR archive, a certificate. Empty allows any path. |

- `admin.bind` equal to `bind` is rejected when the configuration loads.
- The admin login must not be the same as `output_auth`: the admin API adds and removes routes;
  a viewer can only read them.
- `admin.auth` is a value of its own, with the same keys as `output_auth`. Its `scheme` and the
  scheme's keys are under both `auth` (the admin listener's) and `output_auth` on this page's
  sibling [Security][security].
- With `allowed_roots` empty the process logs a warning at start: a route added here may read
  and write any path the process can, so the admin credential equals shell access. Set
  `allowed_roots` on a box where the admin listener reaches other people.
- Bind the admin listener to `127.0.0.1` or a management network, never `0.0.0.0` on a box with a
  public media port, unless a firewall in front already restricts it.

## Endpoints

Every endpoint answers JSON and requires the admin login. Without it: `401` with a
`WWW-Authenticate` header for Basic or Digest, or a bare `401` for Bearer (a missing token gets
no header).

| Method | Path | What it does |
|---|---|---|
| `GET` | `/admin/routes` | Every route and its status, in one list. |
| `GET` | `/admin/routes/{name}` | One route, or `404`. |
| `POST` | `/admin/routes` | Add a route. Body: the same route JSON a configuration file's `routes[]` entry uses. `201` with the status; `409` if the name exists (the old route is left as it was); `400` if the body is malformed, has an unknown key, carries a secret placeholder or fails validation. |
| `DELETE` | `/admin/routes/{name}` | Remove a route: `204`, or `404` if unknown. New requests for the name get `404` at once; a request already being served (an open LL-HLS long poll) completes; every other route keeps serving. |
| `POST` | `/admin/reload` | Re-read the configuration file the process was started with and converge. `200` with the summary; `400` if the file cannot be parsed or fails validation, and every running route is left as it was. |

Every change is checked before it is applied: a route that is malformed or cannot be built never
leaves the origin half-changed.

## The status of a route

`GET /admin/routes` returns a list of these; `GET /admin/routes/{name}` and the `POST` answer
return one. It holds no secret: of an input only the kind, a push URL as
`scheme://host[:port]/<redacted>`, a passphrase, a login and a plug-in's `params` as `***`.
It is an answer, not a configuration.

```json response
{
  "name": "cam1",
  "input_kind": "file",
  "outputs": ["llhls"],
  "health": "live",
  "output_error": null,
  "ts_hls_idr": null,
  "created_at_unix_nanos": 1798310794083383000,
  "push_outputs": [],
  "recording_error": null,
  "source_error": null
}
```

| Field | What it says |
|---|---|
| `name` | The served name. |
| `input_kind` | The input type: `rtsp`, `rtp`, `ts_udp`, `ts_http`, `hls_pull`, `dash_pull`, `smooth_pull`, `rtmp`, `srt`, `whip`, `file`, `dashif_ingest`, `dashif_interface2`, `custom`. |
| `outputs` | The configured outputs, without secrets. |
| `health` | `connecting` before the first connection; `live` while the source delivers; `reconnecting` between attempts; `failed` when it stopped trying (a refused login, a wrong RTSP path); `ended` when a finite source finished and its media is kept. |
| `output_error` | Why an output failed (HEVC on `ts_hls`, a WHEP address that cannot be bound), `null` while it is healthy. |
| `ts_hls_idr` | `"fell_back"` or `"awaiting"` once a `ts_hls` output waited past its IDR bound; `null` while IDR-aligned. |
| `created_at_unix_nanos` | When the route's serving state was created. The same value before and after a reload means the route was not restarted. |
| `push_outputs` | One entry per push output, in configuration order: `output`, `kind`, `state`, `units_sent`, `units_dropped`, `bytes_sent`, `reconnects`, `last_error`. Empty without push outputs. |
| `recording_error` | Why a route (or a programme of it) is served and not recorded: its DVR archive could not be read; `null` when recorded or no DVR. |
| `source_error` | Why the last attempt to open the source failed; `null` once it delivers. |

## Examples

Start the server from the JSON above with `--config admin.json`. A login is set as Bearer:

```console
$ curl -s -H 'Authorization: Bearer admin-secret' http://127.0.0.1:9090/admin/routes
[{"name":"cam1","input_kind":"file","outputs":["llhls"],"health":"live","output_error":null,"ts_hls_idr":null,"created_at_unix_nanos":1798310794083383000,"push_outputs":[],"recording_error":null,"source_error":null}]
```

```console
$ curl -s -H 'Authorization: Bearer admin-secret' http://127.0.0.1:9090/admin/routes/cam1
{"name":"cam1","input_kind":"file","outputs":["llhls"],"health":"live","output_error":null,"ts_hls_idr":null,"created_at_unix_nanos":1798310794083383000,"push_outputs":[],"recording_error":null,"source_error":null}
```

```console
$ curl -s -i http://127.0.0.1:9090/admin/routes
HTTP/1.1 401 Unauthorized
www-authenticate: Bearer
```

Add a route without restarting anything; the other routes keep serving:

```console
$ curl -s -w '\\n%{http_code}\\n' -X POST -H 'Authorization: Bearer admin-secret' \
    -H 'Content-Type: application/json' \
    -d '{"name":"cam2","input":{"type":"file","path":"fixtures/ts/h264-aac.ts"},"outputs":["llhls"]}' \
    http://127.0.0.1:9090/admin/routes
{"name":"cam2","input_kind":"file","outputs":["llhls"],"health":"connecting","output_error":null,"ts_hls_idr":null,"created_at_unix_nanos":1798310799095918000,"push_outputs":[],"recording_error":null,"source_error":null}
201
```

The same name again is `409`:

```console
$ curl -s -w '\\n%{http_code}\\n' -X POST -H 'Authorization: Bearer admin-secret' \
    -H 'Content-Type: application/json' -d '{"name":"cam2","input":{"type":"file","path":"fixtures/ts/h264-aac.ts"}}' \
    http://127.0.0.1:9090/admin/routes
{"error":"route \\"cam2\\" already exists"}
409
```

A misspelt key is `400`; the message names the key and its place:

```console
$ curl -s -w '\\n%{http_code}\\n' -X POST -H 'Authorization: Bearer admin-secret' \
    -H 'Content-Type: application/json' -d '{"name":"cam3","input":{"type":"file","pth":"x"}}' \
    http://127.0.0.1:9090/admin/routes
{"error":"unknown key `input.pth`: did you mean `path`?"}
400
```

Remove it (`204`, no body):

```console
$ curl -s -o /dev/null -w '%{http_code}\\n' -X DELETE -H 'Authorization: Bearer admin-secret' \
    http://127.0.0.1:9090/admin/routes/cam2
204
```

Reload the file; each name is in exactly one of four lists:

```console
$ curl -s -X POST -H 'Authorization: Bearer admin-secret' http://127.0.0.1:9090/admin/reload
{"added":[],"removed":[],"changed":[],"unchanged":["cam1"]}
```

A name in `unchanged` was not restarted: its viewers stay. A name in `changed` is restarted
(stop the old route, start the new one). `POST /admin/reload` needs a file: a server started with
`--config <FILE>` has one; one started from a `Config` in code has none and answers with a clear
error. Add, remove and list still work there.

## A route read back

The status shows a push URL as `scheme://host[:port]/<redacted>`, a passphrase, a push login and
a plug-in's `params` as `***`. A route sent back with a placeholder instead of a secret is
refused with `400`: read a route here to see its status, not to copy and re-post it.

[configuration]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/CONFIGURATION.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/README.md
[getting_started]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/GETTING-STARTED.md
[inputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md
[outputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md
[production]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md
[recording]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md
[security]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md
[standards]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/STANDARDS.md
