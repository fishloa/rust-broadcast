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
