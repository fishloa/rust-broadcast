# PROVENANCE

## `engines-sessions.txt`

What the RTSP (1.0 and 2.0) and RTMP sources of `broadcast-client` did at every step of real
sessions, before those sources moved onto the shared engines (`rtsp_runtime::v1::Client`,
`rtsp_runtime::v2::Client`, `rtmp_runtime::engine::Client`). Recorded from the code at commit
`2c8826a5f` with `REGENERATE_CLIENT_SESSIONS=1 cargo test -p broadcast-client --all-features
--locked --test it engine_sessions` (refuses to write in CI). Each line is `@<microseconds>
<what>`: an action the session gave the host at its clock (the bytes of `Send`, masked for the
random parts of a Digest authorization), an event it told, or an event the host reported to it.

The media is the real `fixtures/ts/h264-aac.ts` capture packetised by the RTSP test harness, and
`fixtures/flv/av.flv` for RTMP; the SDPs and the answers are the harness's own scripted server.
The file is a stability record, not an oracle: a diff means the source changed and needs its own
reason in the change that makes it. It must pass unmodified across the move onto the engines
except for differences that are improvements, each one listed in the pull request with a reason.

### Differences after the move onto the shared engines (#5315)

Two differences, both improvements, from moving `source/rtsp.rs` onto `rtsp_runtime::v1::Client`
and `rtsp_runtime::v2::Client`:

- RTSP 1.0 keep-alive: the v1 engine arms a session-timeout timer of its own (`Session` `timeout=`,
  RFC 2326 §12.37), so a `WakeAt` is also armed at the last answer plus the session timeout
  (84 s in "reconnect attempts with backoff, then a server that answers"); it only re-arms (the
  keep-alive answer at 60 s moved it), the bytes and events are the same.
- RTSP 2.0, a 401 answered once credentials are set: the engine's `set_credentials` lets the
  next DESCRIBE carry the `Authorization` at once, instead of first sending it without and then
  replaying it (one request fewer in "401 Digest on DESCRIBE, then success with credentials").
