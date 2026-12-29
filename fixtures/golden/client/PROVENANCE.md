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

### Added scenarios: a server that answers and closes at once (#5315)

The sections from `## rtmp: error status then close, answer and close in one read` to the end
were recorded from the RTSP and RTMP sources before the move onto the engines, at commit
`d42a6c048`, with the same command (`REGENERATE_CLIENT_SESSIONS=1`, `--all-features`). They
record a server that sends its answer and closes the connection: the answer and the close in
one read, and the close reported in a call of its own afterwards; for RTSP 1.0 and 2.0 a 401
Basic (credentials right, wrong, absent), a 404 and a 302 on DESCRIBE, a 200 with a short body, a
200 to SETUP and a 200 to PLAY; for RTMP an error status. A 1.0 close after a partial message is
a plain close, with no `InputTruncated` damage report; the RTSP 2.0 engine reports it, as before.
## `rtp-sessions.txt`

What the UDP, RTP and RTP-with-SDP sources of `broadcast-client` did at every step of scripted
sessions, before the RTP reception moved to `rtp_packet::Ingest` and the SDP media-section reading
moved to `transmux` (#5338). Recorded from commit `3a14a5d7c` with `REGENERATE_RTP_SESSIONS=1
cargo test -p broadcast-client --all-features --locked --test it rtp_sessions::recorded` (refuses
to write in CI). Each section is one session: `@<microseconds> <action>` for actions the session
gave the host, `@<microseconds> <event>` for events, and the final datagram counters and payload
byte count. The packets are synthesized TS packets and RTP packets with H.264 and AAC payloads; the
RTSP section uses the real `ts/h264-aac.ts` capture through the RTSP test harness. The file is a
stability record: it must pass unmodified across the move.
## `pull-sessions.txt`

What the DASH and Smooth pulls of `broadcast-client` did at every step of scripted sessions, before
the three pulls (HLS, DASH, Smooth) share one response handling (#5338, #5343). Recorded from the
code at commit `365769eaa` with `REGENERATE_PULL_SESSIONS=1 cargo test -p broadcast-client
--all-features --locked --test it pull_sessions::recorded` (refuses to write in CI). Each section
is one session: `@<microseconds> http` for a request the session gave the host, `close`, and `@<microseconds>
event` for events; runs of samples of one track are one line with the digest of their bodies. The
media is the real captures under `fixtures/dash/` and `fixtures/smooth/av/`; the answers are the
recorder's own scripted origin. The file is a stability record: it must pass unmodified across the
shared handling, except for differences that are improvements, each listed in its change.

### Differences after the shared handling (#5338, #5343)

The DASH sections are unchanged. The Smooth sections change where Smooth gains what HLS and DASH had
(#5343), in a commit of their own: a refused answer now reports `Event::ServerRefused` with its status
and wait as HLS and DASH do (two lines added, for the 429 and the 503 of the Smooth sections); a body over
the caller's limit is refused at its head or as soon as the limit is passed (`BodyTooLarge` once, with
`manifest.max_bytes` or `max_fragment_bytes`), a stalled body resumes with `Range`, and a 401 after a
request that carried credentials waits for new ones as in HLS and DASH (tests/it/smooth_pull.rs).
