# multimux: recording

[multimux README][crate-readme] · [docs.rs](https://docs.rs/multimux) · Other pages: [Getting started][getting_started] · [Configuration][configuration] · [Inputs][inputs] · [Outputs][outputs] · [Security][security] · [Admin API][admin_api] · **Recording** · [Production][production] · [Standards][standards]

After this page you can keep what a route receives on disk, serve it again as catch-up and VOD,
keep the disk within a bound, and know what happens when the disk or a file fails.

## Turn it on

Recording is the route's `dvr` block, off by default. It needs an `archive_root` and at least
one retention limit. To serve the recording, name the `catchup` output too.

```json
{
  "bind": "127.0.0.1:18084",
  "routes": [
    {
      "name": "cam1",
      "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" },
      "outputs": ["llhls", "catchup"],
      "dvr": { "enabled": true, "archive_root": "recordings", "retention_periods": 8 }
    }
  ]
}
```

### `dvr`

The keys of a route's `dvr` object:

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Record this route to disk. |
| `archive_root` | none | Directory under which `<route>/` is created. Required when enabled. |
| `period_duration_secs` | `10800` | Length of one period, in seconds. `0` never rolls on time. |
| `retention_periods` | `0` | Keep at most this many closed periods; `0` unlimited. |
| `retention_bytes` | `0` | Keep at most this many bytes over every period; `0` unlimited. |
| `overrun` | `"gap"` | What happens when the live ring evicts a segment the recorder has not read yet: `"gap"` records a hole and keeps live output; `"stall"` blocks live publication until the recorder catches up (lossless, but a slow disk stalls every viewer, and a pin expired by the safety valve loses what it held, counted as `multimux_dvr_pin_rearmed_total`); `"terminate"` stops recording and keeps the files. |
| `dvb_service_id` | none | The service whose EPG present event rolls a period and marks an `EXT-X-DATERANGE`; on a multi-programme stream, also the programme of the default archive. |
| `store_retries` | `3` | How many times a segment whose write failed is retried before it is dropped as a counted gap. |
| `index_cache_entries` | `4096` | Most period playlists one catch-up reader keeps parsed. |
| `index_cache_segments` | `65536` | Most segments those playlists hold in total. |
| `lock_retry_first_ms` | `250` | First wait of a recorder whose archive directory another recorder holds; doubles per refusal. |
| `lock_retry_max_ms` | `30000` | Longest such wait. |
| `final_poll_attempts` | `2` | Final polls a recorder gets when its programme ends (a reconnect, a removed route, shutdown) before what it could not archive is counted lost. `0` archives nothing more. |
| `catchup_concurrent_scans` | `4` | Catch-up archive reads the route runs on the blocking pool at once; at least 1. |
| `max_queued_inits` | `64` | Init generations a recorder keeps queued while it is not polling (a stalled disk); older ones are dropped and counted. |
| `max_playlist_bytes` | `4194304` | Most bytes one period's playlist may reach: the recorder rolls the period before it would pass it, and the catch-up reader refuses a longer file. |

A route naming `catchup` without `dvr.enabled: true`
is refused when the configuration loads; so is an enabled `dvr` with neither `retention_periods`
nor `retention_bytes`.

## Disk layout

One directory per route (and per programme of a multi-programme stream), one period per file
pair: the media file (`pN.m4s` for fMP4, `pN.ts` for MPEG-TS) and its index playlist
(`pN.m3u8`).

```text
recordings/
└── cam1/
    ├── p0.m4s      init at the head, then fragments
    ├── p0.m3u8     a playlist with EXT-X-BYTERANGE
    ├── p1.m4s
    ├── p1.m3u8
    └── .lock       held by the recorder
```

```console
$ ls recordings/cam1
p0.m3u8  p0.m4s
```

```console
$ head -12 recordings/cam1/p0.m3u8
#EXTM3U
#EXT-X-VERSION:6
#EXT-X-TARGETDURATION:4
#EXT-X-MEDIA-SEQUENCE:1
#EXT-X-PLAYLIST-TYPE:EVENT
#EXT-X-RUSTBROADCAST-ARCHIVE:VERSION=2,CONTAINER=FMP4,PERIOD=0,DISCONTINUITIES=0
#EXT-X-RUSTBROADCAST-TIMING:SEQ=1,DTS=0,DUR=4000000000,TIMESCALE=1000000000
#EXT-X-MAP:URI="p0.m4s",BYTERANGE="1107@0"
#EXT-X-PROGRAM-DATE-TIME:2026-12-26T18:46:41.484Z
#EXTINF:4,
#EXT-X-BYTERANGE:83386@1107
p0.m4s
```

- Each period holds exactly one init segment, at the head of its media file and named by one
  `EXT-X-MAP` with a byte range, so a raw period file plays on its own (init then fragments). A
  TS period is concatenable 188-byte packets.
- The playlist is a standard `PLAYLIST-TYPE:EVENT` media playlist, one segment record appended
  at a time, closed with `ENDLIST`. Any HLS tool reads it. Two vendor tags carry the exact
  timing of each segment; a programme boundary from the EPG's present event is an
  `EXT-X-DATERANGE`.
- Archives written by multimux 0.20 and earlier (`pN.idx` files) are not readable.

A new period starts when recording starts, when the open period has lasted
`period_duration_secs` (default 10800 s, 3 hours), when the fMP4 init changes, when the tracked
service's EPG present event changes (`dvb_service_id`), when the byte budget would be passed,
or at a sequence gap. The 3 hours of `period_duration_secs` keeps a feature film in one file.

## Multi-programme streams

On a TS input that carries more than one programme, each programme records into its own
archive:

- With `dvb_service_id` set, the programme whose `program_number` is that service id records
  into `<archive_root>/<route>/`, wherever it sits in the PAT.
- Every other programme records into `<archive_root>/<route>@<program_number>/`, the DVB
  `service_id` in decimal (`news@1538`). A non-default programme without a `program_number` is
  not recorded.
- Without `dvb_service_id`, the default archive holds the programme only while the input carries
  one programme; once a second appears, every numbered programme moves to its own archive.

A route name cannot contain `@`, so a programme archive never collides with a route's. Each
archive has its own lock, sequence numbering and retention: `retention_periods` and
`retention_bytes` bound each programme archive separately, so a route can use its number of
programmes times `retention_bytes`.

## Retention

- `retention_periods`: keep at most this many closed periods (0 = unlimited).
- `retention_bytes`: keep at most this many bytes over every period, the open one included
  (0 = unlimited).
- Retention works in whole periods: a truncation costs up to one period. The playlist of an
  evicted period is removed before its media file.
- `period_duration_secs` may be `0` (never roll on time) only when `dvb_service_id` or
  `retention_bytes` bounds the period.

Recording drains its own cursor on the blocking pool; it never holds a lock the live path needs
and never disturbs live output.

## Serve it again: catch-up and VOD

The `catchup` output serves the archive under the route:

| Address | What it is |
|---|---|
| `GET /{name}/catchup.m3u8` | The archive plus the live tail since it was last written, one sequence. `?window_secs=N` bounds it to the last N seconds. |
| `GET /{name}/vod/p{K}.m3u8` | One period as a playlist. |
| `GET /{name}/catchup/seg-{seq}.{ext}` | A segment the playlists name. |
| `GET /{name}/catchup/init-p{K}.mp4` | The init segment of period K. |

Each takes `?program=<program_number>` to read one programme's archive (see
[Outputs][outputs]).
Catch-up shares `output_auth` with every other output. A `request_timeout_secs` and
`max_concurrent_warms_per_route` limit how many archives are prepared at once.

