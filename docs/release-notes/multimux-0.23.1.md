# multimux 0.23.1

_Released 2026-12-17._

## Security

**Upgrade if any route uses an encrypted SRT input or output, and rotate those passphrases.** multimux 0.22.0 through 0.23.0 build their SRT push outputs (caller and listener) and the SRT listener input on the `srt-runtime` tokio driver, which wrapped every refreshed stream key under a key derived from an empty passphrase and the Salt sent in clear. Anyone able to capture such a stream could decrypt all payload after the first key refresh, and an on-path attacker could inject a refreshed key the route would accept; a libsrt peer refused the refreshed key and stopped receiving. The same `srt-runtime` release also stops a refused refresh from falling back to cleartext and stops a late key confirmation from overwriting the key in use (silent corruption). The fixes are in `srt-runtime` 0.14.1 (#5007, #5011, #5014), which this release requires; no multimux configuration changes.

The HTTP origin is hardened against connection-exhaustion attacks (#4953, #4954):

- A stream reset by the client before its response existed (for example during a blocking playlist reload) stayed counted as open, so an HTTP/2 connection never reached its idle close and kept its slots. Reset streams are now released, idleness means zero open streams for the whole interval, a connection with no streams is closed with GOAWAY even while it answers PINGs, and shutdown force-closes connections still open at the drain deadline.
- The protocol sniff is bounded as a whole: a peer that sends a partial HTTP/2 preface (`PRI *`) and stops is closed at the header-read deadline, and the sniff backs off instead of spinning on a readable socket.
- A stalled response ends its connection at `idle_write_timeout_secs`, and a peer's request budget is taken before a global permit, so one peer flooding past its share no longer starves the others.
- `max_concurrent_requests_per_ip` caps one client address (IPv6 by /64). It is opt-in so existing configurations start unchanged; **set it when viewers reach the origin directly**, because otherwise one address can hold the whole request pool. Behind a CDN or proxy every viewer shares the proxy's address, so leave it unset there.

## Highlights

- **DASH-IF Live Media Ingest.** A `dashif_interface2` input receives DASH or HLS objects a source PUTs, POSTs and DELETEs, and serves them back on the same listener, including an object whose upload is still arriving. A `dashif_push` output uploads a route as HLS (or, with `"manifest": "dash"`, as a DASH MPD) to an Interface-2 receiver, and `dashif_cmaf_push` sends the route's tracks as CMAF to an Interface-1 receiver, with `Streams(<id>.<ext>)` naming by default (which livesim2's `cmaf-ingest-receiver` accepts), key-frame starts, filled video gaps labelled `slat` and `lmsg` on the last segment. Every protocol rule lives in `dash-runtime`; multimux only reads heads and bounded bodies.
- **Enhanced RTMP.** RTMP push states the E-RTMP codecs it can send and sends a codec or a further track only when the server offered it; a server that states nothing (mediamtx among them) gets the legacy AVC and AAC tracks, and every track left out is named by `RtmpTransport::dropped_tracks`. RTMP ingest states `Multitrack`, `ModEx` and `TimestampNanoOffset`.
- **LL-HLS.** Segments are served as the exact concatenation of their parts (`transmux` #4970), so the origin goldens change in measured bitrate and digest but not in part or segment counts.
- SRT callers end cleanly when the listener closes, and a refused datagram no longer fails a later reconnect (#4964, #4975).

## Upgrading

`MultimuxError::config_invalid` takes `impl Into<String>`: drop a trailing `.into()` on the reason (`multimux-cli` 0.21.1 does). This is the one technically breaking change; it ships as a patch under the workspace's 0.x policy.

## Changes in detail

### Security

- **Security (high), through `srt-runtime` (#4998):** SRT push outputs (caller and listener) and the SRT listener input protected every refreshed stream key with no secret, in every multimux release built on `srt-runtime` 0.13.0 or later. The refreshed SEK was wrapped under a KEK derived from an empty passphrase and the Salt the KMREQ carries in clear, so anyone able to capture the UDP stream could decrypt all payload sent after the first key refresh, and an on-path attacker could inject a refreshed key our side would accept; a libsrt peer refused the refreshed key and stopped receiving. The fix is in `srt-runtime`; no multimux configuration changes. Rotate passphrases used on SRT routes that ran long enough to refresh their key.

### Changed

- Technically breaking: `MultimuxError::config_invalid` takes the reason as `impl Into<String>` instead of `String`, so a caller passes a `&str` directly. A call that wrote `"...".into()` no longer infers its target type and must drop the `.into()` (`multimux-cli` 0.21.1 does).
- LL-HLS origin goldens re-pinned for segments served as the exact concatenation of their parts: measured average bitrate and digest change, part and segment counts do not (#4970).
- HLS pull and Interface-2 outputs use `broadcast_hls::SharedMap` for `EXT-X-MAP`, so a large init-section reference is not copied into every segment (#4938).
- All listeners now take one `ServeConfig` built from the caller's `HttpLimits`; the admin-configured and plain origins (and the admin listener itself) can no longer apply different h2 idle, first-byte or idle-write deadlines. The per-IP request share is opt-in: `max_concurrent_requests_per_ip` absent (the default) means no per-IP cap, so previously valid configs start unchanged; when set it is validated (positive, no greater than `max_concurrent_requests`). Operators whose viewers reach the origin directly should set it, since one IP can otherwise hold the whole pool; behind a CDN or proxy every viewer shares the proxy's IP (#4953, #4954).
- A stream the client resets before its response exists (for example during a blocking reload) no longer stays counted as open, so the h2 idle close still fires; shutdown again force-closes connections still open at the drain deadline instead of waiting for every download to finish (#4954).
- h2 idleness means zero open streams for the whole interval: an in-progress response keeps the connection alive, and a connection with no streams is closed with GOAWAY (#4954).
- A peer's request budget is acquired before a global permit, so a peer flooding past its share no longer makes other peers wait for global permits held by shed requests; IPv6 peers are keyed by their /64 prefix and the per-peer share is validated against the global bound (#4953).
- The protocol sniff backs off between non-consuming peeks instead of busy-spinning on a readable socket, and an h2 connection with no active stream is closed at the caller's `h2_idle_timeout_secs` even while it answers PINGs (#4954).
- The origin bounds the entire protocol sniff, including a partial HTTP/2 preface, not just the first byte; a peer that stops after `PRI *` is closed at the caller's header-read deadline (#4954).
- The idle-write deadline is built by one request-budget constructor used by the plain and admin-configured servers alike; a stalled response now ends its connection (resetting h2 streams and dropping pinned bodies), one peer IP is capped by `max_concurrent_requests_per_ip` when it is configured, and a fast response leaves no watchdog task behind (#4953). `idle_write_timeout_secs` and `max_concurrent_requests_per_ip` are validated configuration values.
- The catch-up end-to-end seam test closes the archive before comparing the full and `window_secs` playlists, so a busy runner cannot move the live edge between the two requests; the failure now names whether the edge or the segment count was wrong.
- The publishing point, auth, object cap and body deadline of both DASH-IF inputs are validated by one function.
- RTMP push states the Enhanced RTMP codecs it can send in `connect` and sends a codec, or a further track, only when the server's `_result` offered it: a server that states nothing (mediamtx among them) gets the legacy AVC and AAC tracks, each other track is left out and named by `RtmpTransport::dropped_tracks` (`DroppedTrack`) and a warning, and `RtmpProtocolError::NotOffered` fails the push only when no track is left. A video track's `colorInfo` goes out before its first frame. RTMP ingest states `*: CanForward`, `Multitrack`, `ModEx` and `TimestampNanoOffset` (#4534). The push and ingest do not act on a reconnect request, so neither states `Reconnect`.

### Added

- `dashif_interface2` input: the receiving entity of DASH-IF Live Media Ingest Interface-2 (#4538). It holds the DASH or HLS objects a source PUTs, POSTs and DELETEs under `publishing_point` and serves them back with GET and HEAD on the same listener; the route has `"outputs": []`. Every rule and status is `dash_runtime::ingest::interface2::receiver`'s; this crate reads the head and a bounded body and writes the answer. `on_full`, `max_stored_objects` and `max_stored_bytes` bound the store.
- `dashif_push` output: uploads the route's fMP4 segments as an HLS presentation to an Interface-2 receiver through `dash_runtime::ingest::interface2::sender` (#4538); `"manifest": "dash"` uploads a DASH MPD instead (#4880); `auth` and `client_certificate` (PEM files) authenticate it (DASH-IF ingest §5.2 items 6-7), and a stopping output ends the stream and drains.
- The `dashif_interface2` input answers wrong write credentials with `403` (§5.3 item 4), serves reads behind the route's `output_auth`, sends `X-Content-Type-Options: nosniff` and the engine's media type only, charges bodies in flight to `max_in_flight_bytes` (503 over it), answers a stalled body with `400`, and serves an object while its upload is still arriving (#4881).
- `dashif_cmaf_push` output: the route's tracks as CMAF tracks to a DASH-IF Interface-1 receiver through `dash_runtime::ingest::cmaf_source` (#4882), `"naming": "manifest"` or `"streams"` (`Streams(<id>.<ext>)`, §6.2 items 2 and 9); a lagging cursor is a discontinuity and the route's track set is followed. The `dashif_interface2` input follows an upload through the engine (`Receiver::follow`), shares its bytes among readers and wakes only that upload's readers.
- `dashif_cmaf_push` after the third ingest review (#4882): the session starts with a CMAF header, the default naming is `Streams(<id>.<ext>)` (§6.2 items 2 and 9) and livesim2's `cmaf-ingest-receiver` takes it, checked in CI with its log read for errors and what it stored decoded by FFmpeg; under `naming: manifest` every track's objects are named by the one template pair `$RepresentationID$/init.mp4` and `$RepresentationID$/$Number$.m4s` (§6.2 items 16b-c), which our strict Interface-1 receiver accepts but livesim2 v1.15.3 does not with video and audio together; a writer hand-off, including lost hand-off markers, reaches the producer as a discontinuity, each video track starts on a key frame, lost video up to 10 s is filled with the last picture and labelled `slat`, a source discontinuity is passed on, media time counts from the Unix epoch, a refused CMAF header is logged as an error (`TrackFailed`), and a stopping output sends each track's last segment (`lmsg`). A reader of a `dashif_interface2` upload that a second upload replaces is ended at once.

### Fixed

- RTSP push tests against mediamtx no longer fail when its external process starts slowly or exits after losing an ephemeral port: the helper detects the dead process, retries on fresh ports, waits for the server's own listener log, and runs the mediamtx-backed tests one at a time (#5005).
- A refused datagram held on a connection (#4964) is cleared when a datagram later arrives on that connection, so a peer that refused one early datagram (a handshake sent before its listener bound) and then answered no longer fails a reconnect without a `Close`. A later successful send does not clear it: the send after a reported ICMP error succeeds even while the peer is still gone (#4975).
- `dashif_cmaf_push` no longer occasionally sends livesim2's `cmaf-ingest-receiver` two audio segments it numbers the same after the file input loops (through `dash-runtime`'s `CmafSource`, #4976).
- An SRT caller whose listener shuts down cleanly now ends `Ok(())` even when the listener's already-closed port refused one of its last datagrams: a refused datagram send or read counts against the attempt only while the session keeps that connection, so the session's own clean close is no longer turned into `Connection refused`, and a refused read no longer ends the datagram receive task, so the datagram behind it (Linux reports the refusal on the next `recv`, ahead of queued data) still reaches the session. A refused send or read on a connection the session has not closed still fails the attempt (#4964).

---

Published from tag `multimux-v0.23.1`.