## After a crash or a restart

- A recorder holds a lock on its archive directory (`.lock`). A second process that tries the
  same archive waits `lock_retry_first_ms`, doubling to `lock_retry_max_ms`, pinning nothing so
  live output is not stalled.
- A restarted route numbers its segments above everything its archive holds, so the new
  recording follows the old one without a gap or a clash.
- If an archive cannot be read when the route starts (a disk fault, wrong permissions, a
  damaged newest playlist, a newer format), that programme is served live and not recorded; the
  route's other programmes are recorded and other routes are not affected. The archive is left
  as it is: not pruned, not restarted from zero. This is logged as an error, shown by
  `multimux_dvr_archive_unreadable{route}`, by `recording_error` in the admin route status and in
  the body of `/readyz` (the status of `/readyz` itself follows live serving). The archives are
  read again at the same pace; when one can be read, the source is opened again (viewers see
  one discontinuity) and recording continues above what the archive holds. Meanwhile catch-up
  serves what can be read, without the live tail.
- A recorder that cannot be created while the route runs (a directory that cannot be made,
  locked or listed) is the same state: `multimux_dvr_recorder_uncreatable{route}`,
  `recording_error`, `/readyz`; it is tried again, and recording then continues above what the
  archive holds.
- One damaged archive does not stop the origin from starting: the route is served live and not
  recorded until the archive can be read. A mistake in the configuration still stops the start.

A DVR with `overrun: "gap"` loses what the live ring evicted before the recorder read it; those
segments are counted by `multimux_dvr_gap_segments_total{route}`. A recorder whose state was
suspect after a failed write stops for that route and is counted by `multimux_dvr_failed_total{route}`.

[admin_api]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md
[configuration]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/CONFIGURATION.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/README.md
[getting_started]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/GETTING-STARTED.md
[inputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md
[outputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md
[production]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md
[security]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md
[standards]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/STANDARDS.md
