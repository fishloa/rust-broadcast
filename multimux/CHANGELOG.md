# Changelog

## [Unreleased]
### Fixed

- The admin API no longer shuts the origin down when its Ctrl-C/SIGTERM watcher ends without a signal: a handler that could not be installed, or a watcher that failed, made both listeners close while the origin was still running and reset the requests in flight (#5395).

### Documentation

- Links between the pages of the documentation stay on docs.rs (#5417).

## [0.25.0] - 2027-01-01
### Fixed

- The MPD of a `dash` or `ll_dash` route states every segment as it is, in a `SegmentTimeline` addressed by `$Number$`: `S@t` where the track's samples start (the earliest presentation time), `S@d` how long they last, `startNumber` the oldest segment of the Period. It used to give every segment the target duration, so a stream with a key frame every 5 s and a 2 s target had HLS segments of 5 s and MPD segments of 2 s, and dash.js and Shaka Player stalled or asked for segments that did not exist (#5385). Every `dash` MPD changes in form.
- Until a Period has a closed segment the MPD states none of it (it used to name segments by `@duration` that might not exist); a track without a sample in the Period has no `AdaptationSet` there; `publishTime` is when the MPD is rendered; the `ll_dash` MPD lists the segment being cut, last, as long as it already holds (at least the target), under the init generation it is cut under.
- After an outage of the source a `dash` or `ll_dash` Period starts where its media does, later by the time for which nothing came. While only the picture or only the sound is lost, the list of every track goes on without a break, and a segment that holds nothing of the track asked for is answered with a fragment that says so; it had neither `moof` nor `mdat`.
- A route replaced by a reload or reconnect continues from the real end of the last segment, not from the number of segments times the target, so the Periods of the old and the new run no longer overlap.
- LL-HLS over a loss of the video, of the sound or of both: playback goes on with what the source still delivers, and with both when they are back; every part stays within PART-TARGET and every segment within TARGETDURATION. For RTSP, RTP, MPEG-TS over UDP or HTTP, RTMP, SRT and WHIP inputs the parts go on without the video after three part targets of silence; for pulled inputs and files they come when the video is back (#5267, #5310).
- `program_date_time = "arrival"`: the audio and subtitle playlists of a programme have the dates of the main playlist for the same media. They were about half a second apart, and hls.js played sound and picture that far apart (#5267).
- `dashif_push` uploads nothing for a segment without bytes (time the source did not deliver); it was an empty `segment-N.m4s`. The next segment carries the timeline break.
- An `rtsp` input with `rtsp_version: "auto"` against a server that resets the connection on the RTSP 2.0 probe no longer ends with `rtsp stream read: Connection reset by peer` when the later 1.0 connection ends: the error of the probe's connection is not kept for the next one.
- A slow connect (over the probe's 2 s) no longer plays an RTSP 2.0 server in 1.0 with the reason `the server did not answer the probe`.
- A UDP, RTP or SRT connection whose reader ended with a socket error is let go as a closed one is: its reader is waited for, so the same port can be bound again at once.
- A TS-over-UDP, RTP or SRT input whose connection ended while the session asked for a new one at once (no media within `ingest_connect_timeout_secs` although datagrams arrived, or a stall) failed with `udp bind ...: Address already in use`, because the host still held the old socket in its reader task when it bound the new one; the route lost that attempt and its first picture each time (#5384). A closed connection now releases its socket before the next action runs.
- An `rtsp` input with `rtsp_version: "auto"` plays against a server that does not answer the RTSP 2.0 probe (mediamtx closes the connection): the one more connection costs no failed attempt, and the handshake time starts with it (#5383). `broadcast-client` no longer reports the probe's connection as `Event::ConnectionLost`, and a connection that never stood (refused connect, failed lookup, refused certificate) says nothing about the version: no second connection, the error at once.
- The first TLS connection to a server outside the configured roots, by an HTTP pull or push or an `rtsps://` input, no longer blocks the runtime's other tasks while the operating system checks the certificate (one admin request waited 5.6 s behind it on macOS) (#5370).
- A WHEP answer refused by a limit (`413` body too large, `408` timeout, `503` over the concurrency cap) carries the `Access-Control-*` headers, as the WHIP one does, so a cross-origin browser player can read it.
- Encrypted connections use rustls 0.23.49, still with *ring* (#5317). rustls prefers P-384 for the key exchange since 0.23.48, so the first connection to a server that takes only X25519 or P-256 costs one more round trip.
- The audio, subtitle and I-frame playlists count the time a request waited for the route against their blocking-reload wait, as the media playlist does (a request held for most of the wait was answered after nearly twice the bound); the four playlist handlers share one `serve_playlist` (#5347).
- A WebRTC session (WHIP publisher or WHEP viewer) no longer ends on the first datagram that fails handling before the DTLS handshake: an unauthenticated stray is logged and skipped, and the establish timeout reaps a session that never handshakes (WHIP already did; WHEP ended at once).
- The WebRTC session wake is a stored permit: a `DELETE` (or a trickle) that lands between the loop's check and its wait is no longer lost; the session ends at once.
- Sound and picture are in step from the first second and stay so (#5339, #5310, #5298, in `media-plane`). A broadcast whose sound runs behind its picture, as most do, was served out of step by that much for as long as the route ran: 0.5 to 1.2 s on real recordings, in fMP4 and TS-HLS. After a jump of the source's clock, a stretch missing from one track or a track that was replaced, the two could be seconds or more apart, most of all with audio in a rendition of its own. In fMP4 the sound from before the first picture is not served; in TS-HLS it comes before the picture.
- An RTMP or RTSP push now notices a peer that stopped reading within its write bound (`PUSH_FLUSH_TIMEOUT`, 10 s) on Linux too. The push sockets carried no `TCP_NOTSENT_LOWAT` bound, so the kernel's autotuned send buffer (megabytes on loopback) had to drain first and a stalled peer went unnoticed for minutes; they now carry the same bound as the origin's connections (`TCP_NOTSENT_LOWAT`, 128 KiB). On Linux a stalled RTMP push now reconnects about 22 s after the peer stops reading.
- An `rtsps://` or `https://` source whose server accepts the TCP connection and then never answers the TLS handshake is now given up at the `Timeouts::handshake` bound instead of `Timeouts::connect`: the pull host bounded the whole connect and TLS handshake together with `connect` (10 s, the config's `ingest_connect_timeout_secs`) although `handshake` is documented as the TLS bound (5 s on the profile default). `ingest_connect_timeout_secs` now bounds the transport connect alone; the TLS handshake that follows it is bounded by `Timeouts::handshake`.
- The DASH `emsg` boxes of a segment carry the event's time on the served timeline, not the source PTS: a playout whose source clock jumped, lost a stretch or reconnected, or whose PTS starts above zero, had its SCTE-35 cues fire late, early or never; in an HLS or DASH segment served with events the box now says where the event lies on the same timeline as the segment's samples and the MPD's Period start and `@presentationTimeOffset` (#5314). A segment whose timed events are left out because the segment's start on the trunk's timeline is unknown logs one warning instead of silently dropping them.
- Audio and video come back together after a source gave nothing of one of them for a while (#5260). After five lost video chunks of an HLS pull the audio was 22 s late for the rest of the route, on every output made of segments: LL-HLS, TS-HLS, DASH, LL-DASH, Smooth, catch-up and the CMAF push. HLS in fMP4, DASH, Smooth and DASH-IF ingest lost the time of a gap in either track; TS over any transport lost that of a gap in the audio. The two are together again about 2 s after the gap, for a lost video from the next key frame; gaps under 0.4 s are left as they were. The picture then on screen lasts for the time that was lost, so that segment, its part and `EXT-X-TARGETDURATION` are as long as the gap, as they were for a TS source; the part is then over `PART-TARGET`. DASH and LL-DASH open a new Period after such a segment, so a player that joins later finds the live edge (it asked for segments that did not exist yet). A route with its audio in separate renditions behaves as before (#5298).
- An LL-HLS or TS-HLS playlist that is first asked for when the source has run for longer than the segment ring begins without an `EXT-X-DISCONTINUITY` that marked nothing (#5254, in `hls-runtime`). Every source did it.
- `dash` and `ll_dash` play with sound (#5276). The segments of a route carry audio and video, the MPD described only the video, and browsers refuse such a segment (`audio object type 0x40 does not match`). Each audio and video track is now an `AdaptationSet` of its own, whose init and segments (`track-{id}-init-1-….mp4`, `track-{id}-seg-1-{N}.m4s`) are that track taken out of the shared segment when it is asked for. Nothing is cut or stored twice: at most 8 such segments are kept for each program, and HLS, Smooth, the DVR archive and the pushes are unchanged. `Representation@bandwidth` states the rate of the segments instead of `1`. A program with one track keeps its names. Played in dash.js 5.2.0 and Shaka Player 4.16.7 with audio and video, and in dash.js with sound alone, video alone and two languages.
- For operators: the reason a source fails, in the log and in `source_error`, no longer shows the login, path or query of its URL, a key or passphrase, or the address a redirect pointed to; a `ts_http` source logged its whole URL, so rotate a token that stood in one. Scheme, host, port and the cause (`tcp connect error: Connection refused`) are named (#5276).
- A refused RTSP login is named (#5276): a wrong password at a server that refuses it with a bare `401` (mediamtx, gortsplib) was logged as `no media within 10s`; it is `authentication error: the server refused the login: rtsp: 401 Unauthorized`, and the route stops retrying as it does for any other refused login. For every input: the admin route status has `source_error`, why the last attempt to open the source failed (`null` once it delivers), and `multimux_source_failures_total{route,cause}` counts those attempts (`login_refused`, `not_found`, `config`, `other`). The password is in none of them.
- `vod/p{N}.m3u8` lists addresses that answer (#5276). The playlist lies one level below the segments and inits it names, and named them as if it lay beside them (`vod/catchup/seg-1.m4s`, always 404); they are now `../catchup/seg-1.m4s` and `../catchup/init-p{N}.mp4`. `catchup.m3u8` is unchanged. A test fetches every address of every catch-up playlist while a period records, after it closed, after a pruned period and after a restart.
- `dashif_push` and `dashif_cmaf_push` no longer stop for good after one 401 or 403 (#5223). The output backs off under the push reconnect policy the RTSP, RTMP and SRT pushes use (1 s doubling to 30 s, for ever), then starts the session again with the init or CMAF headers, the manifest and current media, not the backlog; a 401 or 403 that keeps coming never makes it faster than that. The Interface-1 output logged nothing when it stopped. The stop is one `WARN` line with the status; if a policy limit is spent it gives up with one `WARN` line. Neither line carries a URL or credential.
- The RTMP push reads its connection (#5227): it answers the server's pings and acknowledgement window while it sends and while the source delivers nothing, so a server that drops silent publishers no longer drops it (19 pings, 0 answers, 4 connections in 40 s before). A server error status (`NetStream.Publish.BadName`, `NetConnection.Connect.Closed` and the like), an `_error` or a close ends the connection at once and goes through the push's reconnect policy; the log carries the server's code and description with the stream key and credentials removed, control characters stripped and at most 200 characters. A server that sends much while the push sends much no longer stalls both until the write timeout. `PushTransport::service` (new, defaults to never resolving) is the hook the push loop races against its wait; `RtmpPushError::Server` is new.
- DASH-IF ingest (Interface 1): an object over the size limit is answered `400` instead of `413`, as DASH-IF ingest v1.3 §5.3 item 5e requires for every case it does not name, with a log line that says the object was too large. Interface 2 did so already.
- DASH-IF ingest (Interface 1): an encoder that stops and starts again with another picture size, codec or track set plays on (#5224). It was locked out until the old settings returned: the changed header was refused with 400 for good, an added track never played, a removed one stayed in the master playlist. The first segment of the new presentation now starts a new session, as a new RTMP publisher does: a discontinuity, a new init segment, the media sequence numbers going on, the old segments still served, and catch-up recording going on. The old source must have been silent for three of its segments first, at least 10 s and at most 30 s (`DashifIngestRoute::with_takeover_timings`); a header that comes sooner is answered then. A running stream is not reset by a second sender, a repeated MPD, a late old header or an MPD with clashing URLs, and one that stalls goes on when its next segment starts where it stopped. While an upload of the running session is open a changed header is refused as before.
- A jump of a pulled source's timeline that the client reports is marked once in every output of the route (#5239): `EXT-X-DISCONTINUITY` in LL-HLS, TS-HLS, a separate audio playlist and catch-up, a new `Period` in DASH and LL-DASH. A DASH pull never marked one, and any pull missed one that took about as long as it was far. A new connection or a DASH Period whose timeline goes on, and a shorter gap, are not marked. The push outputs get the same report.
- With the `whip` or `whep` feature, a peer whose offer was accepted could abort the process with 780 KB of small DTLS fragments, and take a worker's CPU and memory with others (#5226, in `webrtc-runtime`, which now needs `rtc-*` 0.21.5). A WebRTC session reads DTLS handshake messages of up to 16 KiB, at most 512 DTLS datagrams before the handshake completes, and holds SRTP state for 64 SSRCs at a time; those the offer names (`a=ssrc`) always have a place, and packets of an SSRC without one, or of one that lost its place to another after 25 seconds of silence, are dropped with one warning a session.
- **Security:** `admin.allowed_roots` confines the `client_certificate` files of `dashif_push` and `dashif_cmaf_push` too, and is checked before anything of a route is touched (#5254). `POST /admin/routes` and a reload read the DVR archives of a route outside the roots, and pruned them to its retention limits, before they refused it.
- **Security:** the error for a `private_key_pem_file` that cannot be parsed no longer contains the key (#5254). A key file whose line breaks were lost was quoted whole, as a list of byte values, in the configuration error and so in the log and the admin API's answer.
- A WHEP output whose address cannot be bound (another process has the port) is tried again until it can be, paced by `reconnect_first_wait_secs`, `reconnect_max_wait_secs` and `reconnect_growth` like every other listener (#5254; `WhepRoute::with_reconnect`). It logged one error and never listened. Until then each failed attempt is a warning, the admin API's `output_error` says why, `multimux_whep_listening{route,listen}` is 0 and the body of `/readyz` has a line; the route's other outputs are not affected.
- A DVR recorder that cannot be created while the route runs (a directory that cannot be created, locked or listed) is shown and tried again (#5254). It was logged once and the programme was not recorded until its source reconnected. `recording_error`, the new gauge `multimux_dvr_recorder_uncreatable{route}` and the body of `/readyz` say so; it is tried between `lock_retry_first_ms` and `lock_retry_max_ms` apart, and once a recorder can be created the source is opened again and recorded above what the archive holds by then, so a disk that is mounted late is not recorded over from number 1.
- One damaged programme archive no longer stops the recording of the whole multi-programme route (#5254). The programme the directory belongs to (`<route>@<program_number>`) is served and not recorded until its archive can be read again; the other programmes are recorded, and `recording_error` names the damaged archive. When it can be read, the source is opened once and that programme is recorded above what its archive holds. A damaged default archive stops no programme of an input that carries several.
- One damaged DVR archive no longer stops the whole origin from starting (#5225). A newest period playlist that was unreadable, empty, foreign or of a newer version ended the process with exit code 1, and no other route was served. That route is now served live and not recorded, as after a recorder that cannot be created at run time; its archive is left as it is and read again (at `lock_retry_first_ms` to `lock_retry_max_ms`), and once it can be read the source is opened again and recording starts above what it holds. The admin API behaves the same for a route it adds or reloads: `POST /admin/routes` answers `201` with `recording_error` instead of `500`, and a reload no longer loses the changed routes it had already stopped. A mistake in the configuration still stops the start.
- With `admin.allowed_roots`, a path in a directory that does not exist yet inside a root (a disk that is not mounted) no longer stops the start; the route retries (#5225). A link to a missing target is judged by where it leads.
- A DVR route's archives are pruned to their retention limits after they were all read, so a damaged one is not pruned (#5225).
- A session that a reconnect replaced is freed (#5246). RTMP and WHIP publishers, and pulls started again by the supervisor, bind a new session each time; when they did so before a full window of new segments was cut, every old session stayed in memory in a chain: 8 MB for each reconnect of a 4 Mbit/s stream every 10 s, without end. An old session now stays as long as the DASH window lists one of its segments, and at most for one full window plus one segment after the swap (36 s by default), also when the new session publishes nothing or nobody asks. Its segments are then no longer listed. A route replaced through the admin API lets go of the replaced media in the same way.
- **Security:** a key multimux does not know is refused in every object of the configuration, not only at the top level and in `dvr` (#5243). Inside a route, its input, its outputs and everything below them, in `admin` and in `output_auth`, it was ignored without a word: a `passphrase` on an `srt` input or `srt_push` output was dropped and the stream travelled in clear (it encrypts now, #5248), and a misspelt `auth`, limit or timeout was lost the same way. The message names the key and its place and never prints a value (``unknown key `routes[2].input.pass_phrase` ``), with the right key or object where one is close. The configuration types refuse such a key for code that deserializes them as well, without the place. **A configuration with a dead key no longer loads**; remove or correct the key the message names. Also refused: `username`/`password` and `bearer_token` together in one `auth` (the token was ignored), and a key beside `params` in a plug-in scheme, which never reached the plug-in. The content of `params` is passed on unchecked, as before.
- An `rtmp_push` to an `rtmps://` target runs over TLS (#5248). It failed before dialling and was retried for ever. The server's certificate is verified against the operating system's trust store, or `ca_certificate_pem_file`, and the URL's host, on port 443 when the URL names none; a refused certificate, a failed handshake or a server without TLS fails the connect and nothing falls back to plain TCP. A build without the `tls` feature refuses the target when the configuration is read (`RtmpConnectError::TlsNotBuilt`). `RtmpTransportConfig::with_tls`, `RtmpConnectError::{TlsFiles, Tls}`.
- **Security:** a configuration error never prints a value of the wrong type (#5243). `"password": 12345` printed the number in the error, so in the log and in the admin API's answer. A key that holds a secret or may (`password`, `bearer_token`, `token`, `secret`, `stream_key`, `stream_id`, `passphrase`, `url`) is named with the type it must have: `` `output_auth.password` must be a string ``.
- A refused `srt` caller input logs the reason the peer gave (`REJ_BADSECRET`, `REJ_UNSECURE`) instead of `srt_rejected` (#5248).
- **Security:** the admin API no longer answers with the secrets of a route's outputs (#5248). `GET /admin/routes`, `GET /admin/routes/{name}` and the answer of `POST /admin/routes` held every push URL whole, with an RTMP stream key, a login or a query token in it, and a plug-in output's `params`. A URL is shown as `scheme://host[:port]/<redacted>`, `params` and a push's `auth` (left out before) as `***`. A route sent back with a placeholder in a URL, `auth`, `params` or another secret is refused with a message that says so, instead of running without its secret. `OutputKind` serializes this way for library users too.
- **Security:** the error for a bad `listen` or `remote` address no longer repeats a query or userinfo written there, which may hold a passphrase (#5248).
- `POST /admin/reload` answers `400`, not `500`, when the configuration file cannot be parsed (#5243); the running routes stay as they are.
- An `rtsp_push` to an `rtsps://` target runs over TLS (#5227). It went out over plain TCP without a warning, credentials and media in clear. The server's certificate is verified against the operating system's trust store and the URL's host, as for an `rtsps://` source, on port 322 when the URL names none; a refused certificate, a failed handshake or a server without TLS fails the connect and nothing falls back to plain TCP. A build without the `tls` feature refuses the target when the configuration is read (`RtspConnectError::TlsNotBuilt`).
- An `rtsp_push` whose server sends frames but no answer ends its set-up at the read timeout and reconnects; it waited for ever (#5227, in `rtsp-runtime`).
- The log line of a failed push connection, and of a refused `rtsps://` source, names the cause (#5227): `socket IO error during TLS handshake: invalid peer certificate: ...` in place of `socket IO error during TLS handshake`.
- A `smooth_pull` route plays again after its fragments failed for longer than the server's window (#5221, `smooth-runtime`). With a 16 s window and 20 s without fragments it stayed silent for good.
- An `rtp` input with an SDP plays on past the start timeout (#5181). A healthy stream ended after 15 s with "session ended (stream completed)" and was opened again.
- A `ts_udp` input applies `ingest_connect_timeout` and `ingest_read_timeout` to its client session (#5208), as `rtp` does. Its start timeout was the preset's 15 s and is now the configured one, 10 s by default; its stall notice was 5 s and is now half the read timeout, 15 s by default (the stall reconnect is 30 s, as before). Every other pull input (`ts_http`, `srt` caller, `rtsp`, `hls_pull`, `dash_pull`, `smooth_pull`) already applied the route's timeouts; `rtmp` takes no client session.
- An `rtp` input applies `ingest_connect_timeout` and `ingest_read_timeout` to its client session, as the other pull inputs do (#5181). Its start timeout was a fixed 15 s and is now the configured one, 10 s by default.
- WHEP sends media to the candidate pair ICE selected, and follows the viewer to another one it nominates (a phone that changes network), instead of to the source of the last datagram (#5184). One 76-byte check with valid credentials from a second socket drew the whole stream there.
- WHIP and WHEP end a session at once when the peer closes its DTLS association (`close_notify`), with one log line (#5184). A viewer who left held its slot for 30 s and caused a warning for each RTP packet, about 8000.
- WHIP: a session answered `201` while the route's driver was busy could stay undriven until another session ended (21 of 300 bursts of eight offers); the wake is now kept (#5184).
- WHIP and WHEP: the cost of an offer grows with its size and no faster, the STUN checks a peer can have sent to addresses it only names are bounded for the whole session (100 addresses, 20 ports of one IP address), and a WHEP session keeps two ICE ufrags however often it restarts (#5184, in `webrtc-runtime`).
- DASH-IF ingest (Interface 1): an upload is released however its request ends. A PUT cancelled after `Begin` was queued but before the reply was read (an HTTP/2 `RST_STREAM`), or whose `Begin` reply timed out, left the representation answering 409 for good (stuck after 12 to 32 cancels); the abort is now armed before `Begin` is queued, is not lost when the job queue is full, and carries the id of its upload, so it never releases a newer upload of the same representation (#5185).
- An SRT listener route no longer loses the last 120 ms (one latency) of a stream whose Caller closes cleanly, and what SRT gave up on is counted and logged as the route's damage; it was kept in memory and never read (#5187).
- A long pull whose source renumbers its programmes keeps getting the new ones (#5188). Beyond 64 programmes, the one that has been without tracks longest leaves the route: its last samples are segmented, its recorder is finished, and its Media Sequence Numbers go on if it returns. A programme that loses its tracks for a moment stays on its route.
- `idle_write_timeout_secs` is now measured in bytes at the socket instead of body frames (#5186). An HTTP client that asked for a body small enough for the send buffers and never read it kept its connection slot for ever, so 1024 of them closed the origin to everyone; and a slow but steady reader was cut off in the middle of a segment (2 MB at 30 kB/s, 40 MB at 1 MB/s). The deadline covers everything up to the last byte of the last response, on HTTP/1.1 and HTTP/2, and does not run while the origin has nothing to write, so a segment in progress is no longer cut while it waits for its next part.
- An HTTP/2 stream whose client stops opening its flow-control window ends its connection also when the rest of its body was already handed to the HTTP library, and an idle HTTP/2 connection whose client never answers the shutdown is closed (#5186).
- The connection cap for one peer counts an IPv6 /64 as one peer, so one host can no longer take every slot. An IPv4 client of a dual-stack listener is its own peer, there and in `max_concurrent_requests_per_ip`, which counted all of them as one (#5186).
- Connections a listener closes without serving them (the per-IP cap, the total cap, a failed protocol sniff) are logged with a limit: the first of each reason at once, then one line for each reason every 10 s with the number since and the last peer. There was one warning for each, tens of thousands in a few seconds under a flood (#5186).
- An admin API with an empty `allowed_roots` logs a warning at startup (#5186).
- Catch-up: a request for an old segment of a long archive no longer parses the whole archive. At 7 days of 2 s segments a GET cost over 0.5 s of CPU, and 32 such clients made other viewers wait seconds; it now reads the one period that holds the segment, or nothing while that is cached (#5192).
- Catch-up: `/catchup.m3u8?window_secs=N` is streamed one archive period at a time like the request without a window, in memory that does not follow `N`; it built the whole playlist in memory. Both plan the header from the archive's index, so the records are read once instead of up to three times, and the text is made under the route's scan permit, which is never held while the client is slow to read (#5192).
- Catch-up: the warning for two archive periods that claim the same sequence numbers is logged once for each such period, not once for each number (#5192).
- Push outputs: a `dashif_push` or `dashif_cmaf_push` URL no longer appears in log lines with its path (`redact_destination` is applied to every event), an error while a push closes is scrubbed of the destination's secrets, percent-encoded ones included, and the config error for a bad `rtsp_push`, RTSP or HTTP URL shows the redacted URL (#5192).
- A looped Matroska file no longer fails at the end of every pass with `matroska playout cannot consume a bytes file input`: the route rewinds it by byte range like an MP4 (#5191). Paced file playout with more than 256 samples due between two reads (an ordinary FLV or low-bitrate TS) no longer stalls with a busy route loop, and a looped file of one frame takes the time of that frame per pass (`media-plane` fix).
- An `rtp` input whose fixed SDP is in an RTP mode the client does not read (H.265 `sprop-max-don-diff` above 0 or `tx-mode` other than `SRST`) is a `ConfigInvalid` error again, given up at once, not a connect failure retried for ever.
- Client-session host loop (`client_host`): a wake that fell between the session's last poll and the clock read that follows it was forgotten without the session being polled, and the session never announces the same deadline twice, so a due RTSP keepalive waited for the next message or the read window. A wake is now dropped only once the session has been polled at or after it (#5140).
- Client-session host loop: a wake time is rounded up to the host clock's whole microsecond. Rounded down, a poll just before the deadline spent the wake and the deadline had none left (#5140).
- The package no longer contains `auto.crt` and `auto.key`, a stray self-signed test pair that a test tool wrote and nothing used.

### Changed

- `timeShiftBufferDepth` of a `dash` or `ll_dash` MPD covers the listed segments, until the window has filled once at least its capacity in target durations, and the `suggestedPresentationDelay`; `dash` states `minimumUpdatePeriod="PT0S"`, so a player asks for a new MPD about once a second, and a page that calls `video.play()` before dash.js 5.2.0 has initialised the stream stops after one segment (#5399); `ll_dash` states a `suggestedPresentationDelay`. A player of `ll_dash` that takes the end of the list as its live edge (Shaka) plays 2 to 4.7 s behind, where it was 1.5 s.
- The MPD request of a route without a closed segment is held, then answered 503 with `Retry-After`, not answered with an MPD that names nothing.
- The HLS, DASH and Smooth pulls share one retry schedule: 0.5, 1, 2, 4 and 8 s, then every 10 s. DASH and Smooth used to wait 2 s before the first retry, and HLS up to 30 s before a later one, so a pull goes on sooner after an outage. How long a missing segment is asked for before it is given up stays as it was: about 15 s for DASH, about a minute for HLS and Smooth.
- `max_http_body_bytes` also bounds the MPD of a DASH pull and `max_inflight_fetches` also applies to a Smooth pull; both were ignored there. The Smooth default is unchanged (4 segments).
- A pull input's reason for a lost connection is the one `broadcast-client` states (`Event::ConnectionLost`), mapped to the text in one function; the guess from the flags `stalled_seen` and the transport-error bookkeeping is gone. What an operator reads is unchanged and recorded for every input kind and cause (`src/source/operator_recording.rs`).
- Duplicates removed: the WHIP's placeholder `avcC` is `transmux::pending_avc_config` (made public); the file reader's range-read predicate is `media_plane::file_stream::StreamContainer::reads_by_range`; the WebRTC session's datagram bound is one `source::MAX_UDP_DATAGRAM`.
- One RTP-over-TS sender for the UDP RTP and RTSP push transports: `transmux::rtp::TsRtpSender` owns the SSRC and sequence number, the initial timestamp offset, the seven-packet rows and transmission-time stamps, the packet and octet counts and the sender reports; `push/rtcp.rs` is gone and the transports only write.
- The RTSP push (`RtspTransport`) ends its connection gracefully within the close's deadline when it sent interleaved media: the TEARDOWN goes out, the write side is shut and what the server still sends is read and thrown away until it closes (#5315).
- The RTMP ingest feeds a read's events to the session in slices of the trunk's timed capacity, advancing the segmenter between slices: a transport reading a large chunk at once no longer overflows the bounded sample ring and loses the start of the publish (#5315).
- Dependencies: `metrics` 0.25 and `metrics-exporter-prometheus` 0.19. A host that installs its own `metrics` recorder needs `metrics` 0.25; metric names, labels and values are unchanged. Tests only: the rtsps private-CA fixture issues P-256 keys explicitly (rcgen 0.14.12's `KeyPair::generate` defaults to P-384).

- The browser tests of DASH sound play one browser at a time, each on a route of its own whose file has only just started, and wait until the chosen audio track's tone plays before measuring the sound over a second of media played; a failing player is reported beside the others that ran instead of failing them with errors of a shut-down server.

- **Documentation: the two long files are now nine short pages under `docs/`**, one subject each: getting started, configuration, inputs, outputs, security, admin API, recording, production and standards, also on docs.rs as the modules of the `multimux::pages` module. The README links to them. A test reads every JSON block of the pages and of the guide as a configuration, and keeps the option tables and the metric names equal to the code. `docs/COVERAGE.md` and `docs/PROGRAM.md` are removed, and `docs/mutation-table-dash-pull.md` moved to `docs/history/`.

- **For operators: the program is installed with `cargo install multimux`.** The `multimux-cli` crate is removed and gets no new versions (its last release stays on crates.io and keeps its known faults). If it is installed, run `cargo uninstall multimux-cli` first: cargo does not replace a program of another package. The program has TLS, WHIP and WHEP on by default; `--no-default-features` builds one without them, and a configuration that needs a missing feature is refused naming it.
- **For embedders: the default features are now `cli`, `tls`, `whip` and `whep`** (were `tls`). `cargo install multimux` installs the `multimux` program, WebRTC and TLS included; it replaces `cargo install multimux-cli`. A crate that embeds the library takes `default-features = false` and names the features it needs (`features = ["tls"]` is the former default and pulls no program dependency and no WebRTC). The program's code moved here from `multimux-cli`, behind the new feature `cli` (`clap`, `tracing-subscriber`).
- Behaviour change: the WHIP and WHEP endpoints answer `415` to a `POST` that states a content type other than `application/sdp` (RFC 9725 §4.2); it was accepted. `charset` and other parameters, letter case and a request without a `Content-Type` are accepted as before. `text/plain` is accepted too: a browser page that posts the offer without setting the type sends that (#5286).
- Breaking: `InputSpec::Rtsp`, `OutputKind::RtspPush` and `OutputKind::RtmpPush` have a new field `tls: TlsClientSpec` (#5254, #5248); `tls: Default::default()` keeps the behaviour. In JSON its two keys stand beside the others and are optional.
- Breaking: `InputSpec::Srt` and `OutputKind::SrtPush` have a new field `encryption: SrtEncryptionSpec` (#5248); `encryption: Default::default()` keeps the behaviour. In JSON its two keys stand beside the others and are optional.
- **For operators: a `passphrase` on an `srt` input or `srt_push` output now encrypts** (#5248). It was ignored, and the stream travelled in clear; with this version the other end must have the same passphrase, or the connection is refused.
- **For operators: a configuration with one of these no longer loads** (#5243): a key multimux does not know, in any object; an SRT passphrase that is shorter than 10 or longer than 79 bytes; an `rtmps://` target in a build without the `tls` feature; `username`/`password` together with `bearer_token` in one `auth`; a key beside a plug-in's `params`. The message names the key and its place. Check a file before the upgrade, or keep the old version at hand.
- A `damage_policy` disposition is written `"report"` or `"fail"`, as the documentation always said; only `"Report"` and `"Fail"` were accepted, and they still are (#5243). `DispositionConfig::name` and its `Display` give the lowercase form.
- The DASH-IF Interface 2 listener logs a warning when it refuses an object over `max_object_bytes` (#5228); the answer stays `400`, which ingest v1.3 §5.3 item 5e makes mandatory for every case it does not name. WHIP and WHEP answer `413` over `signalling.max_body_bytes` for a streamed or `gzip`-labelled body too (nothing is decompressed there), now pinned by tests.
- An RTMP ingest route hands its own timeouts to the server it binds (#5217); it built it with the defaults whatever the route was configured with. With the default configuration nothing changes (`ingest_read_timeout_secs` 30 s, handshake 10 s and write 10 s are the defaults it used; `connect` is not used by a server). An operator with a configured `ingest_read_timeout_secs` will notice: it now applies to a publishing session and is restarted only by media bytes (a frame still arriving included), so a publisher that sends only pings or unsupported messages (Data AMF3, shared objects, unknown types) after its media loses its session slot after that time instead of after 30 s or never, and **a publisher paused for longer than `ingest_read_timeout_secs` with its connection still open is dropped and has to reconnect**. A value above 30 s is now honoured; it was cut at 30 s.
- Damage reports are logged with a limit (#5173): the first report of each kind on a route at once, then one summary line for each `damage_log_interval_secs` (new, default 10 s; `Config::with_damage_log_interval`, `RouteConfig::with_damage_log_interval`) with the number of each kind, and what is left at the end of the pull. They were logged one by one, so a bad line could write many warnings a second. `multimux_source_damage_total` still counts every report. WHIP input loss (a sequence gap, an incomplete access unit) and a decrypted packet that does not re-serialize are damage reports now, counted in `multimux_source_damage_total` and under the same limit, so `whip: RTP loss reported by the depacketiser` and `whip: decrypted RTP packet does not re-serialize` are gone; a route's `damage_policy` does not act on a WHIP input (it acts on `hls_pull` and `smooth_pull`), so a strict policy does not end a WHIP session. The segments a `dashif_push` output lost before upload are logged under the same limit (one line for the first, a summary per interval and at the end) instead of one warning each. One line per request is kept: `whip: offer rejected`, `whep: offer rejected`, `whep: packetise_video failed`, `dashif-ingest: aborted segment refused`.
- Builds against `broadcast-client` 0.11, which removes `TsHttpConfig::damage_policy` (#5170); a route's `damage_policy` reaches the client through `Config::damage_policy` as before. A new compatibility epoch of `broadcast-client`, so a minor release.
- An HLS, DASH or Smooth pull that gives no new media for longer than `ingest_read_timeout` while its manifests still arrive (an encoder pause, an event that has not started) is told to the operator: one `WARN` line, `multimux_source_media_stalls_total{route}`, and one `INFO` line when media goes on (#5193). The attempt goes on as before.
- Smooth pulls take the new limits of `smooth_runtime::SmoothTuning` (32 streams, 800 000 chunks and 16 fetches at once) (#5193).
- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

### Added

- `RouteHandle::with_live_multiplex` and `live_multiplex` (public): a route whose input delivers its tracks together as they are made (one connection or one socket for picture and sound: RTSP, RTP, MPEG-TS over UDP or HTTP, RTMP, SRT, WHIP) says so, and its LL-HLS parts then go on without the video after the anchor wait while the sound goes on, as they do for those built-in inputs. A custom input that feeds a route itself calls `with_live_multiplex(true)` when that is how it delivers; left off (the default), parts wait for the video, which is right for an input that fetches each track in pieces of its own (an HLS, DASH or Smooth pull, a file).
- An `rtsp` input chooses its RTSP version by itself: the new key `rtsp_version` takes `"auto"` (the default), `"1.0"` or `"2.0"` (`RtspInputVersion`); any other value is refused naming the key and `routes[i].input.rtsp_version`. `"auto"` asks the server with an RTSP 2.0 `OPTIONS` and plays 2.0 when it answers in 2.0, 1.0 on the same connection when it answers in 1.x or 505, and 1.0 on one more connection when the probe goes unanswered; a party on the path can force 1.0 (see `docs/INPUTS.md`). The version chosen, the reason and a downgrade are logged once per connection at info (no URL, credentials or path) and reported in the route status as `rtsp_version` (`version`, `reason`, `downgrade`; `null` for other inputs and before the first choice). RTSP push stays 1.0 only (RFC 7826 has no ANNOUNCE or RECORD, `docs/OUTPUTS.md`).
- One WebRTC session driver for WHIP and WHEP: the two hand-written session loops (resource control, deadlines and floors, datagrams, establish/silence timeouts, DTLS close, refused curve and SSRC, keyframe requests, sample drain) are replaced by `webrtc_runtime::session_driver::run_session`; the routes keep only what differs (ingest feed and keyframe requests; sample packetisation and the Trunk cursor). `webrtc_session` drops its own control queue, ICE-apply and Content-Type helpers (`content_type_is` is the runtime's; `ParsedOffer`/`ParsedWhepOffer` are the runtime's `offer::ParsedOffer`; the WHEP answer's H.264 `a=fmtp` is `rtp_packet::payload::h264::fmtp_compact`, sharing the profile/parameter-set builders with transmux).
- The WHIP input asks its publisher for a keyframe with a Picture Loss Indication (RFC 4585 §6.3.1) when the stream needs one: as soon as video arrives without a keyframe, when a lost picture breaks the prediction chain, and when no keyframe arrived for the route's `target_duration_secs` (HLS and DASH segments cut at keyframes are then that long at most). Two requests are at least one second apart (repeated while unanswered) and each video SSRC has its own; a publisher that sends keyframes often enough gets none, and one that restarts under another SSRC is asked for the new one. The request goes only when the publisher's offer negotiated `a=rtcp-fb` `nack pli` for the payload type (or `*`); the WHIP answer already echoes that line exactly when offered. A WHEP viewer starts on the next keyframe after it connected (it used to be sent pictures from the middle of a GOP), and a viewer's own PLI is not passed to the publisher.
- The browser test `dash_av_emsg`: dash.js and Shaka Player each play a live DASH route with a SCTE-35 cue and report the time they compute for the `emsg` event and the playback time they fire it at (7.5 s on the served timeline) (#5314).
- The browser tests (dash.js and Shaka Player 5.4.0 playing the DASH routes with sound, dash.js low-latency playback, WHIP publish and WHEP playback in Chromium) run in CI, in the `browser tests` job, with `REQUIRE_BROWSER_TESTS=1`: a missing `node`, Playwright package, Chromium or harness file fails them instead of skipping (#5292). `test_fixtures::process::browser` is the one gate. Shaka Player is pinned by `tests/assets/bun.lock` (Apache-2.0, `tests/assets/shaka-player.NOTICE`) and plays every case of `dash_av_dashjs` beside dash.js. The WHEP test runs under that variable too, without `RUST_BROADCAST_SOAK=1`.
- The `multimux` program (feature `cli`, #5274). A closed output pipe ends it quietly with success instead of panicking (#5277); `--rtmp-push rtmps://...` runs over TLS with the server's certificate verified (#5248).
- A configuration with a `whip` input, a `whep` output or an `rtsps://` source or push, read by a build without the `whip`, `whep` or `tls` feature, is refused naming the feature; it said only that the key or variant was unknown (#5274).
- Every push output shows while it runs (#5236): `multimux_push_output_state{route,kind,output,state}` (one series per state: `connecting`, `live`, `backing_off`, `refused`, `given_up`; `1` for the current one) and the counters `multimux_push_output_units_sent_total`, `..._units_dropped_total`, `..._bytes_sent_total` and `..._reconnects_total` (`route`, `kind`, `output`), for the SRT, RTMP, RTSP, UDP/RTP and both DASH-IF pushes. `output` is the output's position in the route's `outputs`, so the series are bounded by the configuration and hold no URL, host, path or key. The admin route status has the same as `push_outputs` (state, counts and `last_error`, scrubbed of the destination's secrets). A removed or replaced output's state series read `0`. `/readyz` is unchanged. `RouteStatus::push_outputs` and `PushOutputReport` are new.
- SRT encryption (#5248): `passphrase` (10 to 79 bytes) and `pbkeylen` (16, the default, 24 or 32) on an `srt` input, listener or caller, and on an `srt_push` output, with AES-128, AES-192 or AES-256 and key refresh during the connection, tested both ways against `srt-live-transmit`. A listener with a passphrase refuses a caller that does not encrypt or has another passphrase, and logs it (the first at once, then one line every 10 s); a caller or push with one sends nothing to a peer without it; without a passphrase a peer that encrypts is refused. An encrypted connection drops packets sent in the clear and counts them as damage. A listener with a passphrase needs no `allow_open_ingest`. A `passphrase` in an address is refused with the key it belongs in. It never appears in the log, an error, the metrics or the admin API, whose answers show `***`. `SrtEncryptionSpec`, `SrtRoute::with_encryption`, `SrtTransportConfig::with_encryption`.
- `ca_certificate_pem_file` and `client_certificate` on an `rtsp` input and an `rtsp_push` output with an `rtsps://` URL, and on an `rtmp_push` output with an `rtmps://` URL (#5254, #5248): the server is verified against a private CA instead of the system's trust store, and is given a client certificate when it asks for one. The files are checked with the configuration, confined by `admin.allowed_roots`, and read again for each connection. `TlsClientSpec`, `RtspRoute::with_tls`, `RtspTransportConfig::with_tls`. There is no key that turns the verification off.
- `RouteHandle::recording_error`, `recording_error` in the admin API's route status, the `multimux_dvr_archive_unreadable{route}` gauge and a line in the body of `/readyz` say that a route is served and not recorded because its DVR archive could not be read (#5225).
- An HLS, DASH or Smooth pull logs why its requests fail (#5228): one warning for each cause (`content_encoding`, `server_refused`, `not_found`, every non-fatal session error such as a failed playlist, segment, key or init fetch or an unreadable manifest) until media flows again. These retried failures used to leave no log line at all, so a route sat at 503 with nothing to read. A pull to a server that answers in `gzip` names the encoding (TS over HTTP fails the attempt with `... the server answered with Content-Encoding gzip`). The pulls ask for `Accept-Encoding: identity`; reqwest is built without decompression.
- `signalling_establish_timeout_secs` (config, default 15 s; `SignallingLimits::establish_timeout`, `with_establish_timeout`): how long a WHIP or WHEP session may take from its `201` to a completed DTLS handshake before it ends (#5184). Offers nobody followed up held every slot for 30 s: 64 small requests filled a WHEP output, 16 a WHIP input. The default leaves room for a slow mobile network, three lost DTLS flights in a row included.
- An RTSP or SDP-described RTP pull whose only video is H.265 (RFC 7798) now plays, with parameter sets from the SDP or in band. A section with `sprop-max-don-diff` greater than 0 or a `tx-mode` other than `SRST` is refused by name.
- `origin::MIN_WRITE_BYTES_PER_SEC`: the slowest client the origin keeps writing to (1 KiB/s averaged over `idle_write_timeout_secs`), which bounds a client that reads a byte at a time (#5186).

## [0.24.1] - 2026-12-20
### Fixed

- `redact_url` on a URL the `url` parser rejects: the query is now replaced with `?<redacted>` and the fragment dropped, as on the parsed path. A malformed URL carries a query token as readily as a well-formed one, and reaching the text fallback was giving it the weaker treatment (#4955, #5100).

### Changed

- Config validation is split into named phases and shares one error constructor, with no change to what is accepted. The `concurrency_queue`, `idle_write_timeout`, `h2_idle_timeout` and `signalling_read_timeout` checks now share the common bounded-timeout check, so their rejection message names the bound and the value given (#4574, #5096).

## [0.24.0] - 2026-12-19
### Changed

- Breaking: `MediaMuxer::flush` is replaced by `drain_ready` (what the decode-order hold already allows, once per driving-loop iteration) and `finish` (release everything at end of stream), and `PushTransportEgress::flush_mux` is removed in favour of the same pair (#5022).
- Breaking: `OutputKind::RtspPush` has a new `pacer: Option<PacerSpec>` field, the overrides over the live-edge PCR pacer preset (#5018).
- Breaking: new `ConfigField` variants sit in the middle of the enum, so the numeric value of the later variants changes; only an `as` conversion sees it.
- Test-only: external tools are spawned through `test_fixtures::process` (`output_bounded`/`spawn_group`), which runs them in their own process group with a parent-death watchdog, so a test process killed on timeout no longer leaves tools or shell grandchildren running (#4874).
- The live origin delivers a damaged MPEG-TS unit flagged by default (#5053): `Config::damaged_units` defaults to `UnitLossPolicy::DeliverFlagged` (a config without the key now delivers the damaged unit with `SampleFlags::damaged` and a `Damage` report instead of dropping it; `"drop"` states the strict choice), and the TS UDP / SRT / pull / file-reader sources and dialers default to `DeliverFlagged`. `SampleFlags::damaged` survives the file reader into the Trunk.
### Fixed

- RTMP push's graceful close ends the publish before dropping the TCP connection: `RtmpTransport` sends the closing command sequence through `rtmp-runtime`'s session engine (`FCUnpublish`, then `deleteStream`), after the FLV tail (#5028). Before, a graceful stop wrote the tail and closed the socket without either command.
- A graceful push close has one deadline: the held tail's write and the transport's graceful close (`PushTransport::close_gracefully_within`, the share of `PUSH_CLOSE_FLUSH_TIMEOUT` left after the tail) share it from the start of the close, so the close ends inside `EGRESS_REBIND_GRACE`. Once a write was cut off mid-message (`PushTransportEgress::write_cut_off`), a byte-stream transport (`PushTransport::cut_off_cancels_closing_command`: RTMP, RTSP interleaved over TCP) is closed synchronously and no closing command is sent; a message transport (SRT, UDP/RTP) still sends its graceful close within the remaining deadline (#5028).

### Changed

- The RTSP server ffmpeg oracle tests' TCP proxy now propagates a client EOF to the server (and a server EOF to the client) by shutting down the opposite write half before it drops its halves. Without that the server side of the connection never ended when ffmpeg closed, so the test's wait for every connection to end sat out its entire bound (and with a longer bound, hung); `ffmpeg_with_the_wrong_password_is_refused` now passes in under a second instead of after the 10 s connection-settle bound. The tests' hard hang guards (connection settle, SDP warm-up, ffmpeg client) are one 600 s `HANG_GUARD` instead of 10 s / 20 s / 60 s, so load on the machine never turns a slow but correct run into a timeout (#5033).
- The push flush timeout (`PUSH_FLUSH_TIMEOUT`) now bounds each individual datagram or RTP packet write, never the whole paced flush and never the pacer's waits: a paced push of more than 10 s of media no longer reconnects every 10 s, while a genuinely blocked send still times out and reconnects. A message interrupted part-way through (a cancel or timeout) resumes at its first unsent datagram. `udp_push` config validation matches the bind: `send_interface` is checked against the destination URL's address family and `send_ttl` above 255 is refused.
- An `rtp://` `udp_push` destination sends its RTCP sender reports to the destination port + 1 (RFC 3550 §11); there is no RTCP-mux option, so an `rtp://` destination on port 65535 (no port + 1) is refused at config validation. A raw `udp://` destination on port 65535 is accepted: it needs no RTCP port. An odd `rtp://` port is accepted (RFC 3550 §11 recommends an even port with RTCP on port + 1). The RTCP sender report's send is bounded by the same per-write limit as a datagram, and an RTP sequence number is committed only after its datagram's send succeeds (a timeout or cancel during the send leaves no sequence gap on retry).
- The RTSP and RTP-over-UDP pushes share one RTCP sender-report builder (`push::rtcp`).
- Every multimux TS push target (RTSP, UDP and RTP) is paced by `buffering_runtime::pacer::PcrPacer` on the live-edge preset: one `tokio::time::Instant` epoch is captured per connection, each packet is observed at the connection clock and each datagram leaves at its own PCR time (`sleep_until(epoch + at)`). A TS discontinuity or `PCR_PID` change re-anchors the pacer. The flush peeks the queued message and pops it only after the write succeeds, so a cancel or timeout mid-wait keeps it and leaves no RTP sequence gap. The RTP initial sequence number is drawn from the OS random source. Nothing is re-timed and no PCR is rewritten. `UdpSocketSpec` gains `send_ttl` (IPv4 multicast TTL / IPv6 multicast hop limit only, never the unicast hop limit) and `send_interface` (IPv4 address for a v4 socket, interface index for a v6 socket; a name or the other family is a typed error), accepted on `udp_push` only and refused on inputs and SRT sockets.

### Added

- `UdpTransport::local_addr`: the local address its sending socket is bound to (the source its datagrams carry).
- `udp_push` output (issue #5018): pushes the route's MPEG-2 TS to a `udp://host:port` (raw TS, 1 to 7 whole TS packets per datagram, default 7) or `rtp://host:port` (RFC 2250 §2 through `rtp_packet::payload::mp2t::Packetiser`, payload type 33, 90 kHz, timestamps from the transmission-time PCR clock) destination. Config keys over `socket` (receive buffer, reuse flags, `send_ttl` = the IPv4 multicast TTL / IPv6 hop limit, `send_interface`), `datagram_packets` and `pacer` overrides (live-edge preset from `multimux::push::pacer_defaults`); the socket is opened through `broadcast_net::udp_bind::bind_udp` with the route's `UdpOptions`. The CLI gains `--udp-push <URL>`. `OutputKind::RtspPush` gains `pacer`.
- A UDP/RTP message whose data datagrams have all left counts as written even when the RTCP sender report after it is cut off: a cancel or stall in the report's send used to clear the message's progress, so the retry sent every data datagram again (duplicate TS, continuity errors). The report alone is retried with the message (#5018).
- `PushTransport::resumes_interrupted_writes` (default `false`; `UdpTransport` returns `true`): a message write cut off by a cancel or timeout on a transport that resumes it at its first unsent datagram does not mark the egress `write_cut_off`, so a graceful close of a UDP/RTP push still finishes the decode-order interleave and writes the held tail. That tail keeps its PCR pacing, and `PUSH_CLOSE_FLUSH_TIMEOUT` bounds the whole tail write, pacing waits included, so the close ends inside the egress rebind grace; the per-iteration flush drains only what the muxer has ready and bounds each wire write, never a pacing wait (#5018, #5022).
- `push::WriteOutcome` (the outcome of one bounded message write: `Written`, `TimedOut`, `Failed`) and `PushTransport::write_message_within(message, limit)`, which bounds each individual wire write of a message by `limit` without counting the transport's own pacing waits; the default bounds `write_message`. `UdpTransport` and `RtspTransport` override it, and `WriteOutcome` derives `Debug`.

### Fixed

- TS push (`TsPushMux`, used by the SRT and RTSP pushes) feeds its `TsMuxStage` through `transmux::mux_stage::InterleaveStage` with the interleave bounds in `defaults` (`PUSH_INTERLEAVE_HELD_SAMPLES`, `PUSH_INTERLEAVE_HELD_BYTES`). Samples arrive in demuxer emission order, where one track can run ahead of another; the interleave merges them into the decode order the TS muxer requires, so the PCR-only fills it emits follow stream time and the PCR no longer steps backwards. `MediaMuxer::flush` is replaced by `drain_ready` and `finish`, and `PushTransportEgress::flush_mux` by `drain_ready` and `finish`: each driving-loop iteration drains only what the muxer can emit without giving up its decode-order hold (for TS, the TS muxer's own packet window), once, inside `flush_transmit`; only `finish`, at the end of a stream, feeds the interleave a flush. `drive_push` used to flush the muxer twice per iteration, and the second flush released everything the interleave held, so the PCR still stepped backwards on the live path (#5022).
- `fixtures/golden/rtsp/push-wire.golden` is re-blessed: the TS muxer opens the clock with a PCR-only packet ahead of the first PES of the audio-first recording (#5022).
- A mux error while the bounded flush drains the muxer is reported as `FlushOutcome::MuxFailed` and logged ("push mux flush failed"), and the push reconnects with a fresh muxer, instead of being reported as a successful flush (#5022).
- A push cancelled gracefully (TS or RTMP) now finishes its muxer first: everything the decode-order interleave still held is written, within `PUSH_FLUSH_TIMEOUT`, before the transport closes. A reconnect or failure still discards what the muxer held, because its transport is dead, and so does a close after a write was cancelled or timed out mid-message (`PushTransportEgress::write_cut_off`): a tail written after a partial message would reach the peer as a corrupt stream (#5022).
- The graceful-close tail write is bounded by its own `defaults::PUSH_CLOSE_FLUSH_TIMEOUT` (4 s), checked at compile time to be shorter than `defaults::EGRESS_REBIND_GRACE` (5 s, moved from `origin`), so the transport's own graceful close (the SRT shutdown) still runs before the egress supervisor drops a push whose peer stopped consuming (#5022).
- The push interleave (TS and RTMP pushes alike, `defaults::push_interleave_limits`) waits at most `defaults::PUSH_INTERLEAVE_MAX_LEAD` (1 s, the T-STD buffer delay of ISO/IEC 13818-1 §2.4.2.7) for a silent or ended track, a data or subtitle track never holds the media, and every interleave damage report is counted in the new `multimux_push_interleave_damage_total` counter as well as logged. A source that pauses one track for longer than the lead while another continues has the paused track's samples leave out of decode order, reported as damage (#5022).
- The RTSP push video-stall test bounds every RTP timestamp step by one PCR interval instead of the stall plus one interval: `TsMuxStage` now emits its fill PCRs in stream time (#5022), so the interpolated clock no longer jumps over a bunch of them.
- The push-backoff test's loop-turn counter is per driver rather than a process-wide static, so other push tests running in the same process under `cargo test` no longer move the count and fail `push::tests::a_failing_push_sleeps_out_its_backoff` (#5027).
- RTSP push stamps each RTP packet with the target transmission time of its first TS byte on the 90 kHz clock, offset by a random per-connection initial timestamp (RFC 3550 §5.1), instead of one timestamp set at RECORD: the programme's PCR timeline (`mpeg_ts::pcr::PcrTimeline` on the muxer's PCR PID; RFC 2250 §2; ETSI TS 102 034 Annex A) interpolated by byte position between successive PCRs, so timestamps are monotonic across B-frames and the audio/video interleave, stay continuous across a source discontinuity, and keep advancing at the last measured rate while the PCR track is silent. An unflagged PCR step beyond 100 ms either way (outside the 0..=100 ms ETSI TR 101 290 indicator 2.3b allows, and the ISO/IEC 13818-1 §2.7.2 PCR interval bound) re-anchors the clock instead of jumping it, and when the muxer moves its PCR to another PID (video joining an audio-only push) the clock follows it. Through a video stall that resumes, the stamps stay monotone and no step exceeds the stall plus one PCR interval; the muxer's fill PCRs over such a stall arrive bunched, which is #5022. No row waits for a future PCR. The RTCP sender report owed at RECORD follows the first RTP packet and pairs its NTP timestamp with that packet's RTP timestamp (RFC 3550 §6.4.1); each later report's RTP timestamp is the last packet's timestamp plus the wall time elapsed since it was sent, so its NTP and RTP fields describe the same instant. `fixtures/golden/rtsp/push-wire.golden` is re-blessed for the moved sender report (#5020).

## [0.23.1] - 2026-12-17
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

## [0.23.0] - 2026-12-08
### Changed

- Technically breaking: `origin::HttpLimits` and `source::PullLimits` are `#[non_exhaustive]`; build them from their documented `Default` and the new `with_*` setters. `source::file_reader::FileReaderConfig::new(path, trunk)` plays the file once; `with_loop_file` loops it.

## [0.22.1] - 2026-12-05

### Added

- A `motion-imagery-metadata` feature passes transmux's typed KLV sample view through to this origin's pipeline (#4266).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- The Program Stream access-unit cap names `broadcast_core::units::UNIT_BYTES_4K` (#4809).
- Server presets inherited from #4809, no value lower than before: `media-plane` IDR hold 32 MiB to 64 MiB, file start window 16 MiB to 64 MiB, push interleave hold 16 MiB to 64 MiB, RTP access unit 4 MiB to 64 MiB, TS unattributed PES 4 MiB to 64 MiB, RTSP head/message/inbound 128 KiB/4 MiB/4 MiB to 512 KiB/16 MiB/16 MiB, XML documents 32 MiB to 128 MiB (#4809).
- RTMP push transports receive a parsed `RtmpTarget` through `RtmpTransportConfig::new`; the transport no longer splits the configured URL a second time. `RtmpTransportConfig::default`, `with_app` and `with_stream_key` are removed, and the `test-seams` `tc_url_for_test` uses the shared parser (#4783).
- RTMP push outputs take `app` and stream key from `RtmpTarget::parse`: the URL's query stays on the key (`key?token=abc`) and percent-encoded path text is decoded (`a%20b` becomes `a b`). The first path segment is the app and every later non-empty segment is part of the key, so `rtmp://h/app/inst/key` publishes to app `app` with key `inst/key`; a URL with only an app keeps that app with the configured default key, and the defaults apply only when the URL names no app (#4783).
- File pacing and segmenter clocks now follow the caller-supplied `broadcast_core::stage::Instant` that already flows through ingest: the file reader converts `next_due` back to a wall deadline for `tokio::time::sleep`, and segmenters read the driver's latest stage instant rather than a host clock (#4801).
- The trunk, ingest, segmenter, pending, publish-queue, audio-follower, pre-programme hold and push-interleave bounds come from the `Profile::Server` presets of `media-plane` and `transmux`; the private `BASE_TRUNK_LIMITS`, `PENDING_LIMITS`, `SEGMENTER_LIMITS` and `PUBLISH_QUEUE_LIMITS` constants are deleted. The values are unchanged (#4766).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `SdpError` and `origin::LocalAddr` keep their fields private: build them with `new` and read them with `get` (#4800).
- Technically breaking: Every test seam is deleted from the public API: `Config::prebound`/`PreboundBinds`, `ServeRequest::with_prebound_*`, `origin::serve_hyper_util_with_*`, `output::whep::{WhepRunHarness, run_whep_on, run_whep_on_probed}`, `WhepProbes::live_resources`, `source::whip::{WhipRouteShared::live_resources, from_spec}`, `ingest_golden`, `test_seam` and every `*_for_test` helper are crate-private and `#[cfg(test)]`; the `test-seams` and `test-hooks` features and the self dev-dependency enabling them are removed. The integration tests that used them now run as unit tests (#4799).
- Technically breaking: `Config::for_profile` now takes RTSP limits from `rtsp_runtime::RtspLimits::for_profile`: Server changes `max_head_bytes` 64 KiB to 128 KiB, `max_message_bytes` 2 MiB to 4 MiB, `max_inbound_bytes` 1 MiB to 4 MiB, `max_session_warnings` 16 to 128, `max_pending_media_frames` 1024 to 128, `max_drain_items` 64 to 256 and `max_auth_retries` 3 to 4. `max_pending_requests` (64), `min_keepalive_interval` (1 s) and `max_auth_challenges` (16) are unchanged (#4775).
- Technically breaking: The public `client_defaults module is deleted with every constant and builder in it. Every client session, SRT socket, RTMP session, FLV demuxer, WHIP depacketiser, WHIP/WHEP signalling listener and MP4/HEIF reader takes the `Profile::Server` preset of its owning crate instead (`broadcast_client::Config::for_profile`, `srt_runtime::io::IoConfig::for_profile`, `rtmp_runtime::server::RtmpServerConfig::for_profile`, `rtmp_runtime::client::RtmpClientConfig::for_profile`, `transmux::FlvDemuxLimits::for_profile`, `transmux::RtpStreamLimits::for_profile`, `isobmff::Limits::for_profile`), and `config::DEFAULT_SIGNALLING_LIMITS` is `config::SignallingLimits::for_profile(Profile::Server)` (#4775, #4766).
- Technically breaking: Values that change, every other value being the one multimux always used (#4775, #4766):
  - TS-over-HTTP demuxing: one PES unit is capped at 64 MiB (was unlimited), the probe backlog of one PID at 64 MiB (was 4 MiB) and the probe backlog across all PIDs at 64 MiB (was unlimited); a larger unit is dropped and reported as a discontinuity.
  - Per-unit caps that now accept real 4K media: a Smooth fragment up to 64 MiB (was 16 MiB) with 64 MiB held while track ids resolve (was 32 MiB), and an RTMP message up to 16 MiB on ingest, pull and push (was 8 MiB).
  - MP4 and HEIF reading (client sessions, file inputs, the Smooth output and DASH-IF ingest): items, properties and references are capped at 1 048 576 each (was unlimited), samples per fragment at 16 777 216 (was unlimited), item byte ranges at 1 048 576 (was unlimited), the damaged-box resync scan at 256 MiB (was unlimited), and up to 1 MiB of top-level `free`/`skip`/`uuid`/`meta` boxes is now carried for a byte-exact rewrite (was 0).
- Technically breaking: Unchanged and stated by the presets: a pulled HLS playlist retried for as long as the route runs (`RetryLimit::Forever`), the HLS reload every half target duration, the unpaced TS-over-HTTP read-ahead (`ReadAhead::Unlimited`), DASH `max_timeline_segments` of 1 000 000 and `max_remembered_done` of 4096, the buffering event queue and track caps of 16, the SRT handshake (120 ms latency, 1500-byte MTU, 8192-packet flow window, 83.333 ms retransmit, 12 retries), SRT channels and timeouts, and the RTMP chunk, AMF0, FLV and session values.

### Fixed

- Tests that start an external server spawn it through `test_fixtures::process::spawn_tied_to_parent`: a stdin-EOF watchdog kills the server when a test exits, panics or is SIGKILLed by nextest. All mediamtx and long-lived ffmpeg processes use this one helper (#4812).
- Failure-driven push retirement closes immediately instead of waiting out the SRT linger against a dead peer; clean stops and cancellation still drain (#4819).
- SRT push shutdown drains sent-but-unacknowledged packets before SHUTDOWN, using `srt_runtime::io::CloseTimings::for_profile(Profile::Server)` from the `IoConfig` preset; an expired linger is reported as damage instead of silently losing the tail. `PushTransport::close_gracefully` is the async drain path the push loop awaits (#4819).
- `ts_hls` refuses HEVC as before: the surfaced `UnsupportedCodec` message and `output_error` say HEVC needs an fMP4 route (LL-HLS or CMAF HLS) and cite `private/specs-verified/hls/apple/hls-authoring-spec.md` section 1.5. AV1 stays refused; the codec table in `multimux/docs/COVERAGE.md` says the same (#4837).
- The RTSP/ffmpeg UDP sender-report check now matches a captured SR to the RTP SSRC of its negotiated port pair and to the server's RTCP source port. A foreign SR from another sender can land on the same capture port, so comparing every captured SR with one global RTP SSRC was flaky (#4828).
- RTSP push now sends an RFC 3550 sender report on interleaved channel 1 before its first RTP packet and every five seconds thereafter, with the sender's SSRC, cumulative RTP packet and payload-octet counts, and an NTP timestamp paired with the current 90 kHz RTP timestamp (#4752).
- The SRT push test now waits for the source's exact end-of-stream byte count under a generous deadline instead of ending the capture after an idle gap, so a loaded runner cannot truncate the tail. The RTSP/ffmpeg test server sends an RFC 3550 sender report before the first RTP frame, asserts it on the wire, and treats ffmpeg's guessed start-up timestamps and UDP loss explicitly instead of demanding exact frame spacing from the recording (#4776, #4752).
- A push URL with an instance segment (`rtmp://h/app/inst/key`) now publishes to app `app` with key `inst/key`; it used to publish to app `app/inst` with key `key` (#4783).

## [0.22.0] - 2026-12-04
- The DASH SCTE 35 scheme citation names ANSI/SCTE 214-1:2024 §7.7.3 (`private/specs-verified/scte/dash/scte-214-1-2024.md`).

### Added

- `Config::damaged_units` (`"drop"` by default, `"deliver-flagged"`; `with_damaged_units`), and `with_damaged_units` on the TS UDP, SRT and pull routes: what every TS demuxer does with an access unit that lost packets or ended short of its declared length. A config without the key behaves as before (#4717).
- `blocking_wait_timeout_secs` (`Config::blocking_wait`, `RouteConfig::with_blocking_wait`, default 5 s in `defaults`) replaces the fixed 5 s wait of every playlist, part, segment, DASH and Smooth wait; `request_timeout_secs` must exceed it (R11-k, #4711). The catch-up playlists carry the archive's persisted Discontinuity Sequence Number (R11-a).
- A WHIP publisher or WHEP viewer whose DTLS certificate key is on a curve the DTLS library cannot verify (a GnuTLS-built ffmpeg offers P-224) is logged with the curve's name, its session ends, and `multimux_webrtc_dtls_refused_total{protocol,reason="unsupported_certificate_curve",curve}` counts it (#4610).
- Config fields `signalling_max_pending_requests` (256), `signalling_max_body_bytes` (64 KiB) and `signalling_read_timeout_secs` (10) bound every WHIP and WHEP signalling listener (`Config::signalling_limits`, `webrtc_session::SignallingLimits`, `WhipRoute::with_signalling_limits`, `WhepRoute::with_signalling_limits`); a config without them behaves as before (#4381).
- Config fields `max_http_body_bytes` (64 MiB), `max_inflight_fetches` (8) and `live_event_queue_bytes` (32 MiB), with the documented defaults, bounding every pull input's response bodies, concurrent fetches and queued samples (`source::PullLimits`, `Config::pull_limits`); a config without them behaves as before. `source::{MAX_HTTP_BODY_BYTES, MAX_INFLIGHT_FETCHES}` are now `DEFAULT_*` (#4381).
- `DvrConfig` takes the DVR recorder's policy numbers from configuration,
  each defaulting to the value the library used to choose:
  `store_retries` (3), `index_cache_entries` (4096), `index_cache_segments`
  (65 536), `lock_retry_first_ms` (250) and `lock_retry_max_ms` (30 000),
  `final_poll_attempts` (2) and `catchup_concurrent_scans` (4, at least 1;
  formerly a fixed per-route pool). Their defaults are the new
  `dvr::DEFAULT_*` constants; `validate` rejects a zero scan pool and a lock
  retry maximum below its first wait. A config file without them behaves as
  before.
- `Route::damage_policy` (JSON, default-report): what each damage report from
  that route's input means. `{"degraded": "fail"}` ends *that input's* run at
  the report, and the supervisor restarts it exactly as it restarts any failed
  input — the origin and its other routes are untouched. Carried today by the
  pull-family inputs (`hls_pull`, `dash_pull`, `smooth_pull`).
- `multimux_source_damage_total` gains a `source` label: the input kind token
  the report came from (`hls_pull`, `rtmp`, ...), the admin API's fixed token
  set, so cardinality stays bounded. A test drives every input kind through a
  route and checks the label.
- `RouteHandle::with_input_kind`/`input_kind`, and the supervisor's restart of
  an input whose run ended at a refused report.
- Every damage report an input publishes is forwarded to the route's log and
  the Prometheus facade as the new `multimux_source_damage_total` counter
  (labels `route`, `kind`, `severity`). No protocol knowledge is added: the
  report's own kind and severity are the labels.

### Breaking

- The SRT origin supplies its TSBPD drift-sampling window through `client_defaults::SRT_DRIFT_SAMPLE_COUNT` and `SrtTimings::drift_window`; the library no longer chooses one (#4702).
- `output_auth` signed URLs cover the method, path and whole query (broadcast-auth, #4711): tokens minted before this release stop verifying and must be re-minted with every parameter the client sends (see `broadcast_auth::SignedUrlKeySet::sign`).
- `InputSpec::Srt` and `OutputKind::SrtPush` gain a `socket: UdpSocketSpec` field (flattened, so the JSON keys `recv_buffer_bytes`, `reuse_address` and `reuse_port` sit beside the others); a config that omits them leaves every socket option at the system's value, as before. `multicast_interface` is refused on an SRT socket. A constructor or exhaustive pattern for either variant needs the new field. `SrtRoute::with_udp_options` and `SrtTransportConfig::with_udp` carry it. `ConfigField::RoutesOutputsRecvBufferBytes` names the push key in an error. The listener and the push log the receive buffer requested and the one the kernel granted when they bind (#4664).
- The SRT caller input now applies its socket options: the datagram socket a broadcast-client session asks for with `UdpConnect` is bound through `broadcast_net::udp_bind` with the session's `UdpOptions`, merged over the route's (before, `UdpConnect`'s options were ignored). `UdpSocketSpec` is `Serialize` (#4664).
- The `tls` feature no longer depends on `tokio-rustls` directly: `rtsps://` sources use `rtsp_runtime::tls`.
- `output::whep::{run_whep_with_tracker, run_whep_on_probed_with_limits}` are crate-private; `run_whep_on`, `run_whep_on_probed`, `WhepProbes`, `IceCounters`, `WhepLimits` and `source::whip::WhipRouteShared` exist only under the non-default `test-hooks` feature. `ingest_golden`, `test_seam` and every `*_for_test` function were already behind `test-seams`/`test-hooks`.
- `multimux::broadcast_auth` is no longer re-exported: a crate that registers an `AuthFactory` depends on `broadcast-auth` itself.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `MultimuxError::ArchiveScan` carries the reason as text (`ArchiveScan { reason }`, `#[non_exhaustive]`) instead of a `tokio::task::JoinError`.
- `TsHlsIdrStatus` and `route::DashWindowSegment` are no longer re-exported from `media-plane` and `dash-runtime`: import them from there.
- The default public API carries no test seam: `origin::limit` (with `Budget` and `classify`), `origin::limit_budget_test_app` and `origin::PreboundListeners` are visible only with the non-default `test-seams` feature (or crate-private); `render_mpd_at` and `render_ll_dash_mpd_at` are crate-private.
- `config::ReconnectPolicy` is no longer re-exported; use `broadcast_net::backoff::ReconnectPolicy` (#4560).
- `client_defaults` names `DEFAULT_SMOOTH_MAX_CHUNK_RUN` (100 000) and `DEFAULT_SMOOTH_MAX_CODEC_PRIVATE_DATA_HEX_LEN` (65 536), the values the Smooth library used to choose, and `MPD@minBufferTime` is 2 s in `output::dash` (#4560).
- `config::TsHlsIdrFallback` is multimux's own type again (same JSON: `"auto"`, `"never"`, `{"targets": N}`), mapped to `media-plane`'s `After`/`Never` with the unchanged numbers (3 targets, 6 s floor, held here as `IDR_FALLBACK_TARGETS`/`IDR_FALLBACK_MIN`); the segmenter and client timeline-jump thresholds (1 s back, 5 s forward slack) are held in `client_defaults::TIMELINE_JUMP`; `media-plane`'s `serde` feature is no longer enabled (#4560).
- `client_defaults` holds the DASH addressing bounds (1 000 000 timeline segments, 64 BaseURL candidates), the 4 KiB `UTCTiming` body limit and the DASH-IF ingest's 64 buffered samples and 65 536-byte read as named constants, so existing configuration behaves as before. Refs #4560.
- `client_defaults` also holds the TS-over-HTTP hold settle (500 ms) and section-gate capacity (65 536).
- RTMP, reconnect and FLV numbers live in `client_defaults` (`RTMP_CHUNK_LIMITS`, `RTMP_AMF0_LIMITS`, `RTMP_MAX_COMMAND_LEN`, `RTMP_MAX_FAILED_PUBLISH_ATTEMPTS`, `RTMP_CHUNK_SIZE`, `RTMP_WINDOW_ACK_SIZE`, `RTMP_PEER_BANDWIDTH`, `RTMP_PLAY_BUFFER`, `rtmp_server_session_config()`, `rtmp_client_session_config()`, `RTMP_PLAY_BOUNDS`) with today's values, so behaviour and config files are unchanged; the SRT handshake, ARQ bounds and channel capacities are `client_defaults::{srt_handshake_config, SRT_ARQ_BOUNDS, SRT_RX_CHANNEL_CAPACITY, SRT_UNROUTED_CHANNEL_CAPACITY}`; the pull sessions' buffering configuration (`ControllerConfig`, queue and track caps 16) is built in `client_defaults` instead of `Default`; `default_push_reconnect()` states `RetryLimit::Forever` explicitly.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `DEFAULT_HLS_BOUNDS` carries `max_playlist_failures: HLS_PLAYLIST_RETRIES_FOREVER` (`u32::MAX`): a pulled live playlist is retried for as long as the source runs, as before (#4243).
- `dvr.max_playlist_bytes` (default 4 MiB) is the DVR period-playlist ceiling that used to be `broadcast_hls`'s `MAX_PLAYLIST_BYTES`; an existing config file behaves as before. `client_defaults` gains `DEFAULT_HLS_LIMITS` and `DEFAULT_MPD_LIMITS` for the playlist and MPD parse bounds (#4489).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). The application now holds the numbers `Timeouts::default()` and `ReconnectPolicy::default()` used to supply: `source::default_timeouts()` (10 s connect, 10 s handshake, 30 s read idle, 10 s write) and `config::default_push_reconnect()` (1 s doubling to a 30 s cap, retried for ever), so a config file behaves as before.
- `Route::damage_policy` is a `config::DamagePolicyConfig` (same JSON), mapped to `broadcast_core::damage::DamagePolicy` by `DamagePolicyConfig::policy`.
- `ProgramEpoch` is deleted: `RouteHandle::epoch` returns `dash_runtime::server::PresentationEpoch`. The continuation arithmetic is `hls_runtime::server::HlsContinuation` and `PresentationEpoch::successor`; a numbering either cannot continue is logged and the program is not published, where it was clamped (#4441).
- `RtspProtocolError::Packetise` wraps `rtp_packet::Error`, and the RTSP push packetiser is `rtp_packet::payload::mp2t::Packetiser` (#4245).
- The reconnect state (attempt counter, the instant the current connection came up, and the rule that only a connection that stayed up for a healthy span restarts the series) is now `broadcast_common::backoff::ConnectionState`, the workspace's one such type, and the three state machines this crate kept are gone: `push::ReconnectEngine`, `origin::supervisor::Backoff` and the file reader each drive the shared type. `push::HEALTHY_CONNECTION` is deleted; the span is `Config::healthy_connection` (`healthy_connection_secs`, default `config::DEFAULT_HEALTHY_CONNECTION`, 30 s). `origin::Backoff::new`/`with_seed`/`production_default` take that span as an argument, and `Backoff` gains `mark_connected`. Migration: pass `config.healthy_connection` where a `Backoff` is built, and read `push::ReconnectEngine::attempts()` where the private attempt counter was inspected.
- `Config` gains `reconnect_first_wait`, `reconnect_max_wait` and `reconnect_growth` (JSON `reconnect_first_wait_secs`, `reconnect_max_wait_secs`, `reconnect_growth`; `with_reconnect_backoff`): a pull route's supervisor reconnect pacing, which the library chose before. The defaults are the values it used to hard-code (`source::DEFAULT_RECONNECT_FIRST_WAIT` 500 ms, `DEFAULT_RECONNECT_MAX_WAIT` 30 s, `DEFAULT_RECONNECT_GROWTH` 2.0).
- `avc_access_unit_parameter_sets` now comes from `broadcast-bitstream` and returns that crate's typed parameter-set wrappers; the WHIP path converts them into the `isobmff` newtypes. `NalCodec`, `access_unit_is_idr` and the other NAL/Annex B helpers move there too, and the crate gains the `broadcast-bitstream` dependency.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `source::srt::SrtDialer` is no longer a unit struct: build it with
  `SrtDialer::new(max_pes_unit_bytes)` (`SrtDialer::default()` is unlimited),
  and `source::srt::drive_socket` takes that ceiling as its third argument.
  Both carry the route's `Config::max_ingest_pes_unit_bytes`.
- `FileReaderConfig::max_file_bytes`, `with_max_file_bytes` and
  `DEFAULT_MAX_FILE_BYTES` are deleted: every container streams from disk in
  bounded memory, so the whole-file cap applied to nothing.
- `PushTransport::encode_media` and `PushTransport::send_media` are deleted,
  along with the track batch `PushTransportEgress::send` built. Every transport
  frames sample by sample through its per-connection `media_muxer`; a transport
  with no muxer is refused with `MuxError::NoMuxer`.
- `MediaMuxer` gained `discontinuity`: a cursor hand-off is a break the
  transport's own muxer must frame (a TS `discontinuity_indicator`, an RTMP
  timestamp rebase). A third-party transport now states what it does with a
  break instead of dropping it.
- `MultimuxError` gains the file route's own failures: `FileRead`, `FileWriterUnavailable`, `FileNotRegular` (built directly, no constructor), `FileChangedContainer` and `FileReaderCancelled`, which `media_plane::file_source::FileReaderError` no longer carries; its probe, demux and playout failures stay `MultimuxError::FileRoute`. `FileReader::run` and `SpawnedReader::handle` return `MultimuxError`.

### Fixed

- An in-progress LL-DASH segment and a segment's SCTE-35 events are looked up by the Trunk sequence, not the public number, so they work after a reconnect or a DVR restart (R11-h); waits for a not-yet-produced part or segment run in the route's blocking pool and are shed with `503` past it (R11-b); WHEP output auth sees the real peer or none (R11-n); the `output_auth` doc says `/metrics` is gated (R11-j) (#4711).
- After a restart over a damaged newest archive period, a catch-up request for a live-tail segment is served from the live trunk again (it answered `500` for every such request); a number the damaged period may hold answers `500`, logged and counted in the new `multimux_dvr_archive_read_errors_total` (#4637).
- `GET /catchup/init-p{N}.mp4` and `GET /vod/p{N}.m3u8` answer `500` (logged, counted) when the period's playlist exists but cannot be read or is rejected; only an absent or evicted period is `404` (#4638).
- A catch-up segment name has one spelling: `seg-+5.m4s` and `seg-005.m4s` are `404`, no longer aliases of `seg-5.m4s` (#4622).
- A route restarts over an archive whose newest period playlist is damaged: the sequence floor is rebuilt by `dvr-runtime` and logged (`DVR archive's newest playlist is damaged`) instead of failing the route (#4626).
- The catch-up live tail no longer passes `dvr-runtime` a segment start built from 90 kHz ticks read as nanoseconds; `LiveSegment` carries no start (see `dvr-runtime`'s changelog).
- The `whip_ffmpeg` publisher test requires an OpenSSL-built ffmpeg with the `whip` muxer: a GnuTLS build (Homebrew `ffmpeg-full`) publishes a P-224 DTLS certificate that rtc-dtls cannot verify (`ErrKeySignatureMismatch`), which showed as a 40 s "route never closed enough segments" timeout. Such a build is now a loud skip, and a hard failure under `REQUIRE_FFMPEG_WHIP` (set by `tools/run-oracles.sh local`), naming the cause.
- The DASH availability citation names ISO/IEC 23009-1:2026.
- The WHIP and WHEP `201 Created` `Location` is the path `/whip/session/{id}` (`/whep/session/{id}`), a relative reference (RFC 9110 section 10.2.2, RFC 9725 section 4.2), instead of an absolute URL on the unresolvable host `whip.invalid`; mediamtx's WHEP source PATCHed that host and dropped the session, and ffmpeg's `whip` muxer could not delete it. `fixtures/golden/webrtc/whip-response-headers.golden` is re-pinned for the `Location` line (reason in its PROVENANCE).
- A WHIP or WHEP offer that carries an `m=audio` beside its `m=video` is answered with the audio section declined (port zero) instead of being refused with a 400, so mediamtx and browsers that offer both now connect and receive the video; the WHEP answer announces the sender's SSRC with `a=ssrc` so a receiver can attribute the stream across sections.
- The WHIP input answers an offer that says `a=setup:passive` with `a=setup:active` and takes the DTLS client role, as RFC 8842 section 4.1 requires, instead of always answering `passive`; before, two passive ends never started DTLS and ffmpeg's `whip` muxer (which offers `passive`) timed out (found by the ffmpeg WHIP publisher test).
- The `rtp` input now takes the UDP socket a `test-seams` caller registered in `Config::prebound` for its address, as `ts_udp` already did; before, it ignored the hand-in and tried to bind the address again (found by the ffmpeg RTP route test, which now covers the input against an outside sender).
- The file source's ranged read grows its buffer as bytes arrive instead of zero-filling the demanded size first (#4450).
- The cache class and metric kind of a media resource, and the token-less segment and current-init names the catch-up and Smooth paths build, come from `hls_runtime::server::ResourceFile`/`SegmentFile::legacy_name`/`InitFile`; the field-counting classifier and the hand-built names are gone (#4440).
- WHIP and WHEP read their offers through `webrtc_runtime::offer::ParsedOffer::parse` and choose the DTLS role through `negotiate_setup`; the two near-identical parsers, the SDP helpers in `webrtc_session` and the doubled token-size constants are gone (#4444).
- Subtitle rendition names, `AUTOSELECT` and playlist URIs come from `hls_runtime::server::SubtitleRenditionDecl::for_pages`/`playlist_uri`, and the route registry names the primary playlist through `DEFAULT_PLAYLIST_NAME` (#4445).
- The segmenter, audio-follower and pending-publish bounds, and the container-probe prefix cap, are this crate's documented constants, as `media-plane` supplies none; behaviour is unchanged (#4380).
- The TS pre-programme hold (65 536 samples, 64 MiB) and the silent-PID settle (1 s) are this crate's documented constants (`source::{held_limits, ts_session_limits}`), as `media-plane` supplies none (#4380).
- The route registry and every driver-backed input size a program's `Trunk` rings through the one `source::live_trunk_config`; the four constant sets spelled in `route.rs` and `source/mod.rs` are one (#4446).
- `config::TsHlsIdrFallback` and `TsHlsIdrStatus` are `media-plane`'s types (re-exported), so the default and the bound exist once; the copies and the hand conversions are gone. `TsHlsCutPolicy` stays: its default (`idr_only`) deliberately differs from `transmux::SegmentCutPolicy`'s (#4439).
- A file route builds its `FileStreamLimits` from this crate's own documented constants (`file_stream_limits`), as `media-plane` supplies no default; the stale whole-file path documentation is gone (#4353, #4380).
- The RTSP push uses `rtsp_runtime::RTSP_DEFAULT_PORT`, and the DASH-IF ingest reads `Content-Length` and `Transfer-Encoding` through `headers` (#4447).
- Catch-up resolves `?program=N` to the archive the recorder writes through the same `dvr_runtime::layout::ProgramArchive::select`, with the route's multi-program flag, so a one-programme MPTS without a service id is read from the archive it was recorded into (#4442).
- The archive init file name is parsed by `dvr_runtime::layout::parse_init_file_name` (#4443).
- `dvr.max_queued_inits` (default 64) bounds the init generations a recorder's feed queues (#4362).
- A range reply slices the source `Bytes` instead of copying the span (#4469).
- The in-progress segment path no longer prints a request-controlled name to stderr, and a guard bans `eprintln!` in production code (#4468).
- A program moved to its own archive archives its backlog against the init each segment was closed under (#4455).
- A `Range` reply slices the shared body (`Bytes::slice_ref`) instead of copying the range (#4363).
- `GET catchup.m3u8` without `window_secs` streamed no longer materialises the whole archive several times: it reads period by period (two passes, the second streaming the body), so a request holds one period plus the response chunk; reads still go through the route's `catchup_concurrent_scans` permits. A sequence number claimed by an out-of-order later period is dropped as a conflict (#4358).
- The WHIP source drains the depacketiser's loss signals after every packet and logs the loss, and caps what it keeps (#4345).
- Removing a recording route (and shutting multimux down) now finishes its DVR
  recorders: each archives what it had closed but not archived and ends its
  open period with `#EXT-X-ENDLIST`, so `/vod/pN.m3u8` serves it as closed. A
  removal waits for an archive poll in flight rather than racing it.
- Archives no recorder writes any more were never pruned: the default archive
  after an MPTS move, a `<route>@<n>` archive of a service that left the mux,
  and every archive of a removed route kept all their periods. Such an archive
  is now pruned to the route's retention limits when it is left behind (a
  move, a service gone after a replace, a route removed) and, for every
  archive of a route that no recorder holds, when the route starts.
- A DVR recorder that could not take its archive directory's lock (a second
  multimux on the same `archive_root`, or a removed route's recorder still
  alive) kept a pinned Trunk cursor, so under `overrun: "stall"` live segment
  publication stalled until the media plane force-expired the pin. A waiting
  recorder now pins nothing: once it holds the lock it archives what the live
  ring still holds, and what the ring evicted meanwhile is counted in
  `multimux_dvr_gap_segments_total`. A recorder finished before it ever started
  counts every segment it saw there too.
- An EIT programme change on an SRT, UDP or HTTP-pull TS ingest no longer
  closes the DVR period (its `#EXT-X-ENDLIST` append and `fsync`) on the async
  ingest task while the route's programs lock is held: the ingest path only
  queues the bytes on the recorder's feed, and the roll runs in the next archive
  poll on the blocking pool. A failed roll is counted in
  `multimux_dvr_si_errors_total` per poll that retries it.
- EIT bytes that arrived while an archive poll held the recorder were dropped,
  so a programme roll and its `EXT-X-DATERANGE` started late; they are queued
  now.
- A recorder that started late (its archive lock still held by the previous
  run, or a slow predecessor flush) dated every archived segment late by the
  delay, the newest backlog segment in the future; segments are now dated from
  the end of the newest closed segment at the recorder's first poll.
- A catch-up period view (`/vod/pN.m3u8`) is closed (`VOD`, `#EXT-X-ENDLIST`)
  when the period's playlist ends with `#EXT-X-ENDLIST`, the archive's own
  notion of closed. A period the recorder closed on a duration or programme
  roll was served as `EVENT` until the next period had a segment, and for ever
  if the route stopped.
- A catch-up playlist, period view, init or segment request reads only the
  archive periods it answers from (one period for a period view and an init,
  the newest ones covering the window for `/catchup.m3u8?window_secs=`), where
  each ran a whole-archive scan; archive readers take no outer lock, so a
  segment request does not queue behind a playlist request.
- Every damage report a pulled input's session publishes (`Event::Damage`) now
  reaches the route's log and the `multimux_source_damage_total` counter. The
  session host consumed the event without feeding it to the driver, so the
  pull-family inputs reported nothing. The run that a route's `damage_policy`
  ends at a report also keeps that report: a failed step's events are handed to
  the route before its publisher slot is released.
- The oracle tests that write a playlist/segment tree and run `mediastreamvalidator` or `ffprobe` over it use a scratch directory unique to the process and to the call (`test_fixtures::process::scratch_dir`), instead of a fixed `target/<tag>` path. Two suites running at once in one checkout (two loops, or a local gate beside CI's) deleted and rewrote each other's tree mid-run, which the oracle then reported as a stale playlist or a missing media file (#4072).
- Every optional feature builds on its own with `RUSTFLAGS="-D warnings"`. `--features whip` no longer imports the test-seam-only `RouteConfig`, the test-seam helper `register_session_for_test` is gated on `whip` as well as `test-seams` (it is only ever called from `whip`'s `from_spec`), and `test-hooks` declares `whip`, whose signalling seams it re-exports (#4083).
- TS and FLV `file` inputs stream from disk in bounded memory instead of being read whole, so a large slate/filler/loop asset no longer makes the origin's memory grow with the file. Each loop pass re-opens and re-identifies the file: a longer file simply plays longer, while a file replaced by a different container fails with `FileReaderError::FileChangedContainer` (#4057).
- A DASH-IF ingest client that half-closes its write side once its request is sent still receives the answer. The origin serves HTTP/1 with half-close enabled, where hyper otherwise read the peer's FIN before the response was written and dropped the pending answer as an unexpected EOF, so the publisher lost the status code of its upload (#4063).
- A request the ingest route refuses before reading its body (a path outside the publishing point, an unsupported method, an oversized declared length, a refused `Begin` or chunk, an oversized or over-budget body) is answered before the connection closes: the remaining body is drained first, bounded in bytes and time, so the answer is followed by an orderly close instead of a reset that discarded it (#4063).

### Changed

- WebRTC transports are built with a 1024-packet SRTP/SRTCP replay window and drop an association after 16 undecodable DTLS records in a row (`MediaTransportBounds::{replay_window, max_consecutive_bad_dtls_records}`, #4707).
- TS inputs (live and file) pass the demuxer's new totals: 512 programmes, 2048 elementary PIDs and 64 MiB of in-progress PES buffers across all PIDs.
- `client_defaults::SRT_CHANNELS` replaces `SRT_RX_CHANNEL_CAPACITY`, `SRT_UNROUTED_CHANNEL_CAPACITY` and `SRT_SEND_CHANNEL_CAPACITY`, and adds the delivery (4096) and accept (64) capacities the SRT adapter used to choose; the values behave as before (#4702).
- `client_defaults::SRT_MAX_BW` (1 Gbit/s, the value the SRT adapter used to choose) is the LiveCC cap passed to every SRT connection (#4679).
- An HTTP pull whose action names an empty byte range fails the request with a typed error instead of sending a `Range` header (#4672).
- Push sessions and TS-HLS segments fill at most 10 s of PCR gap with PCR-only packets; a larger gap is marked discontinuous and reported as segmenter damage, where it used to ask for output in proportion to the jump (#4668).
- The TS-HLS catch-up hold (1 s, the value the library used to choose) is the origin's own `TS_CATCH_UP_HOLD` and is passed through `SegmenterLimits::ts_catch_up_hold`.
- README and test comments describe CMAF output as accepted by Apple's `mediastreamvalidator` and read back by GPAC, Bento4 and FFmpeg, with constraints from DASH-IF IOP v4.3 and CTA-5001-E, and cite no ISO/IEC 23000-19 clause (#4649).
- A VP8 track is named `vp08.PP.LL.DD` (`vp08.00.00.08` for WebM input) in the DASH, LL-DASH and HLS manifests instead of the bare `vp8`, matching the `vp08` entry transmux now writes; the origin header golden's master playlist `content-length` is 84 to 94 for the same reason.
- The file source's ranged read uses `isobmff_tokio::read_up_to` instead of its own copy (#4450).
- The DVR recorder's fault handling (panic fail-closed, locked directory, programme-roll and creation failures, predecessor handover and archive release, orphan pruning) is decided by `dvr_runtime::lifecycle`; the route only drops a stopped slot and logs and counts the events it returns (#4277).
- The origin supervisor's default backoff takes its values from `source::DEFAULT_RECONNECT_*` instead of repeating them. #4447
- The HLS pull client's `ClientBounds` carries `max_outstanding_resource_fetches` (32, `HLS_MAX_OUTSTANDING_FETCHES`); a live playlist never has that many segments, so live behaviour is unchanged. #4368
- The Smooth origin passes its advertised-bitrate estimate (64 to 320 kbit/s audio, 0.5 to 20 Mbit/s video, 4 bits per pixel, 1280x720 and 48 kHz stereo assumed) as a documented constant, unchanged in effect. #4489
- Adapts to media-plane's caller-supplied `SegmenterTargets`, `TsSessionLimits::read_bytes` and `ArchiveOverrun` without `Default`; the values are the ones in effect before. #4489
- The retry-after, trunk wake cap, push flush timeout, subtitle rendition slots, spliced segments kept and WHEP inbound silence numbers live in one `defaults` module, each documented with what it bounds. #4381
- `config::validate_host_port` delegates to `srt_runtime::SrtUrl::parse_endpoint` instead of building a throwaway `srt://` URL. #4447
- The hand-over and track-change log bounds, the stalled-publish wait, the leader-duration history and the file route's per-drain sample bound are named constants passed to `media-plane` (#4380).
- The trunk ring bounds and the per-session program bound are named constants (`BASE_TRUNK_LIMITS`, 64 programs), passed to `media-plane`'s now-required `TrunkConfig::new(TrunkLimits { .. })` and `IngestConfig::new` (#4380).
- The un-cut hold of every segmenter (7200 samples, 512 MiB per track) is a named constant, `PENDING_LIMITS`, passed through `media-plane`'s `SegmenterLimits` and `AudioFollowerLimits` (#4379).
- Call sites follow the caller-supplied bounds of `hls-runtime`, `smooth-runtime`, `dash-runtime`, `rtsp-runtime` and `srt-runtime`: the origin, the RTSP push and the SRT sockets hold their own numbers (#4388, #4389, #4390, #4489).
- The file-input Matroska stage reads under the origin's own stated caps; `broadcast-matroska` no longer supplies any (#4385).
- The MP4 file source holds the ISO BMFF caps itself (`ISOBMFF_LIMITS`, today's values) now that `isobmff` supplies none (#4377).
- WebRTC transports are built with a clock origin read once and the recommended 100 remote candidates (`webrtc_session::transport_bounds`), as `webrtc-runtime` now takes both from the caller (#4432, #4393).
- Digest verifiers are built with `config::DEFAULT_DIGEST_LIMITS` (one hour nonce lifetime, 65 536 replay pairs: the values the library used to fix), as `broadcast-auth` now takes them from the caller (#4392).
- programme tracking passes its own documented bounds (65 536 gate keys; five sync bytes, all strides) to `dvr-runtime`; behaviour unchanged (#4384, #4399).
- dependencies only tests/examples use moved to dev-dependencies (#4414).
- Every TS-carrying input (TS-UDP, TS-HTTP, SRT, HLS pull) bounds the probe backlog of all its PIDs together at 64 MiB, beside the 4 MiB per PID and the route's PES ceiling, so a hostile PMT cannot multiply the per-PID bound (#4338).
- Every `broadcast-client` pull session (HLS, DASH, Smooth, TS-HTTP, RTSP) is configured with the route's `healthy_connection` span (`ReconnectPacing`), so the client's retry series restarts after the span the multimux configuration names; the default is unchanged (30 s).
- The pull-session verdict maps `broadcast_client::AttemptFailure` to a `MultimuxError`; the event matching and the `"DESCRIBE"`/`"SETUP"`/`"PLAY"` string matching are gone.
- The protocol pieces the origin and push adapters hand-rolled now come from
  their owners: resource filenames and in-progress-segment serving from
  `hls_runtime::server::{resource, HlsOrigin::stream_in_progress_segment}`, the
  inband SCTE-35 `emsg` splice from `hls_runtime::server::event` (built through
  `timed_metadata::convert::event_emsg`), program archive naming from
  `dvr_runtime::layout::ProgramArchive`, catch-up playlist rendering from
  `dvr_runtime::read::render_catchup_playlist`, HTTP Range selection from
  `dvr_runtime::layout::ProgramArchive` and the archive family listing and
  sequence floors from `dvr_runtime::fs::family_seq_floors`, catch-up playlist rendering from
  `dvr_runtime::read::render_catchup` and the live tail's archive numbering from
  `dvr_runtime::read::LiveSegment::from_trunk`, HTTP Range selection from
  `broadcast_common::range_request`, the RFC 2250 row batching and 90 kHz RTP
  timestamp from `transmux::rtp`, and the MP2T announce media section from
  `rtsp_runtime::sdp::MediaDescription`. Behaviour and every golden are
  unchanged.
  A catch-up playlist names an archived init only when the archive keeps one
  (`dvr_runtime::layout::init_file_name`), and the init route answers the
  same question the same way: no invented `init-p{N}.mp4` for an archive
  that has none.
- `source::sdp::parse_tracks_multimux` and `source::TrackInit` are deleted: no
  non-test caller existed and both sources read SDP media sections through
  `transmux::sdp_track`. The shared SDP golden loses its `multimux.txt` row.
- The RTMP push opening sequence and the publish URL split come from
  `rtmp-runtime`: `rtmp_runtime::flv::publish_open` plans the messages and
  `rtmp_runtime::flv::PublishTarget::parse` names the `app` and stream key
  (`origin`'s `rtmp_app_and_stream_key` is deleted). The bytes written and the
  RTMP push wire golden are unchanged. The tracks come from
  `transmux::publish_tracks`: a track whose `avcC` cannot be serialised or whose
  AAC `esds` carries no AudioSpecificConfig now fails the setup with
  `RtmpProtocolError::Flv` instead of publishing an empty sequence header, and
  multimux only frames and writes each planned message.
- The DASH live-origin engine (Period planning, MPD assembly, the per-program
  window/track-spec state and the rendered-MPD cache) moved to
  `dash_runtime::server` (issue #4229); `output::dash`/`output::ll_dash` keep
  only the axum route glue. `output::dash::format_iso8601_for_test` is
  deleted (`dash_runtime::server::format_iso8601` replaces it, which renders
  through `broadcast-dash`'s `xs:dateTime` writer), and the program's DASH
  epoch is handed to `dash_runtime::server::PresentationEpoch::of` from the
  epoch `publish_program` computed (archive floor and carried-over numbering
  included) instead of being re-derived from a fresh presentation.
  `start_number` (the `SegmentTemplate@startNumber` the MPD advertises) is
  `dash_runtime::server::start_number` and reports the same number.
- The RTMP and WHIP ingest sessions announce their programme through
  `media_plane::ts_session::ProgramTracker`'s deferred establishment instead of
  two hand-written copies of that gate; the event sequence is unchanged. WHIP's
  samples held before every track's parameter sets arrive are now bounded by
  the tracker's `MAX_HELD_SAMPLES`/`MAX_HELD_BYTES` (oldest dropped first)
  instead of growing without limit, and its in-band `avcC` is completed by
  `transmux::complete_avc_config`.
- The WebRTC protocol logic a WHIP/WHEP session needs now comes from
  `webrtc-runtime` instead of being re-implemented here: the ICE fragment
  parse/validate/restart plan (`webrtc-runtime::ice_fragment`), the per-viewer
  RTP stamping and liveness classification
  (`webrtc_runtime::whep::viewer::WhepSession`), the transport timer floor
  (`MediaTransport::timer_fire_at`/`timer_due`/`timer_floor`) and the rebuild
  of a decrypted RTP packet (`DecryptedRtp::to_wire`, which replaces this
  crate's private `rebuild_rtp_wire`). No behaviour changes: the same wire
  bytes, the same `200`/`204`/`4xx` answers and the same goldens.
- The DASH and LL-DASH MPDs open a new `Period` at a segment the segmenter
  marked discontinuous (ISO/IEC 23009-1 §5.3.2), and `RouteHandle::add_segment`
  keeps the segment's own discontinuous bit instead of discarding it.
- `PushTransportEgress` forwards `SampleCursorItem::Discontinuity` to the
  connection's muxer; it used to fall through the cursor's catch-all and drop.
- Every network TS ingest route supplies a PES unit ceiling to the streaming
  TS demux, which now defaults to unlimited. The ceiling is the new
  `Config::max_ingest_pes_unit_bytes` (`with_max_ingest_pes_unit_bytes`,
  optional in JSON, `null` for unlimited): its default is
  `DEFAULT_MAX_INGEST_PES_UNIT_BYTES` (4 MiB), the bound TS-over-UDP,
  TS-over-HTTP, SRT (both modes) and HLS-pull applied before, so no deployed
  origin loses it, while a caller may raise it, lower it or remove it. File
  playout keeps the demux's unlimited default.
- A Program Stream file source streams through `media_plane`'s
  `StreamContainer::MpegPs` / `transmux::StreamingPsDemux`, and a Matroska/WebM
  source through `StreamContainer::Matroska` /
  `transmux::MatroskaDemux`; live memory is the session's `FileStreamLimits`,
  never the file's length.
- Push outputs mux one sample at a time through one per-connection muxer:
  `PushTransport::media_muxer()` hands out a `MediaMuxer` (announce the track
  set, feed one drained sample, flush at an idle boundary), and
  `PushTransportEgress` is its one driver — no push path builds a `Media` per
  batch or per sample any more. The SRT and RTSP transports keep a
  `transmux::TsMuxStage` (one interleave window, flushed once per drain pass
  by `PushTransportEgress::flush_mux`, so an idle-or-ended stream does not
  leave its last frames queued); RTMP frames each sample through
  `transmux::RtmpMuxStage` through the same hook, so publishing no longer
  materialises the media IR. `MuxError::Rtmp` carries that muxer's own errors.
  The WHEP output packetises one sample with
  `transmux::packetise_video_sample`, without building a `Track` (#1024,
  Phase 4).
- The live DASH/LL-DASH MPD renders from track specs and a segment-summary log
  instead of building an empty-sample `Media`, so a manifest refresh never
  materialises the IR.
- The RTMP push transport frames each sample through `transmux::RtmpMuxStage`
  instead of building a one-sample `transmux::Media` per sample, so a push no
  longer materialises the media IR to publish. `PushTransport` gained
  `media_muxer()`, the per-sample hook `PushTransportEgress` feeds directly,
  and `MuxError::Rtmp` for that muxer's own errors. The WHEP output packetises
  one sample with `transmux::packetise_video_sample`, without building a
  `Track`.
- Every file input streams from disk and is no longer capped or refused for its size: `FileReaderConfig::max_file_bytes` applies to nothing (#4057; Matroska joins in Phase 5 slice 4). MP4 playout reads the byte ranges `Mp4Demux::seekable` asks for (one bounded seek-and-read each), so an MP4 of any size plays, loops, and re-creates the stage per pass.

## [0.21.0] - 2026-11-22
### Breaking

- `RouteHandle::with_archive_floor` takes a `broadcast_hls::MediaSequence`, not a bare `u32`, so a Media Sequence Number keeps its type at the API boundary; a value past the `u32` sequence domain clamps to `u32::MAX` rather than wrapping (#3991).
- Wall-clock instants in the public API are `jiff::Timestamp`, not `std::time::SystemTime`: `RouteHandle::presentation_origin`/`created_at`, `output::dash::render_mpd_at`/`render_ll_dash_mpd_at`, `output::ll_dash::render_ll_dash_mpd_at` and the `format_iso8601_for_test` seam. Rendered `availabilityStartTime`/`publishTime` are byte-identical. Migration: pass a `jiff::Timestamp` (read `jiff::Timestamp::now()` where a `SystemTime` was taken). The crate builds against `broadcast-common` 14, `broadcast-auth` 0.9 and `broadcast-hls` 0.9 (the jiff 1.0 epoch), so a consumer must move those siblings with it (#3966).
- The DVR archive format is replaced by `dvr-runtime`'s (#3929, part of #3687). Each period is a media file (`pN.m4s`/`pN.ts`) plus an HLS media playlist `pN.m3u8` that indexes it with `EXT-X-BYTERANGE`, carries each segment's exact Trunk timing in `#EXT-X-RUSTBROADCAST-TIMING`, names the period's one fMP4 init with `EXT-X-MAP` and marks EIT programme boundaries with `EXT-X-DATERANGE`. The `pN.idx` JSON sidecar and the `pN.event.json` programme sidecar are gone. Archives written by multimux 0.20 and earlier are not readable and there is no migration: a route over such an archive scans it as empty. A period now also rolls on a sequence gap, on a segment longer than the playlist's target duration and before the playlist would exceed the HLS size limit.
- Removed from the public API: `dvr::DvrRecorder`, `dvr::DvrError`, `dvr::IndexEntry`, `dvr::EitProgramme`, `dvr::InitGeneration` (use `dvr_runtime::InitGeneration`) and `DvrRecorder::needs_poll`/`needs_poll_for_init`/`poll_and_persist`/`poll_and_persist_inits`/`feed_si`/`with_seq_offset`/`rebuild_index`/`current_programme`/`overrun_policy`. `dvr` keeps only `DvrConfig` and `ArchiveOverrunSerde`; a consumer that needs archive types depends on `dvr-runtime`.
- `MultimuxError::Dvr(DvrError)` is replaced by `MultimuxError::ArchiveScan(JoinError)` (the archive scan behind a route's sequence floor did not run to completion); `DvrConfig::validate` returns `MultimuxError::ConfigInvalid` naming `ArchiveRoot`, `Retention` or `PeriodDurationSecs` (the rules are `dvr_runtime::ArchiveConfig::validate`'s). New `DvrConfig::to_archive_config`.
- `config::TsHlsIdrFallback::falls_back` is removed; nothing consulted it (#3686).

### Added

- `source::rtmp::RtmpRoute::with_listener(name, listener)`: an RTMP ingest route over a caller-bound listener, so a caller that must know the port before the route starts hands the live listener in instead of reserving a port and racing to re-bind it. A config-driven `InputSpec::Rtmp` route also consumes `Config::prebound` (#4157).
- Catch-up routes take an optional `program` query parameter naming a program by its `program_number` (`catchup.m3u8?program=1538`, `vod/p{N}.m3u8?program=1538`, `catchup/…?program=1538`) that reads `<route>@<program_number>`; absent (or `0`) reads `<route>/` exactly as before, and `?program=<dvb_service_id>` is an alias of it. Every URI the playlists of a named program list carries the parameter, and a live-tail init the shared resource route does not serve is served under `catchup/`. A program with archived segments but no live program (gone after a replace, or not yet announced since a restart) is served from the archive alone; a `program_number` the route neither serves nor found archived answers `404` and builds no archive reader (#3950).

### Changed

- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).
- `DvrConfig::default()` now has `period_duration_secs: 10800`, the same default serde applies (the derived `Default` gave 0) (#3666).
- Recording runs through `dvr_runtime::fs::FsRecorder` on the blocking pool, with the route's monotonic clock for period age and an arrival-anchored wall clock for every archived segment's `EXT-X-PROGRAM-DATE-TIME`; EIT programme tracking is `dvb_si::epg::PresentEventTracker` inside the recorder. Writer events are logged (`NotDurable`, eviction failures, gaps) and drive `multimux_dvr_pin_rearmed_total`; a failed programme transition is retried on the next feed and each failed attempt counts in `multimux_dvr_si_errors_total`. A store failure keeps the segment and retries it on the next poll instead of dropping it.
- A program's DVR recorder is created on the blocking pool by its first poll, never while `publish_program` holds the programs lock; its pinning cursor is taken when the program is built, so nothing closed meanwhile is missed. A program that continues another (a reconnect, or the first program of a route that replaced another) archives its predecessor's unarchived tail (starting a predecessor recorder that is still backing off) and then takes the predecessor's recorder over with `FsRecorder::succeed`, so the archive directory's lock is never released in between (a release followed by a fresh create was refused now and then while another thread spawned a process, which briefly shares the just-closed lock); a final poll that fails, or a predecessor recorder that still cannot start, is retried once and a second failure is counted in `multimux_dvr_predecessor_flush_failed_total`. A recorder refused by another holder of the lock warns, counts `multimux_dvr_archive_locked_total` and retries on a backoff (250 ms doubling to 30 s), not on every ingest tick. Segments lost before the recorder consumed them count in `multimux_dvr_gap_segments_total`. The program's EIT tracker runs from its first TS bytes, so a programme known before the recorder exists reaches it. Init generations are read and drained under one guard, so an init change queued during a poll is handed over on the next one instead of being dropped.
- Catch-up reads through one `dvr_runtime::fs::FsArchive` per route, held on the `RouteHandle` and released with it; the process-global index cache and its admin-drain release (`catchup::drop_route_cache`) are gone. Unreadable periods and two periods claiming one sequence number are logged per request instead of silently skipped. `catchup/init-p{N}.mp4` serves the byte range the period playlist's `EXT-X-MAP` names, and a period's `vod/p{N}.m3u8` is finished once a later period holds a segment.
- The catch-up playlist's live tail maps each segment to the init generation it was closed under; it used to name generation 1 for every live segment, so after a reconnect with a new init the tail advertised the previous run's init.
- The remaining `std::sync::Mutex` slots (RTMP/WHIP accept queues, pre-bound sockets, `PreboundBinds`, `ingest_golden::Recorder`'s log) are `parking_lot::Mutex`, so `PreboundBinds::{tcp,udp}` and `Recorder::new`/`Recorded` take `parking_lot` locks and there is no poison handling (#3971).
- `push::drive_push`'s decisions are `media_plane::push_session::PushSession`'s: connect-time negotiation, mid-stream renegotiation, loss accounting, drop-versus-reconnect classification, setup, flush outcome and give-up now come from the sans-IO core, so there is one copy of each decision. The loop keeps only its awaits (connect, setup, the bounded flush, backoff), logging, redaction and `PushMetrics`, which is read from the session's counters plus the transport's written bytes. `push::SendMediaError` implements `media_plane::push_session::PushErrorKind` (mux failure drops the item, transport failure reconnects) (#3930). A connection whose connect-time negotiation fails or is refused is closed before the backoff, instead of being dropped unclosed, and a redundant second connection is closed too (#3987).
- `PushMetrics::bytes_sent` now reports the payload bytes written over the transport (it was never incremented and always read 0), and `samples_dropped` now also counts samples skipped by cursor lag and samples that arrive while disconnected, not only mux failures (#3930).

### Fixed

- A multi-program (MPTS) route records every program: each program has its own DVR archive with its own lock, sequence floor (read from disk per archive at start), retention and EIT tracker, so the second program is no longer refused by the first one's archive lock and left pending for good (#3950). Every archive holds exactly one service, chosen by service, never by the program's position in the PAT. `<archive_root>/<route>/` holds: a non-TS source's single program, as before; on a TS input with `dvb_service_id` set, only the program whose `program_number` is that service id, wherever it sits; on a TS input without `dvb_service_id`, its program only while the input carries exactly one program (an SPTS records exactly as before). Every other program records into `<archive_root>/<route>@<program_number>/` (the DVB `service_id`), and tracks its own service's EIT when `dvb_service_id` is set. Once an input without `dvb_service_id` announces a second program (or the route finds per-program archives at start), every numbered program moves to its own archive from its next archive poll, the one that was in `<route>/` included; its earlier recording stays there. **Set `dvb_service_id` on an MPTS input** to choose which service the default catch-up URL serves. A non-default program without a `program_number` is not recorded and logs a warning. Retention (`retention_periods`, `retention_bytes`) applies to each program archive separately, so one route can use up to its number of programs (at most `max_programs`) times `retention_bytes` of disk. On a replace or reconnect each archive's recorder passes to the program of the same service (a reconnect that renumbers the programs included); a service missing from the successor's announcement is archived to its last closed segment and its recorder released at once, and a successor of the same archive numbers above it. A DVR route name is now limited to 249 bytes (`dvr::MAX_DVR_ROUTE_NAME_LEN`), checked by `POST /admin/routes` and reload as well as at startup (`Route::validate_standalone` now includes the DVR rules). An archive root that exists but cannot be listed fails the route's floor scan (`MultimuxError::ArchiveList`) instead of reading as empty, and each program archive's floor is read under the route's own spelling, so a case-only rename on a case-insensitive filesystem continues above it.
- The SRT push continuity-count tests negotiated the 120 ms minimum TSBPD latency, so a scheduler stall on a loaded machine exceeded the too-late threshold and the receiver skipped payload before the continuity counters were checked. They now negotiate a 3000 ms latency and assert the receiver's `SocketStats` are all zero, so the continuity check again measures the push path rather than SRT's expected too-late drop behaviour (#3552).
- The two SRT caller loopback tests bound every wait (server accept, server send, and the first `Trunk`) at 30 s and name the stalled stage, so a caller handshake that never completes now fails the test instead of leaving it parked forever on `await_first_trunk` (#3847). The `broadcast-client` SRT caller fix behind it is in that crate's changelog.
- `HttpLimits::from(&Config)`'s field mapping, the per-IP connection table's pruning, `classify_path`'s ops-route labels and the literal cap values have tests (audit 21 findings 49 and 53, #2944/#2948).

### Tests

- Tests encode Basic credentials through `broadcast_common::base64`, the `base64` dev-dependency is removed, and the digest-expiry test drives `Verifier::with_clock` with a `jiff::Timestamp` (#3957).
- The archive floor keeps its Media Sequence Number type: `with_archive_floor` of `7` sets the floor to 7 and a floor past the `u32` domain clamps to `u32::MAX` instead of wrapping (#3991).
- DVR configuration is pinned: `DvrConfig::validate` names `ArchiveRoot`, `Retention` and `PeriodDurationSecs` for each failing rule, `Route::validate_dvr` reports `RoutesDvr`, the default period is 10800 s, `retention_active`, `with_dvb_service_id` and every `ArchiveOverrunSerde` token and policy are asserted (#3666).
- A restarted route numbers above its archive floor and its archive scans with no sequence conflict, while a run without the floor does conflict (#3941); a failing EIT programme transition is counted in `multimux_dvr_si_errors_total` per attempt; an init change reaches the recorder without a new segment and the next segment opens a period that starts with the new init; a dropped route releases its archive reader; `catchup/init-p{N}.mp4` serves each period's own init and is 404 for a TS archive or an unknown period.
- Config validation boundaries (route name length, `declared_bandwidth_bps`, timeouts, reconnect backoff cap), audio rendition URI safety and selector shape, `manifest_paths` per output kind and the overlapping-path collisions, every `Config`/`UdpSocketSpec`/`PreboundBinds` setter, the SRT `latency` millisecond deserialiser and the serde defaults, the `Phase`/`TsHlsIdrFallback`/`ProgramDateTimeSource` labels and `SignedUrlKeySpec`'s redacted `Debug`, and `HostClock::real_duration` are pinned (#3667, #3668, #3669, #3670, #3671, #3672, #3673).
- `serve` wiring of push outputs is tested end to end: an `rtmp_push` output publishes with the URL's app and stream key to a real RTMP server while the HTTP outputs still serve, an `rtsp_push` output dials its destination with `OPTIONS`, and `OutputKind::is_push` is true exactly for the push kinds (#3679); an SRT listener-mode route serves a stream a real SRT caller publishes (#3680).
- The Prometheus upkeep task starts inside a runtime and not outside one (#3682); an immediate not-found is not a timed-out blocking wait while an awaited, expired one is, the caller's not-found status is honoured, and a route that does not hold the cold playlist answers 503 without `Retry-After` (#3683); `/healthz` is 200 with an empty body (#3684).
- The push reconnect loop sleeps out its backoff: with a live sample stream an inert destination is dialled again only after the floor elapses and the loop turns over a handful of times instead of spinning for the whole wait, and a cancel during the wait returns within 100 ms (audit 23 finding 224, #3888).
- DASH output numbering and track selection are pinned: `startNumber` is the epoch's first number (6 for an archive floor of 5, not a constant), and an opaque teletext-shaped track is not representable while a video track is (audit 23 finding 223, #3887).
- Catch-up playlist shapes are pinned: a TS route advertises `.ts` segment names, `window_secs=0` means no bound (EVENT is claimed) while a positive window omits the claim even without retention, a finished period carries `ENDLIST` but the latest does not, `pNNN.m3u8` parses to its own number, and an init request for a period the archive does not hold, or for a TS archive, answers 404 (audit 23 finding 222, #3886).
- The spliced-segment cache key is pinned to the whole identity (sequence number, source address and length, event set), its oldest entry is evicted at capacity, the over-32-bit `emsg` id fold stays unique, `latest_progress` names the open segment with its part count, and a whole-segment request at the live edge still streams (audit 23 finding 221, #3885).
- The idle-write-timeout body wrapper forwards its inner body's exact size (a 4 KiB body reports `Some(4096)`), and a whole-body response served over HTTP/1.1 and h2c still carries `Content-Length` instead of falling back to chunked (audit 23 finding 220, #3884).
- The pull-queue limits (`MAX_HTTP_BODY_BYTES`, `LIVE_EVENT_QUEUE_BYTES`, `SEGMENTED_EVENT_QUEUE_BYTES`) are asserted as their literal sizes, and `report_driver_progress` promotes the route only when the driver is actually live (an establishing driver leaves a failed/reconnecting route alone) (audit 23 finding 219, #3883).
- The three metrics wired but previously unread are pinned through the Prometheus recorder: dropped TS backlog samples increment `multimux_ts_backlog_dropped_total` by their count, reconnects increment `multimux_source_reconnects_total{route}`, and a blocking-wait guard raises and restores `multimux_active_blocking_requests` (audit 23 finding 218, #3882).
- The admin/metric label literals are pinned: every `HealthState` name, every `Budget` label and every input `kind` token is asserted verbatim, and `RouteRuntime`'s `Debug` names the route without its credentials (audit 23 finding 217, #3881).
- The admin registry is pinned: a case-only name variant collides, a name lock is pruned only once unreferenced (and still excludes a second holder), a push output does not become a serving output, shutdown drains every route, a dropped half-built runtime cancels and aborts its tasks, a duplicate `Authorization` header is a 400, and a parked request follows at most `MAX_REDISPATCHES` replacements (audit 23 finding 216, #3880).
- Route replacement continuity is pinned: the sequence floor is the higher of the archive and the origin's next number, retiring a route cancels its token, a rival publisher cannot take over a program the route is already receiving (while re-publishing the same trunk logs no warning), a failed reload restarts every route it stopped, and the DVR archive floor is read from disk (and is 0 without DVR) (audit 23 finding 215, #3879).
- Subtitle rendition declarations are pinned: an empty set, one past `MAX_SUBTITLE_RENDITIONS`, and an identity-count mismatch are all refused (the cap itself is accepted), the master gains `TYPE=SUBTITLES` only for a valid set, the route's accessor reports every declaration, and the sibling playlist carries `#EXT-X-PROGRAM-DATE-TIME` exactly when the route asks for arrival dates (audit 23 finding 214, #3878).
- Route DVR wiring is pinned: an unchanged init is not queued twice (and a route without DVR queues none), a successful persist drains the queue to the newest generation, an idle poll does not re-enter the recorder, the audio rendition init lands on its own origin, and feeding a genuine DVB-T capture through the route sets the recorder's EIT present event (audit 23 finding 213, #3877).
- Per-segment DASH track-spec history is pinned: a mid-stream track-set change describes only the segments at or after its first segment, a revision naming an earlier start replaces the pending entry, and the superseded entry is retired exactly when the window's oldest listed segment reaches its boundary (audit 23 finding 212, #3876).
- The OS-entropy helpers are pinned: two SRT entropy seeds differ and are never all-zero/all-one, `seed_entropy` never returns 0 or 1, 256 RTP SSRC draws all have the forced low bit set, and eight fresh `Backoff`s step differently, so a constant seed can no longer ship a predictable secret or a lockstep reconnect storm (audit 23 finding 211, #3875).
- The unparseable-URL redaction fallbacks pin their `://` boundary arithmetic: a credential-bearing RTSP URL the parser rejects (and a two-character-scheme S3 one) is masked to `***@`, and a destination URL collapses host plus tail to `<redacted>`, so an off-by-N cannot leak userinfo or an RTMP stream key (audit 23 finding 210, #3874).
- Push egress: the unselected-sample counter's per-drop increment, `renegotiate`'s unchanged-set acceptance versus a mid-session change refusal, and the `Lagged`/`Degraded` loss-report warnings are covered, so a constant counter, a refused identical set or a silently ignored loss report fails a test (audit 23 finding 225, #3895).
- RTMP push: the app the server sees, the transport `Debug` state, the once-per-connection refused-track warning and its count, the byte total `send_media` reports, and the not-connected refusal after `close` are covered (audit 23 finding 226, #3896).
- RTSP push: the 90 kHz `rtp_timestamp` scaling at 0/1/2 s, a non-2xx OPTIONS reply failing `connect`, and the transport's own streaming mux continuing its continuity counters across batches are covered (audit 23 finding 227, #3897).
- SRT push: `with_srt_config` keeps the supplied handshake, `Debug` reports the connection state, the transport's own streaming mux continues its continuity counters, and `close` both refuses further sends and releases the socket are covered (audit 23 finding 228, #3898).
- Every ingest route type reports its configured stream name and a non-empty `Debug` naming its type, and DASH pull's `allow_cross_origin` extra is pinned (audit 23 finding 229, #3899).
- DASH-IF ingest: the exact body cap (declared and streamed, cumulative across frames), the path prefix check, the running-health guard, and duplicate segment numbering are covered end-to-end (audit 23 finding 230, #3900).
- RTMP ingest: route drop releases the listen port, the test read seam returns real events, establishment is announced once and late tracks are ignored, app mismatch, terminal read teardown, `session_count`/`wait_for_sessions`, and the small test trunk config are covered (audit 23 finding 231, #3901).
- The pull host's track-change detection, finite-end handling, retry/permanent failure classification, connection-failure reason, dropped-task abort and TLS handshake failure are pinned by tests (audit 23 finding 232, #3902).
- The file reader's inclusive size cap, PTS-delta pacing arithmetic and the route loop's sleep-until-due branch are pinned by tests (audit 23 finding 233, #3903).
- SRT's clean peer shutdown maps to `Ok(())` while a silent peer fails, in both listener and caller modes, and the route's stream id and latency reach the handshake config (audit 23 finding 234, #3904).
- An IPv6 UDP bind or multicast group is bracketed in the session URL, with the IPv4 and IPv6 cases asserted separately (audit 23 finding 235, #3905).
- The segmenter glue's `InitFrom` init publication, flush part/segment counters, zero-production counter suppression, and the subtitle follower's source-track pairing (including the borrowed-handle path) are pinned by tests (audit 23 finding 236, #3906).
- The LL-HLS subtitle-slot mount gate, `_HLS_skip=v2` parsing, the DASH-pull segment window, the RTSP/Smooth drive error path, the scaffold clock helper and the farewell's multi-message write are pinned by tests (audit 23 finding 237, #3907).
- `tests/it/push_drive.rs` reads `PushMetrics` back after a scripted `Trunk` run (samples sent/dropped, connects, bytes) and drives a bounded-flush write failure through a reconnect, closing audit 23 finding 204's end-to-end half (#3681).
- Every external-oracle test (Dolby Vision and HDR10 boxes through ffprobe and GPAC `MP4Box`, Smooth fragments through `MP4Box` and Bento4 `mp4dump`, the TS-HLS and cold-join oracles through ffprobe and ffmpeg) now gates its tool through `test_fixtures::process::require_tool`: with `REQUIRE_EXTERNAL_TOOLS=1` a missing tool is a hard failure instead of a silent skip. A new blocking CI `oracles` job installs the tools and sets that switch, so a skipped oracle can no longer read as green (audit 21 finding 60).
- The secure-token rejection threshold and alphabet mapping are pinned directly, and a 10 000-symbol sample must use every alphabet symbol (`secure_random`, audit 23 finding 239, #3914).
- The WHIP/WHEP signalling body cap is pinned at 65 536 bytes in a unit test and in HTTP tests that reject 65 537 and accept a valid 16 KiB offer (audit 23 finding 240, #3915).
- `content_type_is` rejects a second `Content-Type` header and ignores media-type parameters (audit 23 finding 241, #3916).
- The `IceFragment` debug test now checks the visible `ufrag` and the redaction marker, not just the absence of the password (audit 23 finding 242, #3917).
- A Trickle ICE fragment keeps the first `ice-ufrag`/`ice-pwd` when a later media section duplicates them (audit 23 finding 243, #3918).
- `patch_error_status` maps 412/428/409/400 in a direct unit test (audit 23 finding 244, #3919).
- `candidate_lines` content is compared exactly, and both offer parsers assert the committed offer's candidate body (audit 23 finding 245, #3920).
- The pending ICE-op queue accepts exactly its cap, counts a second batch cumulatively, and `commit_restart` is all-or-nothing (audit 23 finding 246, #3921).
- The transport timer helpers have direct unit tests, and the sleep tests are bounded so a regression fails instead of hanging (audit 23 finding 247, #3922).
- `validate_trickle`, `validate_restart` and `apply_ice_ops` have unit pins for the candidate/end-marker branches, the reused-ufrag branch, and the applied counters (audit 23 finding 248, #3923).
- The WHIP/WHEP mutation lane must enable `test-hooks`; without it the HTTP and session-resource integration tests are compiled out and 29 survivors are artifacts of a lane that never ran them (audit 23 finding 238, #3913).

## [0.20.0] - 2026-11-17
### Changed
- BREAKING: the TLS crypto provider is ring, not aws-lc-rs (#2877). `rustls` is no longer optional because the HTTP pull client always uses it; `tokio-rustls`/`rustls` take `default-features = false`; `reqwest` uses `rustls-no-provider` with a ring-backed `ClientConfig` built by `source::client_host::http_client` (platform roots, as reqwest's default). The `tls` feature no longer names `dep:rustls`. Migration: none for configs; a downstream crate that wants aws-lc-rs must install its own provider.
- BREAKING: `source::sdp::load_sdp` is async (it reads an on-disk `@path` with `tokio::fs`), and an SDP file is capped at `source::sdp::MAX_SDP_FILE_BYTES` (64 KiB) and must be a regular file, so `@/dev/zero` or a FIFO can no longer stall a runtime worker or grow the process. Migration: `.await` the call (#2836).

### Fixed
- The WHEP shared media socket registers each viewer's local `ice-pwd` with `webrtc_runtime::media::SocketDemux` (including after an ICE restart), so a STUN check that names a viewer's ufrag but does not carry the password no longer maps its source address to that viewer: unauthenticated traffic can neither fill a viewer's tuple budget nor steal an already-mapped address (audit 20 finding 40).
- The RTMP accept pump backs off 100 ms through a transient listen-socket error (a connection flood's `EMFILE`, a peer's pre-accept `ECONNABORTED`) instead of ending the route, and a pump that does end is marked dead so the next attempt rebinds rather than reusing a receiver nothing feeds (#2812).
- The media listener caps concurrent connections per peer IP at `MAX_CONNECTIONS_PER_IP` (64) alongside the global cap, and fails a response body that produces no frame for `limit::IDLE_WRITE_TIMEOUT` (30 s), so one host cannot hold every connection slot and pool permit by never reading what it requested (#2818).
- The Prometheus recorder runs `run_upkeep` every `prometheus::UPKEEP_INTERVAL` (5 s) on the caller's Tokio runtime, so histogram samples no longer accumulate until `/metrics` is scraped (#2833).
- A WHEP media socket's receive loop backs off 10 ms on a failed `recv_from` and, after `RECV_ERRORS_BEFORE_DEAD` consecutive errors, ends and marks the socket dead; the next `socket_for` rebinds it, so a persistent receive error no longer busy-loops the task and starves every viewer on that socket (#2834).
- A removed or replaced route's catch-up index cache is dropped (`catchup::drop_route_cache`, called from the admin drain) instead of staying resident for the process lifetime, and the cache is bounded by total cached segments (`INDEX_CACHE_MAX_SEGMENTS`), not just period-file count (#2835).
- The admin registry keeps one `limit::BudgetLimitLayer` and passes it to every router rebuild, so the ordinary concurrency pool and its in-flight permits survive a route add/remove; only the per-route blocking-reload pools are rebuilt, instead of the effective bound doubling after each rebuild (#2874).
- `GET /metrics` is behind `output_auth` when it is configured (the liveness/readiness probes stay open) and draws from the ordinary concurrency pool instead of being exempt, so an unauthenticated scrape can no longer read every route name and counter or bypass the limit (#2875).
- `AdminSpec` gains `allowed_roots` (`with_allowed_roots`), confining a route's `File` path, `@path` SDP reference and DVR `archive_root` to those directories (canonicalised, existing roots); empty keeps the documented unrestricted default. Enforced for startup configs, `POST /admin/routes` and `POST /admin/reload` (#2875).
- DASH-IF ingest: a publisher disconnect mid-PUT now releases the open segment handle through an RAII guard, and every pump reply is bounded by the route body deadline, so a later segment is no longer refused with `SegmentInProgress`, and a stalled pump no longer parks the handler (#2825).
- Removing or reloading a route lets each push task close its transport gracefully under the shutdown grace period, aborting only when it overruns, so downstream RTMP/RTSP/SRT servers see a normal close instead of an abrupt drop (#2826).
- A failed DVR archive scan now fails the route's start or reload through `DvrError::ArchiveScan` (`MultimuxError::Dvr`) instead of reading as sequence floor `0`, so a restart cannot renumber over archived segments and collide with them (#2827).
- A `Range: bytes=-N` suffix longer than the representation answers `206` with `Content-Range: bytes 0-(n-1)/n` instead of a full `200` (RFC 9110 §14.1.2); `bytes=-0` remains `416` (#2828).
- The file source opens the path once and checks that handle's metadata, reading through a `max_file_bytes + 1` window, so a path swapped for a FIFO or a file grown after the check cannot block the read or exceed the cap (#2837).
- `redact::redact_url` renders a query string as `?<redacted>` and drops the fragment, and its unparseable-URL fallback finds the credential `@` past a `/` inside a password, so a `?token=…` or a `rtsp://u:pa/ss@host/s` URL can no longer reach a log line (#2858).

### Tests
- The DASH-IF handler-drop abort and the over-long `Range` suffix each have a regression test (#2876).

## [0.19.0] - 2026-11-15
- `scte35-splice` 6 -> 7: `SpliceTime::pts_time` is a validated `broadcast_common::clock33::Clock33`, and `SpliceInsert` carries its flags and times in one `SpliceMode` (see that crate's changelog).

### Changed
- BREAKING: the remaining `f64` seconds in the runtime config are `std::time::Duration`, renamed to drop the now-contradictory `_secs` suffix while keeping every JSON key and unit unchanged through a serde adapter (part of #2731): `Config::target_duration_secs`/`request_timeout_secs`/`concurrency_queue_timeout_secs`/`ingest_connect_timeout_secs`/`ingest_read_timeout_secs` are `Config::target_duration`/`request_timeout`/`concurrency_queue`/`ingest_connect_timeout`/`ingest_read_timeout`, each `#[serde(rename = "<old name>", with = "seconds_duration")]` so a config file written with the old key still parses; the setters are `with_target_duration`/`with_request_timeout`/`with_concurrency_queue_timeout`/`with_ingest_connect_timeout`/`with_ingest_read_timeout` taking a `Duration`; `RouteConfig::target_duration_secs`/`RouteHandle::target_duration_secs()` are `target_duration`/`target_duration()` (`RouteConfig::with_target_duration`); the registry's `InputCtx::target_duration` is a `Duration`; and `TsHlsIdrFallback::bound` takes a `Duration`. A `Duration` cannot be NaN, negative or infinite, so config validation now only rejects a zero or an over-bound value. Migration: `.with_target_duration_secs(4.0)` -> `.with_target_duration(Duration::from_secs(4))`, `.with_request_timeout_secs(30.0)` -> `.with_request_timeout(Duration::from_secs(30))`, `cfg.target_duration_secs` -> `cfg.target_duration`, `handle.target_duration_secs()` -> `handle.target_duration()`.
- BREAKING: `MultimuxError::ConfigInvalid { field: &'static str, reason }` and `DvrError::Config { field: &'static str, reason }` carry a typed `crate::error::ConfigField` enum (one variant per config path, with `name()` returning the dotted path) instead of a `&'static str`, so a caller matches the field rather than the message text. A `broadcast-client` sub-config failure is reported as `ConfigField::RoutesInput` with the sub-field name carried in `reason` (#2739).
- BREAKING: the push transports' string errors are typed (#2734): `RtmpPushError::Connect(String)`/`Protocol(String)` carry `RtmpConnectError` (`Url`/`NotConnected`/`Handshake(io::Error)`) / `RtmpProtocolError` (`NoCarriableTrack`/`Flv`/`Amf`/`Encode(io::Error)`); `RtspPushError::Connect(String)`/`Protocol(String)`/`SessionLost(String)` carry `RtspConnectError` (`Url`/`NoHost`/`Credentials`/`Rtsp`/`NotConnected`) / `RtspProtocolError` (`Status`/`UnexpectedEvent`/`Rtsp`/`Packetise`/`NotTsAligned`) / `SessionLost(rtsp_runtime::Error)`, and `ProtocolFailure::Other(String)` is `Other { reason }`. The dead `MultimuxError::Other(String)` is removed. A caller branches on the typed kind rather than the message text.
- BREAKING: `origin::admin::ReloadSummary` (the `POST /admin/reload` body) is `#[non_exhaustive]`: a name set a reload learns to report later is an additive change for a caller that reads the summary, and the JSON body can grow a key the same way. The type is produced by the server, never by a caller (#2736).
- The catch-up playlist renders each `#EXTINF` from the segment's `Duration` through `broadcast_hls::DecimalSeconds::from_duration` instead of re-validating a converted `f64` with `.expect`, so a production path cannot panic on a non-finite duration. The live tail's segment duration now comes from `hls_runtime::server::ClosedSegment::duration` (a `Duration`) rather than a float round-trip (#2713).
- BREAKING: `config::ReconnectPolicy` is `broadcast_common::backoff::ReconnectPolicy` (`backoff: BackoffSteps` + `max_attempts: Option<NonZeroU32>`) instead of a local `initial_backoff_ms`/`max_backoff_ms` struct, and the origin supervisor's `Backoff` is gone (its reconnect pacing is `broadcast_common::backoff::RetrySchedule` directly). Migration: a JSON `reconnect` object now names `backoff.steps` (a duration list) and `backoff.cap` (a duration) rather than `initial_backoff_ms`/`max_backoff_ms`, and a bounded retry names `max_attempts` as a non-zero number; `ReconnectPolicy::doubling(min, max)` rebuilds the old doubling schedule (#2690).
- Follows the `webrtc-runtime` clock and URL changes (#2697): the WHIP/WHEP servers build their machine's resource URL as a parsed `url::Url` (`webrtc_session::resource_url`; the `Location` is now absolute, `https://whip.invalid/whip/session/<id>` / `https://whep.invalid/whep/session/<id>`), the transport timers and every `now` handed to `MediaTransport`/`apply_ice_ops` are `broadcast_common::stage::Timestamp` on the transport's own clock (`MediaTransport::stamp_of`/`now_at` at the boundary), and the `whip-response-headers` golden pins the absolute `Location`.
- BREAKING: `push::SendMediaError::Mux` carries a typed `push::MuxError` (`Package(transmux::Error)`, `Flv(transmux::FlvError)`, `Transport(Box<dyn Error + Send + Sync>)`, `NoCarriableTrack`) instead of a `String`, so a caller tells a codec mismatch from a muxer refusal without reading the text; `PushTransportEgress::new` takes only the transport (the static "nothing carriable" message is gone; the reason is `MuxError::NoCarriableTrack`), and the private flush outcome's failure is a `MuxError`. The `rtmp::tc_url_for_test`/`rtsp::control_url_for_test` seams return typed errors (`TcUrlError`, `rtsp_runtime::Error`) (#2695).
- BREAKING: media positions in the catch-up/DVR path are typed instead of bare nanoseconds: `dvr::IndexEntry::start` is a `broadcast_common::Timestamp` (was `start_pts_ns: u64`) and `duration` a `Duration` (was `duration_ns: u64`), and `hls_runtime::server::ClosedSegment::start` is a `timed_metadata::MediaTime` (was `start_ns: u64`). The `pN.idx` sidecar keeps its `start_pts_ns`/`duration_ns` whole-nanosecond keys, so an existing sidecar still parses (#2693).
- BREAKING: the `Srt` input's `latency` is a `Duration` (was `latency_ms: Option<u16>`; the JSON key stays `latency_ms` in whole milliseconds), `SrtRoute::with_latency` takes `Option<Duration>` (was `with_latency_ms(Option<u16>)`), and the pushed `srt://` URL's latency is applied as a `Duration` (#2693).
### Removed
- BREAKING: the eight `serve*` entry points (`serve`, `serve_config_file`, `serve_config_file_with_registry`, `serve_config_file_with_registry_on_admin`, `serve_config_file_with_registry_on_admin_prebound`, `serve_with_registry`, `serve_with_registry_on`, `serve_with_registry_on_admin`). The origin has one way in: `Server::new(ServeRequest)` then `.serve().await`. `ServeRequest::new(config)` replaces `serve`/`serve_with_registry(config, ..)` and `ServeRequest::from_json_file(path)?` replaces `serve_config_file`/`serve_config_file_with_registry(path, ..)` (it keeps the `POST /admin/reload` path); `.with_registry(r)` carries what the `_with_registry` variants did. Migration: `multimux::serve(config).await` becomes `multimux::Server::new(multimux::ServeRequest::new(config)).serve().await` (likewise for `multimux::serve_config_file`), so reload support is a property of the request, not a separate function (#2665).
- BREAKING: the pre-bound-listener seams, `serve_with_registry_on`, `serve_with_registry_on_admin`, `serve_config_file_with_registry_on_admin` and `serve_config_file_with_registry_on_admin_prebound`, are setters on the request (`ServeRequest::with_prebound_media`, `with_prebound_listeners`, `with_prebound_binds`), all `test-seams` only. Migration: `serve_with_registry_on(media, config, registry)` becomes `ServeRequest::new(config).with_registry(registry).with_prebound_media(media)`; add `.with_prebound_binds(prebound)` for the file-defined case (#2665).
- BREAKING: the `serve_hyper_util_with_timeout`/`_with_limits`/`_with_accept_source`/`_with_task_gauge` test seams are `test-seams` only, like every other seam in the crate; they were `#[doc(hidden)]` but compiled into a production build (#2665).
- BREAKING: every remaining test-only hook — the WHIP/WHEP harnesses (`serve_for_test*`, `whip_router_for_test`, `whep_router_for_test`, `parse_offer_for_test`, `render_answer_for_test`, `render_whep_answer_for_test`, `restart_fragment_for_test`), `push::rtmp::tc_url_for_test`, `push::rtsp::control_url_for_test`/`push_sdp_for_test`/`push_media_for_test`, `output::dash::format_iso8601_for_test`, `source::dash_pull::parse_iso8601_utc_for_test` and `RouteHandle::first_trunk_for_test` — is reachable only through `crate::test_seam`, behind `test-seams`/`test-hooks`; the retired `multimux::webrtc_ice` module is folded into it. `push::srt::srt_url_outcome_for_test` is gone: `test_seam::parse_srt_url_for_test` returns the typed `(dial address, srt_runtime::SrtUrl)` parse outcome instead of a rendered line (#2696).
### Changed
- Follows the HLS sequence-number types (#2699): a rendered playlist's `msn` and a continuation's `next_media_sequence` are `broadcast_hls::MediaSequence` (read back with `.value()` where a DVR floor needs a number).
- Follows the RTSP config change (#2698): the push output builds its session with `ClientSession::new(RtspClientConfig::default())`, and the RTSP push wire test drives a `ServerSession::new(RtspServerConfig::default().with_session_ids(SessionIdSource::counter(..)))`.
- Follows the pull-client request-shape changes (#2655): the source host reads `Action::HttpRequest::byte_range` as a `broadcast_common::range::ByteSpan` and sends it with `ByteSpan::range_header()`.
- Follows the HLS origin config change (#2661): the LL-HLS/audio/subtitle origins are built with `HlsOriginConfig::new(trunk, target_duration_secs, window_segments)…` and `HlsOrigin::new(config)` instead of `HlsOrigin::builder(…).build()`.
- BREAKING: `config::Config`, `config::ReconnectPolicy`, `config::AdminSpec`, `config::UdpSocketSpec`, `config::SignedUrlKeySpec`, `dvr::DvrConfig`, `push::RtmpTransportConfig`, `push::SrtTransportConfig`, `push::RtspTransportConfig` and `output::whep::WhepAnswerParams` are now `#[non_exhaustive]`; build them with `Default::default()` + `with_*` (or `AdminSpec::new`, `SignedUrlKeySpec::new`, `WhepAnswerParams::new`) instead of struct literals, so a future field is additive (#2664).
- BREAKING: the client host handles `Action::UdpConnect` for the SRT caller (it resolves the peer with `lookup_host`, exactly as before) and `Action::UdpBind { addr: SocketAddr, .. }` for a receive bind (binding the literal `addr`, or the unspecified address of its family when a multicast group is joined). A receive bind is no longer given a host name to resolve. `source::udp::requested_recv_buffer_bytes` and `DEFAULT_RECV_BUFFER_BYTES`'s consumers take/track `NonZeroU32`, following `broadcast_common::net::UdpOptions::recv_buffer_bytes` (#2654 B5).
- BREAKING: `source::TrackInit::clock_rate` is a `Timescale`. A WHIP offer whose H.264 `a=rtpmap` carries no valid clock rate is refused instead of read as 90 kHz, and a push sample for a track with no spec is dropped instead of timed at 1 Hz (#2657).
- BREAKING: `Config::part_target_ms: u32` is `Config::part_target: Duration`, the JSON key and unit are unchanged (`"part_target_ms": 500` still loads and is whole milliseconds), `RouteConfig::part_target_ms`/`with_part_target_ms` are `part_target: Duration`/`with_part_target(Duration)`, `RouteHandle::part_target_ms()` is `part_target() -> Duration`, and the registry's `InputCtx` carries `part_target: Duration`. A zero part target is `ConfigInvalid { field: "part_target" }` (was `part_target_ms`).
- Follows the adapter-name breaking changes in `rtsp-runtime`, `rtmp-runtime`, `srt-runtime`, `smooth-runtime` and `broadcast-client` (#2660): the RTMP input binds with `io::RtmpServerConfig` and builds its sessions from `server::RtmpServerConfig`, the RTSP push connects with `RtspClientConfig::default().with_session(..).with_timeouts(..)`, and the SRT input/push build `io::SrtSocketConfig` explicitly instead of relying on `impl Into`.
- BREAKING: `MultimuxError::Protocol` now carries `phase: Phase` and `kind: ProtocolFailure` (typed status/timeout/source) instead of `phase: &'static str, reason: String`; `Sdp` and `Auth` are now tuple variants `Sdp(#[source] SdpError)` and `Auth(#[source] broadcast_auth::Error)`; `OutputKind::build()`/`build_with_playlist_name()` now return `Result<Arc<dyn Output>, MultimuxError>`; `DvrConfig::validate()`, `DvrRecorder::feed_si`, `poll_and_persist`, `poll_and_persist_inits` now return `DvrError` (#2658).
- BREAKING: `source::udp::UdpBindOptions` is removed in favour of `broadcast_common::net::UdpOptions` (the join now lives in `UdpOptions::join`, one `MulticastInterface` value instead of a free-text `multicast_interface`). Migration: `UdpBindOptions { recv_buffer_bytes, reuse_address, multicast_interface: Some(text), reuse_port }` becomes `UdpOptions::new().with_recv_buffer_bytes(..).with_reuse_address(..).with_reuse_port(..).with_join(MulticastJoin::new(group).with_interface(MulticastInterface::parse(text)?))`. `source::udp::bind_udp(addr, group, opts)` keeps its shape.
- BREAKING: `TsUdpRoute::new(name, addr)` and `RtpUdpRoute::new(name, addr, sdp)` no longer take a `multicast_group`; the group is the route's socket options' join (`with_socket_options(UdpOptions { .. })`). `TsUdpRoute::with_multicast_group`/`RtpUdpRoute::with_multicast_group` are removed; `with_socket_options` now takes `UdpOptions`. Migration: `TsUdpRoute::new(name, addr, Some(group))` becomes `TsUdpRoute::new(name, addr).with_socket_options(UdpOptions::new().with_join(MulticastJoin::new(group.parse()?)))`.
- `routes.input.multicast_interface` accepts a system interface name as well as an IPv4 address or an IPv6 interface index; a value written like an IPv4 address but not one is now a config error at load (`validate`) instead of at the first bind.
- BREAKING: `rtsp-runtime`/`broadcast-auth` error variants are now typed (`TransportParse(TransportParseError)`, `ChallengeParse(HttpAuthError)`); migrated call sites (#2659).
- The HTTP-JSON config keys are unchanged (`recv_buffer_bytes`, `reuse_address`, `reuse_port`, `multicast_interface`).
### Fixed
- A configured multicast interface of the group's other address family is refused when the route is resolved, instead of failing in the bind with a raw OS error (#2663).
### Added
- `source::udp::bind_options`: the `UdpOptions` a route bind asks for (`multicast_group` as the join's group, the crate's default `SO_RCVBUF` filled in), validating the join first.
- `dvb-si` is built with its new `legacy-charsets` feature, so KS X 1001 / GB-2312 / Big5 EIT event names keep decoding (#2635).
- `tower-http` 0.6 to 0.7 (timeout, limit, cors, gzip compression and decompression layers; no behaviour change); `rtsp-types` follows `rtsp-runtime` to 0.2.
### Fixed
- A split-audio rendition's LL-HLS part target is applied to its own rendition: followers carry their rendition index instead of being paired with audio servings by position, so an earlier rendition whose selector matched nothing no longer shifts every later part target one slot (#2637).
- A failed reload that restores a changed route keeps every DASH Period the route still listed: continuing from a route no longer drains its retained programs, so a second continuation from the same route sees them too (#2638).
- Removed a leftover question comment from the end-of-ingest flush path (#2639).


### Removed
- Removed the unused `backon`, `percent-encoding` and `caption-convert` dependencies (reconnect backoff is the crate's own `supervisor::Backoff`) and the unused `sha2` dev-dependency.

## [0.18.0] - 2026-11-14
### Removed
- BREAKING: `push::ReconnectEngine` is no longer `RefUnwindSafe` (its timer is broadcast-client's `ReconnectTimer` over `broadcast_common::backoff::RetrySchedule`, whose jitter cursor is a `Cell`); wrap it in `AssertUnwindSafe` to use it across `std::panic::catch_unwind`.
- BREAKING: `config::{AudioTrackSelector, AudioProfile, AudioProfileOverride}` moved to `transmux::audio_profile` (same serde forms); the route logs declarations that did not apply as before (issue #2554).
- BREAKING: `source::dashif_ingest::{MAX_OBJECT_BYTES, MAX_BUFFERED_OBJECT_BYTES, BUFFERED_BUDGET_BYTES}`; the defaults are `dash_runtime::ingest::DEFAULT_*` and a route carries a `DashifIngestConfig` (#2514).
- BREAKING: `source::IngestTimeouts` (a `{connect, read}` copy of the adapters' timeout struct): every source's `with_timeouts` takes `broadcast_common::timeouts::Timeouts` (`read` is `read_idle`), and `source::ingest_timeouts(&Config)` replaces `IngestTimeouts::from(&Config)`. `push::RtmpTransportConfig`'s `connect_timeout`/`write_timeout` options are one `timeouts: Timeouts` (#2514).
- BREAKING: `source::file_reader::{FileReaderError, DemuxerKind, select_demuxer}` moved to `media_plane::file_source`; `FileReader` (the file IO, pacing and supervision) stays (issue #2554).
- BREAKING: the public `source::ts_program` module and `source::MAX_TS_READ`; use `media_plane::ts_session` (issue #2554). The TS backlog-drop counter is reported through its observer, unchanged.
- BREAKING: `RouteHandle::new(target_duration_secs, part_target_ms, window_segments)` takes one `RouteConfig` (re-exported at the crate root, `#[non_exhaustive]`, so it is built from `Default` plus a `with_*` setter per field: target duration, part target, window, container, TS cut policy and IDR fallback, program-date-time source, cold-playlist hold, declared bandwidth, audio/caption renditions, audio profiles, subtitles, warm-up permits). `RouteHandle::with_trunk_config`/`trunk_config` set and read the `TrunkConfig` every program trunk is built from (issue #2554).
- BREAKING: `source::segment::ProgramSegmenter` (`try_new`, `pump`, `flush`, `init_segment`, `continue_after_reconnect`) moved to `media_plane::segmenter::program`; `source::segment` keeps the route-facing glue (issue #2554).
- BREAKING: the `reconnect` module and its `ReconnectSchedule` (`from_parts`, `from_parts_seeded`, `from_policy`, `delay_for_attempt`); the reconnect delay comes from `broadcast_common::backoff::RetrySchedule`, the one capped retry schedule shared with broadcast-client (#2471).
- BREAKING: `source::sdp::parse_sdp_tracks`; SDP media sections are read through `transmux::sdp_track`.
- BREAKING: `RtmpIngestSession::conn_handle`; each RTMP publisher runs on its own task (#2525).
- BREAKING: `DashWindowSegment` gains the public `gap` and `init_generation` fields and crate-private Period/instance fields, so it can no longer be built by struct literal outside multimux.
- BREAKING: `source::smooth_pull::{SmoothIngestSession, SmoothInput, SmoothPullDialer}` and the `smooth_pull` drive loop; `run_smooth_pull` now takes the route's `CancellationToken` as a fifth argument.
- BREAKING: the `source::http_auth` module (`authenticated_get`, `resolve_credentials`, `scope_credentials`, `strip_userinfo`, `credentials_from_url`) and the crate-private `PullScheduler`, response-body cap, pull redirect policy and `terminal_result`: every pull is a `broadcast_client::Session` now, which owns requests, auth, cookies, redirects, caps and retry. The unused metric names `multimux_pull_fragment_abandoned_total` and `multimux_pull_stream_refresh_miss_total` are no longer defined.
- BREAKING: `source::dash_pull::{DashIngestSession, DashInput, FetchTarget, PROGRAM, dash_config, pull_limits, DashPullDialer}` and the `dash_pull` drive loop; `run_dash_pull` now takes the route's `CancellationToken` as a fifth argument.
- BREAKING: `source::hls_pull::{HlsIngestSession, HlsFetchId, HlsPullDialer, Fetched}` and the `hls_pull` drive loop; `run_hls_pull` now takes the route's `CancellationToken` as a fifth argument. `MultimuxError::LlHls` is no longer produced by the pull.
- BREAKING: `source::rtp_udp::{bind, RtpUdpDialer, RtpUdpIngestSession}`; `run_rtp_udp` is the entry point.
- BREAKING: `origin::limit::DEFAULT_BLOCKING_RELOAD_DIVISOR`, replaced by `DEFAULT_MAX_BLOCKING_RELOADS_PER_ROUTE`.
- BREAKING: `source::rtsp::{RtspDialer, RtspIngestSession, route_channel}`; `run_rtsp` is the entry point (the session replaces the hand-driven RTSP engine, depayload and alignment).
- BREAKING: `source::srt::connect_caller`; `run_srt_caller` is the caller entry point.
- BREAKING: `source::ts_udp::{bind, TsUdpDialer}`; `run_ts_udp` is the entry point.
- BREAKING: `source::ts_http::{open_stream, recv_and_feed, StreamStatus, TsHttpDialer, TsHttpStream}`; `run_ts_http` is the entry point (the session replaces the hand-driven GET and stall policy).
- BREAKING: the public `multimux::dashif_ingest` module; use `dash_runtime::ingest` (issue #2480).
- Blocking-reload timeout policy now lives in `hls-runtime::server` (multimux calls it).
- The DASH/LL-DASH manifests render their `xs:duration` attributes with `broadcast_dash::duration::xs_duration`, the one writer in the workspace, instead of `transmux::dash::xs_duration` (removed); the rendered bytes are unchanged (#2465).
- RTSP keepalive is now `rtsp_runtime::ClientSession`'s schedule driven from `next_deadline`/`on_deadline`, instead of a second timer with its own clamp, and it follows the method the server advertises: the first keepalive is a `GET_PARAMETER` probe whose `Public` answer settles the rest (`OPTIONS` for a server that does not list it).
- The Smooth output no longer disagrees with the packager's own Smooth path (issue #2453): AAC without a `DecoderSpecificInfo` is a server error instead of a manifest advertising `CodecPrivateData=""`, a second track of a kind (`audio`/`audio_2`) gets its own `Name` and `Url` and stays reachable by its fragment URL, `stpp`/`wvtt` subtitle tracks are advertised as a `text` `StreamIndex` (`Subtype="SUBT"`), and video geometry comes from the SPS rather than from a `CodecConfig` that RTSP/WHIP ingest leaves at 0.

- The Smooth output's `Manifest` and fragment responses carry the `Cache-Control` they always did (`no-cache`, from the router's own `cache_control_for`): an egress `CachePolicy` still reaches the wire nowhere in this crate, and `smooth_responses_carry_no_cache` pins a success and an error alike (issue #2453 round 2).
- The Smooth output is an adapter over `smooth_runtime::SmoothOrigin` (issue #2453): `multimux/src/output/smooth.rs` keeps only the axum routes and response mapping. The manifest model and its XML writer, the chunk timeline, the fragment-URL grammar, stream identity and the codec parameters now live in `smooth-runtime`/`broadcast-smooth`/`transmux`. An egress answer of `BadRequest` because a track cannot be described maps to a 5xx (`crate::http::into_response_with_message`).
- The monotonic-to-UTC anchor mapping (`HostClock` callers) comes from `broadcast_common::time::MonoUtc`; reading the host clocks stays in `clock.rs`.
- Timeline discontinuity detection now uses the per-track detector from `transmux` (broadcast-client semantics); the 10 s `MEDIA_DISCONTINUITY_NS` constant is removed.
- RTSP pull skips unplayable SDP media sections (and foreign-authority controls and sections beyond the track cap) instead of failing the whole route; fails only when nothing is playable. Skipped sections are logged as route warnings.
- The `hls-runtime` `tokio` feature is no longer enabled: `hls-runtime` no longer has one.

### Changed
- The teletext subtitle follower's segmenting lives in `media_plane::segmenter::subtitle`; `source::split_subtitle` keeps the HLS rendition declarations and the pairing of pages to the route's `SubtitleServing`s (issue #2554).
- The HLS, DASH, Smooth, TS-over-HTTP, RTSP and SRT pulls map their `Timeouts` with `broadcast_client::Config::with_timeouts`; the five hand-written conversions (`read_us` x3, `ts_http::policy_config`, the SRT handshake mapping) are deleted (#2590).
- Building an output-auth verifier reports an unavailable OS random source (Digest) as `MultimuxError::Auth` instead of panicking (#2591).
- The audio follower's segmenting lives in `media_plane::segmenter::audio`; `source::split_audio` keeps the route-facing half: selectors and name from the route, and applying the follower's init segment and part target to the rendition's `HlsOrigin` (issue #2554).
- The SRT pull maps its connect bound onto the session's handshake bound through `SrtConfig::with_timeouts` instead of converting to milliseconds itself (#2514).
- Route and output code names the container as `transmux::Container` (issue #2554).
- The segmenters' shared publish queue (`PendingPublish`, `drain_publish_queue`, `part_entry`) lives in `media_plane::publish_queue` (issue #2554).
- A WHEP route binds up to 8 media sockets per advertised IP (viewers are spread over them round-robin) instead of one: with 1000 real WebRTC viewers the single socket's send path was the serial point of every SRTP stream (slowest viewer 54% of frames, p99 7.9 s); with 8 sockets every viewer receives 100% at p99 61 ms.
- The Smooth pull goldens run in the crate's own tests on a session clock 20 times faster than real time, so the deliberately missing fragment's retry backoff costs about 2.7 s of wall time instead of about 54 s; the goldens are unchanged.
- Every pull input's session queue is also bounded in bytes (`Config::max_queued_bytes`): 32 MiB for the live inputs (TS-over-HTTP, UDP, RTP, SRT caller, RTSP), 128 MiB (two maximum-size segments) for HLS, DASH and Smooth pull, instead of only the 100 000-event count.
- The session host yields to the runtime every 256 session events it hands to the driver, and the segmenter drives at most 512 queued samples per program per pass (`source::advance_route` yields between passes), so a large queued burst no longer holds a worker thread, or starves a current-thread runtime, for its whole length.
- The admin registry serialises add, remove and reload per route name (and case-insensitively) instead of computing the DVR archive floor under the registry-wide lock: a slow archive scan for one route no longer delays an admin change to another, a remove drains its route before releasing the name so a later add of that name reads the floor only afterwards, and a drain no longer holds the registry-wide lock (issue #2533).
- Smooth pull uses one process-wide HTTP client (one connection pool and TLS root store) instead of building a client per connection attempt (issue #2533).
- A segment served with SCTE-35 `emsg` boxes spliced in is spliced once per program (the last 16 are kept) instead of copied and rebuilt on every request (issue #2533).
- A listener-mode SRT route waiting for its Caller ends the wait when its cancel token fires, instead of relying on the supervisor dropping the future (issue #2533).
- The ingest scaffold and `source::advance_route` no longer require a session to be `Sync`, matching media-plane's `IngestSession` (`Send` only): `advance_route` runs its synchronous part when called and returns only the DVR drain future, which holds nothing of the driver (issue #2533).
- Smooth pull runs the relay `broadcast_client::Session` through the shared session host: the session owns manifest refresh, stream selection, chunk plans, track-id discovery, the synthesized init segment, timestamp rebasing, retry with `Retry-After`, live join and discontinuities. A manifest `<Protection>` or an encrypted fragment fails the attempt as the typed `MultimuxError::Session` naming `UnsupportedEncryption` (it was `MultimuxError::Encrypted`, which no source produces any more).
- WHEP viewers of a route share one UDP media socket per advertised IP (bound on the first viewer) instead of binding one each: every viewer's answer carries the shared address as its candidate, a receive loop asks `webrtc_runtime::media::SocketDemux` which viewer each datagram belongs to, and each viewer has a bounded queue that drops its newest datagrams when full without delaying the others. An ICE restart registers the new local ufrag with the shared socket (issue #2529).
- WHEP packetises each sample once per route instead of once per viewer: the route keeps the last 64 samples' RTP packets, and each viewer only sets its own sequence number, timestamp, SSRC and payload type on a copy before SRTP (issue #2529).
- A WHEP session's UDP receive buffer is 1500 bytes (one Ethernet MTU) instead of 64 KiB.
- Each admitted WHIP session runs on its own task, which owns its `MediaTransport`, its ICE/DTLS timers and its idle deadline; the route's publisher receives only the outcomes it must act on over a bounded channel, so a slow publisher or a stalled session no longer holds up another session's reads. A session whose publisher ends it is aborted, which closes its media socket at once. This completes the one-task-per-session work for RTMP and WHIP (issue #2525).
- RTMP: a session the route's publisher ends (a rejected feed, say) now has its read task aborted, so its connection closes immediately instead of staying open until the peer quits.
- A route configuration the `broadcast_client::Session` refuses (`InvalidConfig`, for example an unparsable RTP SDP) is `MultimuxError::ConfigInvalid` naming the session's field, and the route supervisor declares it permanent on the first attempt instead of retrying a configuration that cannot succeed.
- Raw RTP-over-UDP pull (SDP-described H.264/AAC) runs the relay `broadcast_client::Session` (`UdpConfig::sdp`) through the shared session host: the session routes packets by payload type and depayloads them; the host binds the socket with the route's socket options. `RtpUdpRoute` gains `with_socket` and `with_multicast_group`, mirroring `TsUdpRoute`.
- An RTSP DESCRIBE/SETUP/PLAY refusal (for example 503, 406 or 454) is reported as the `Protocol` error naming the method and the server's status, promptly, instead of a media-timeout error.
- A blocking-reload request beyond the trunk's waiter cap parks on `Trunk::waiter_slot_freed` instead of sleep-polling every 20 ms and re-rendering the playlist (#2523); the cap is no longer the 64-entry part ring.
- A WHEP viewer awaits the trunk's sample wake and reaps a silent viewer at the exact silence deadline instead of ticking every 10 ms and polling its cursor under the trunk lock (#2524).
- RTSP pull (`rtsp://` and `rtsps://`) runs the relay `broadcast_client::Session` through the shared session host: the session owns the RTSP engine, auth, keepalive, RTP/RTCP depayload, A/V alignment and the `TEARDOWN`; the host opens the TCP/TLS connection, writes what the session sends and sends the goodbye on cancel. The route's tracks are announced when PLAY is answered, as before; an answered `404` on DESCRIBE is still the permanent-failure `Protocol` error the supervisor counts.
- SRT caller pull runs the relay `broadcast_client::Session` through the shared session host (the session owns the handshake, ARQ and TSBPD; the host performs its connected UDP socket); listener mode is unchanged.
- TS-over-UDP pull (unicast and multicast) runs the same relay `broadcast_client::Session` through the shared session host: the session names the socket, the host binds it with the route's socket options (`SO_RCVBUF`, reuse, multicast interface as address or IPv6 index) and feeds each datagram to the session. A pre-bound socket is still consumed once and still cannot join a group.
- TS-over-HTTP pull runs one `broadcast_client::Session` in relay mode (`Config::relay()`) through a shared async session host (`source::client_host`): the session owns redirects, cookies, Basic/Digest/Bearer auth, the finite-body decision and the stall policy, and the host performs its HTTP requests with `reqwest`; the programme split of a multi-programme stream keys on each track's `program_number` as before.
- DASH-IF ingest sans-IO engine moved to `dash-runtime::ingest`; multimux keeps the axum glue.
- **BREAKING:** one HLS output, `output::hls::HlsOutput`, parameterised by `HlsFlavour` (`HlsOutput::low_latency(name)` for LL-HLS over fMP4, `HlsOutput::segmented(name)` for classic TS-HLS), replaces `output::llhls::LlHlsOutput` and `output::ts_hls::TsHlsOutput`; the `llhls` and `ts_hls` modules are removed (#2449). Config output names (`llhls`, `ts_hls`), playlist names and URLs are unchanged.
- The RTSP pull and the raw RTP/UDP source read SDP media sections through `transmux::sdp_track` (the rule `broadcast-client` already used): the played payload type is the first listed one with a usable `a=rtpmap`/`a=fmtp` (previously always the first listed, with the section's first `rtpmap`/`fmtp` whatever payload type they named), an H.264 section without `sprop-parameter-sets` is accepted with in-band parameter sets, an audio section whose `a=rtpmap` names another codec is rejected, and the H.264 coded size comes from the SPS. Recorded row by row in `fixtures/golden/sdp-tracks/multimux.txt`.
- HTTP pull auth (`ts_http`, `hls_pull`, `dash_pull`, `smooth_pull`) runs on `broadcast_client::auth::AuthState`: origin-scoped credentials, preemptive Basic/Bearer, and the one-shot Digest replay with cross-origin refusal are no longer re-implemented in `source::http_auth` (#2371). Each fetch works on its own clone of the state; an unanswerable Digest challenge now surfaces as the raw 401 response instead of `MultimuxError::Auth` (goldens in `source::http_auth` tests).
- The RTMP push builds its `onMetaData` with `transmux::on_metadata_body` and decides which tracks FLV can carry with `transmux::flv_track_kind`, so a file `FlvMux` writes and a stream the push publishes describe the same tracks the same way; the transport's own builder and codec check are gone. The published `onMetaData` now carries `audiosamplerate` from the AAC track and a `stereo` flag that follows its channel count (Adobe FLV v10.1 §E.5), and no longer the non-§E.5 `audiochannels`; the live body omits `duration` (it has no known length).
- The SRT push parses its `srt://` URL with `srt_runtime::SrtUrl` and applies only its own policy (Caller mode, no passphrase); the push's hand-written parser, its percent decoder and its port/latency constants are gone. The accepted set and the error text are unchanged (`fixtures/golden/srt/push-url-table.txt` matches without regeneration), and `SrtUrlOverrides` is replaced by `srt_runtime::SrtUrl` (`mode` and `passphrase` are now parsed as values rather than rejected by the parser).
- The push transports' wire bytes are pinned by `tests/it/push_wire_goldens.rs` (the RTMP `onMetaData`, sequence-header and first media bodies, and the `srt://` URL parse table), recorded before the code moved out of this crate (issue #2369).
- The RTSP pull plans its `SETUP` list and `PLAY` URI through `rtsp_runtime::PlayPlan` (control resolution, channel pairs, the RTP/RTCP collision check) instead of its own copy; a media control on another authority and an unsupported media are still errors, and relative controls now resolve against the DESCRIBE reply's `Content-Base` (else `Content-Location`, else the request URL kept with a trailing slash), per RFC 2326 Appendix C.1.1, so a `SETUP` that used to go to `rtsp://host/streamid=0` for a request URL `rtsp://host/test` now goes to `rtsp://host/test/streamid=0` (#2372). `PLAY` now goes to the SDP's session-level `a=control` when it names one.
- HLS pull retries resource fetches and honours `Retry-After` on 429/503.
- The WHIP and RTMP ingest loops share one admitted-session driver (`media_plane::ingress::AdmittedDriver`): acceptance, the per-session clock origin, the publish-then-reap sequence and the idle clock are one implementation instead of two copies. The WHIP loop's hand-written idle-clock map is gone (its gauge now reports the driver's live sessions), and the RTMP loop keeps only its own read future and protocol session.
- The RTMP ingest session's own `RtmpConnection` now drives rtmp-runtime's erased connection (`from_stream_erased`), so the golden tests replay the captured `rtmp/obs-publish.bin` publish through a real connection over an in-memory pipe (rtmp-runtime's `AsyncRtmpServer::accept` now returns the new `AcceptedRtmpConnection`).
- BREAKING: the Smooth pull source is an adapter over the new `smooth-runtime` engine (#2370). `SmoothAction`, `SmoothResourceId` and `StreamIdx` are replaced by `smooth_runtime::Action` and `SmoothInput`. It gains live-join look-ahead, discontinuity handling and the engine's retry/backoff (a failing fragment is retried with backoff, then skipped on a live presentation or ends a static one; a manifest failure is retried before ending the session). Timestamps are now placed at each fragment's `tfxd` start in the stream's own timescale; the old session restarted every fragment at 0 and declared video 90 kHz while its durations were in the manifest timescale. A `401` still ends the session at once.
- `FetchResult::NotReady`/`FetchOutcome::NotReady` are removed from the shared pull scheduler: nothing builds them now that the Smooth source's tolerated-404 loop is gone.
- The UDP-family ingest sources bind through `dvb_stream::udp::bind_standard`, the workspace's one UDP bind, instead of a crate-local `socket2` setup: same options (`SO_REUSEADDR`, `SO_REUSEPORT` where it exists, `SO_RCVBUF` with the 4 MiB default, the IPv4/IPv6 multicast join), and a refused `SO_RCVBUF` is still logged and the bind carried on.
- The raw RTP-over-UDP source reads the payload type through `rtp_packet::RtpPacket` rather than masking header byte 1, so the RTP header layout has one owner (a packet that is not a valid RTP header is dropped as before); that crate is now a plain dependency instead of being pulled in only by the `whep` feature.
- The 90 kHz clock rate is named once, from `broadcast_common::clock33::PTS_HZ`; `timed_metadata::PTS_HZ` (a re-export of the same constant) and a local copy are gone.
- The WHIP and WHEP endpoints build their SDP answer and ICE-restart answer fragment with `webrtc_runtime::sdp` instead of assembling the session here (#2363); the documents are byte-identical to before (goldens in `fixtures/golden/webrtc/`).
- The Smooth source and output use `broadcast-smooth`'s manifest model instead of `transmux`'s removed `smooth_parse` module (#2356); transmux keeps the fragments and the codec glue.
- The RTSP push sends RFC 2250 §2 MP2T packets built by `transmux::rtp::Mp2tPacketiser` and records through `rtsp_runtime::AsyncRtspClient::start_record`; multimux now supplies only the SDP media section and the 90 kHz timestamp (its one clock read). Its own RTP header writer, MP2T splitting, control-URL derivation and ANNOUNCE/SETUP/RECORD choreography are gone. The wire is byte-identical: `fixtures/golden/rtsp/push-wire.golden` records every request and interleaved packet from before the move and matches without regeneration (#2368).
- The RTSP push builds its ANNOUNCE session description with `rtsp_runtime::sdp::session_description` and supplies only its `m=` block, instead of assembling `v=`/`o=`/`s=`/`c=` itself; the body is byte-identical (`fixtures/golden/rtsp/rtsp-announce.sdp`).
- The DASH pull's `availabilityStartTime` reader parses through `dash_runtime::timing::datetime::parse_xs_datetime` instead of its own `jiff` call; the lexical UTC `Z` guard stays (#2371).
- The DASH-IF ingest reads the publisher's MPD and matches uploaded segment URLs with `dash-runtime` instead of transmux's removed MPD model (#2340).
- LL-HLS and TS-HLS outputs now share one HLS media-playlist implementation (parameterised by held/insert-priority), removing the duplicated route/playlist code.
- The test-only feature set now uses one spelling: `webrtc-runtime/test-support` becomes `webrtc-runtime/test-seams`, matching `test-seams` and the workspace convention (c6 C6-09).
- The DASH period stitcher's microsecond-to-ticks conversion uses `broadcast_common::timescale::from_micros`; the rounding is unchanged, pinned by a test against the old arithmetic (c6 F7).
- A request carrying more than one `Authorization` header is answered `400 Bad Request` by the output-auth and admin gates (it used to authenticate on the first header and ignore the rest); a header value that is not visible ASCII is still counted, so a hidden duplicate cannot be smuggled past the check.
- Moves to `broadcast_auth::Verifier::forwarded_from` (`Verifier::forwarded` is removed upstream); the `forwarded` scheme was already peer-checked.
- BREAKING (behaviour): the `forwarded` output-auth scheme honours `X-Forwarded-User` only from a peer in `trusted_proxies` (default loopback); any other peer is `401`, so a client reaching the origin directly can no longer forge it. A deployment whose proxy is not on loopback must list it. `OutputAuthSpec::Forwarded` gained a field, so code constructing or exhaustively matching it must add `trusted_proxies` / `..`.
- A media-playlist request without `_HLS_msn`/`_HLS_part` made before the playlist holds a closed segment is held, through the blocking-reload wait and its timeout, until the first segment closes, then answered with at least one `EXTINF`; after the timeout it answers `503` with `Retry-After`. Clients that ignore Partial Segments (ffmpeg, VLC, Frigate, go2rtc) failed to open a cold stream; a Low-Latency client's cold start now waits about one segment unless `hold_cold_playlist` is `false` (#1754). A request before the route announces its program is still an immediate `503`.
- A media-playlist request (the primary, audio, subtitle and I-frame playlists) made before the route has announced its program is held, up to the blocking-reload timeout (5 s), until the program exists (and then, for the primary playlist, until the first segment closes), instead of an immediate `503`; a give-up is a `503` with `Retry-After: 1`. `Config::hold_cold_playlist = false` keeps the immediate `503`.
- The DVR polled only when a new segment had closed, so an fMP4 init change with no new closed segment waited for the next close before the period rolled; the poll now also runs when the route's newest init differs from the one the recorder archived.

### Added
- `skills/multimux-basics/SKILL.md`: a Symposium agent skill shipped in the published package, so an AI coding agent working in a project that depends on `multimux` gets usage guidance covering route configuration, embedding the origin on tokio, the runtime admin API, the `multimux-cli` quick start, the scheme plugin registry, features and the pitfalls.
- `whep_media_sockets_per_ip` (config, default 8; `WhepRoute::with_media_sockets_per_ip`): the number of UDP media sockets a WHEP output binds per advertised IP, over which its viewers are spread round-robin. `0` is `ConfigInvalid`. More sockets spread the viewers' SRTP sends across cores at the cost of one file descriptor and one receive task each.
- `max_concurrent_warms_per_route` (config; `RouteHandle::with_max_concurrent_warms`, default 8): the bound on cold-egress warm-ups running on the blocking pool is per route, so one route's slow first Smooth plan or HLS segment scan no longer queues another route's.
- `max_blocking_reloads_per_route` (config; `HttpLimits::max_blocking_reloads_per_route`, default 1024): LL-HLS blocking-reload requests are budgeted per route instead of one listener-wide pool of `max_concurrent_requests / 4`, so a reload flood on one route cannot shed another's.
- LL-DASH renders through the shared DASH renderer (`manifest-ll.mpd` is the standard MPD model with the low-latency fields layered on: `ServiceDescription`/`Latency`, per-segment `availabilityTimeOffset`/`availabilityTimeComplete`, `minimumUpdatePeriod` at the chunk interval), so it gains what only `manifest.mpd` had: the Period split at a gap placeholder and at every init generation, each Period naming the versioned init segment its segments were cut under, and the SCTE-35 `InbandEventStream` declaration. A test pins that both flavours render the same Periods for a window through a gap and a codec change.
- `RouteHandle::has_active_tracks(program)`: `false` from the moment the source drops every muxable track until it announces one again; the segments and specs already published are unaffected. `DashWindowSegment` gained a `gap` field (a placeholder segment with no media bytes), so struct-literal construction must set it. A new dependency on `broadcast-dash` composes the Periods.
- Golden `fixtures/golden/hls/track-gap-live.golden`: the HLS media playlist and DASH MPD of a live route through video+audio, an empty track set and video+audio again.
- An RTSP pull places its tracks on one timeline with `transmux::TrackAligner`, the rule `broadcast-client` applies: the video track's times pass through, other tracks are offset from RTCP Sender Reports (or the PLAY `RTP-Info` when it names every track), and before either is known each track's first sample lines up with the video's first sample. Tracks whose RTP clocks start at unrelated offsets are now aligned by wall clock instead of each rebased to zero (#2380).
- An RTSP pull sends `TEARDOWN` (RFC 2326 §10.7) for a playing session when it is cancelled, before the connection closes; `RtspIngestSession::finish` queues it and the shared ingest scaffold writes what a finished session queued on cancel.
- An RTSP pull feeds interleaved RTCP on the negotiated RTCP channel to the track's depacketiser, which records Sender Report NTP anchors (`RtspIngestSession::rtcp_frames` counts them).
- `tests/it/ingest_drive_golden.rs` pins the WHIP and RTMP ingest event sequences (`fixtures/golden/ingest/`): the ordered `SessionEvent`s each real publish produces, the program and track specs it lands, and its final health — recorded at the session boundary the #2373 shared drive loop must reproduce. Regenerate with `UPDATE_INGEST_GOLDENS=1`.
- `tests/it/ingest_drive_golden.rs` pins the WHIP and RTMP ingest event sequences (`fixtures/golden/ingest/`): the ordered `SessionEvent`s each real publish produces, the program and track specs it lands, and its final health — recorded at the session boundary the #2373 shared drive loop must reproduce. Regenerate with `UPDATE_INGEST_GOLDENS=1`.
- `OutputAuthSpec::Forwarded::trusted_proxies`: the IPs and CIDR blocks allowed to set the forwarded-user header. Omitted means loopback only (`127.0.0.0/8` and `::1`).
- `Config::hold_cold_playlist` (default `true`) and `RouteHandle::with_hold_cold_playlist`.
- `DvrRecorder::needs_poll_for_init`: `needs_poll` that also reports an init segment the recorder has not archived.
- `DashWindowSegment::public_seq` (the number a window segment is served under; a new public field, so code that builds a `DashWindowSegment` by struct literal must set it) `ProgramSegmenter::continue_after_reconnect` (now in `media_plane::segmenter::program`), and `DvrRecorder::poll_and_persist_inits` with `InitGeneration`.

### Fixed
- DASH: after a reload (or source reconnect) with a byte-identical init, the MPD no longer lists the replaced route's unfinished segment number, which no origin serves and which answered `404` inside the time-shift buffer (ISO/IEC 23009-1 §5.3.9.5.3, `private/specs-verified/dash/23009-1/05-3-9-5-segment-information-derivation.md`; issue #2625). The replaced Period is early terminated with `@duration` at the end of its last finished segment (§5.3.2.1, `private/specs-verified/dash/23009-1/05-3-2-period.md`) and the replacement continues in the next Period from its first segment (`@start`, `startNumber`, `@presentationTimeOffset` as for an init change), per DASH-IF IOP 4.3 4.11.4.2 (`private/specs-verified/dash/dashif-iop-4.3/ch04-06-deployment-scenarios.md`). Because the init is unchanged the two Periods keep the same `AdaptationSet@id`/`Representation@id`, carry an equivalent `AssetIdentifier` (a private scheme, IOP 5.5.1) and the new Adaptation Set signals `urn:mpeg:dash:period-connectivity:2015` with the earlier Period's `@id` while that Period is listed (§5.3.2.4; not period-continuity, since the skipped segment leaves the timestamps non-continuous; DVB-DASH players bridge the gap per ETSI TS 103 285 §10.5.2.4). A reload that skips no number keeps one Period, and an init change behaves as before.
- DASH: a reload (or source reconnect) whose new init segment differs from the replaced one now opens a new Period at the first new segment instead of listing the new codec under the old Period (ISO/IEC 23009-1 §5.3.2, `private/specs-verified/dash/23009-1/05-3-2-period.md`; issue #2611). The new Period has its own `@id`, `@start` at that segment's MPD start (so the replaced Period ends there), `startNumber` at its number and `@presentationTimeOffset` at its media start. The replaced Period stays listed, closed with `@duration` at the end of its last segment, and its segments and init segment keep being served from the retained replaced program while they are inside the time-shift buffer (§5.3.9.5.3); the Period, and the replaced program, go once its last segment leaves the window. A byte-identical init keeps the replaced Period and init generation unchanged. No period-continuity/connectivity descriptor or `AssetIdentifier` is written (an init change rules out both, §5.3.2.4).
- DASH: a Period's `@id`, `@start`, `startNumber` and `@presentationTimeOffset` are fixed when it opens and no longer change as the window slides past its first segment (§5.4.1 keeps `Period@id` across MPD updates); before, they were taken from the window's front and renumbered. Every Period after the first now carries `@presentationTimeOffset`, which was missing, so its first segment presented `@start` too late (`fixtures/golden/hls/track-gap-live.golden` gains the attribute).
- A replacement of a changed route continues the replaced route's timeline: its first segment carries `EXT-X-DISCONTINUITY`, `EXT-X-DISCONTINUITY-SEQUENCE` carries on from the old playlist, and the DASH manifest keeps the old `availabilityStartTime` and `startNumber` (a restore after a failed reload does the same).
- An LL-HLS blocking-reload request (or any GET/HEAD) being served by a route that an admin reload replaces or an admin removal deletes is no longer left to time out with a `503`: the admin media service drops it as soon as the route is retired and serves it again against the router that is live then, so it keeps waiting for the same `_HLS_msn`/`_HLS_part` on the replacement, or answers `404` when no route of that name is left. A replacement of a changed route now numbers its media sequence above what the old route had shown (as well as above the archive), so a client's `_HLS_msn` keeps its meaning across the reload (#2593).
- A reload no longer installs over a runtime a concurrent admin add registered while the reload waited for its locks (every runtime carries a generation and the re-plan compares them, not just the touched names), which used to leave the replaced runtime running undrained. A reload that restarts a changed route now drains the old runtime before reading the route's archive floor and spawning the replacement, so the new runtime cannot number below a segment the old one still writes; if a later step of the reload fails, the stopped routes are started again from their old configuration (#2578, #2579).
- The session host dropped a pending session timer when an earlier timer fired in the same step (it kept only the soonest wake-up), so a pull could sit idle until its read timeout, most visibly after a conditional MPD refresh answered `304`. It now keeps every requested wake-up.
- A WHIP session's idle bound is measured from the last datagram that carried media: the driver's activity flag was never set, so the deadline stayed at admission plus the read timeout whatever the publisher sent.
- DASH pull runs the relay `broadcast_client::Session` through the shared session host: the session owns the MPD, Period and AdaptationSet selection, addressing, the UTC clock ladder, live-edge joining, availability gating, conditional MPD refresh, failure classification and retry; the host performs the HTTP requests, anchors the session's wall clock to the host clock (re-read every `utc_resync_us`) and stitches the sample timeline across Period boundaries. The route's cross-origin opt-in is `DashConfig::cross_origin_urls`. A presentation the session cannot play (no playable Representation, an unusable first MPD) fails the attempt as the typed `MultimuxError::Session`.
- Each admitted RTMP session reads on its own task, which owns the connection (the `Arc<Mutex<RtmpConnection>>` is gone) and hands its outcomes to the route's publisher over a bounded channel, so a publisher busy segmenting no longer stops other sessions' reads (issue #2525). WHIP still polls its sessions' reads from one task.
- Catch-up keeps its period-index cache and its scan permits (4 concurrent scans) per route instead of process-wide, so one route's slow archive no longer starves another's viewers (issue #2528).
- DASH-IF ingest holds at most 64 MiB of buffered non-segment objects per route at once (`DashifIngestRoute::with_buffered_budget_bytes`); a request over the budget answers `503` with `Retry-After`. A buffered non-segment object is capped at 8 MiB (`with_max_buffered_object_bytes`), below the 64 MiB cap that still applies to a streamed segment (issue #2532).
- A blocking-reload request that wakes on a cold egress (`ServedEgress::is_warm` false: the first Smooth plan, the I-frame and bitrate scans of a new HLS segment) runs `prepare` on the blocking pool, at most eight at a time, instead of on the waking worker (#2538).
- HLS media and I-frame playlists and DASH/LL-DASH MPDs are rendered once per state stamp and shared by concurrent requests (#2526).
- HLS pull runs the relay `broadcast_client::Session` through the shared session host: the session owns playlist reload and Low-Latency blocking reload, preload-hint prefetch, AES-128 keys, fMP4 and classic-TS demux, per-resource retry with backoff (eight attempts, 0.5 s doubling to 30 s), `Retry-After`, redirects, cookies and auth; the host performs the HTTP requests. A finite playlist still ends the pull cleanly and the route is served as ended; a `401`/`403` on a resource or key still fails the attempt at once. Fatal and permanent session errors (undecryptable or unsupported content) surface as the new typed `MultimuxError::Session`.
- The Smooth output keeps one `SmoothOrigin` per program, so its cached plan and packaged fragments survive between requests, and hands it the segments as shared `Bytes` instead of copying every window segment per request. A request that misses the cache builds on the blocking pool (`spawn_blocking`, at most four at once per program); the module doc that claimed `http::resolve_blocking` did so was wrong (issue #2522).
- A Smooth fragment request the origin's window does not hold answers `404`, as an evicted HLS segment does, instead of `500`: the Smooth fallback passed its server-error status as the not-found status too, so every `EgressResponse::NotFound` from the origin (a start time before the window or past its end) became an internal error (issue #2506).
- An HTTP pull (HLS, DASH, Smooth, TS-over-HTTP) keeps the auth state for the whole session: a cookie an origin sets on the playlist is sent with the segments, and a Digest challenge is negotiated once instead of on every request, because the state is updated in place rather than cloned per request. Cookies are stamped with the pull's own clock instead of `0`.
- A `407` from an HTTP pull is returned unchanged instead of being retried; there is no proxy-credential configuration, and the origin's credentials are never sent as a proxy's.
- The challenge-answer flag a pull passes on reports whether the request really carried an `Authorization` header, so a Digest state that has not negotiated its first nonce is not treated as a rejected credential.
- `rebuild_index` now walks fMP4 boxes through `transmux::parse_box`, so segments whose `mdat` uses a 64-bit `largesize` (or whose last box runs to EOF) are indexed completely.
- The segment pump and push outputs treat the new `SampleCursorItem::TracksLagged` like a `TracksChanged` to the carried track set (audit A11-2).
- A route advertises what is being served (audit A11-1): its track specs (DASH `codecs`, HLS master `CODECS`) are set only after the segmenter accepts a track change, so a refused change no longer leaves the route naming codecs the segmenter is not producing. The specs of each init generation are kept, so segments still in the DVR window keep the specs they were cut under.
- A track set the container cannot mux (empty, or data only) is an explicit gap state of the segmenter instead of a refused codec change: the current segment is closed at the boundary, one gap placeholder segment (target duration, no media) is published, and samples are dropped until a muxable set arrives, which resumes with `EXT-X-DISCONTINUITY` and a rebuilt segmenter that continues the segment numbering. HLS playlists carry `EXT-X-GAP` (RFC 8216bis §4.4.4.7) for the placeholder; the placeholder is one target duration however long the source stays empty.
- The DASH MPD splits into Periods at a gap: the Period ends where the placeholder begins (`Period@duration`) and the next one starts at its first segment's number with the track set that segment was cut under. A window holding nothing but gap placeholders answers 503. A later Period still names the bare `init-$RepresentationID$.mp4`, which the resource route serves as the current init.
- A route's track specs (what the DASH and LL-DASH manifests derive `codecs` from) follow the in-band `SampleCursorItem::TracksChanged` the segment pump reads, and are seeded from the segmenter's start snapshot, instead of being synced from `Trunk::track_generation` ahead of the samples still queued under the previous set (audit A10-7).
- The RTSP pull warns again when a Sender Report rejection of the same kind recurs after the reports recovered: an RTCP frame that is neither rejected nor skew-refused clears the remembered rejection (audit A10-6).
- A track change the segmenter cannot apply (no fMP4-muxable track, or a failed rebuild) leaves the published track set and timescale moves at the ones the installed segmenter carries, instead of routing later samples by a set its muxer rejects (audit A10-5).
- Push outputs (RTMP/SRT/RTSP) renegotiate their track selection on the in-band `SampleCursorItem::TracksChanged`, after every sample published under the previous set has been sent, instead of comparing `Trunk::track_generation` before draining the cursor (audit A10-1).
- `ProgramSegmenter::try_new` takes its cursor, track generation and track set in one `Trunk` call, so a concurrent `set_tracks` can no longer leave its marker ignored (audit A10-3). An fMP4 rebuild starts the new init generation at the segment after the last one flushed or still queued, not the trunk's last closed segment, so a stalled DVR pin no longer moves the init (and the HLS discontinuity) onto an earlier segment (audit A10-2).
- `ProgramSegmenter` switches track set on the in-band `SampleCursorItem::TracksChanged` rather than by comparing `Trunk::track_generation` before draining, so samples published before a Smooth quality switch are never muxed under the new init (audit A9-4).
- An fMP4 rebuild after a track change gates only video until the new level's first sync sample; audio no longer dropped for that interval (audit A9-3).
- The RTSP pull warns about rejected Sender Reports only when the rejection starts or its reason changes, and logs the rest at debug, instead of one warning per Sender Report (audit A9-5).
- The Smooth pull forwards the engine's `Output::TracksChanged` as `SessionEvent::TracksChanged` so the trunk's track set follows a quality switch.
- The RTSP pull logs (warn) each Sender Report it ignored for NTP time zero and each set refused for tracks more than an hour apart; a repeated timeline-step discontinuity warns once and the repeats log at debug instead of flooding, and `queue_placed` no longer returns a count only a test read (the tests assert the log output).
- The RTSP pull logs (warn) the aligner's timeline-step `Discontinuity` and placement-rule `State` outputs instead of dropping them silently; `media_plane::SessionEvent` has no equivalent to forward.
- The Smooth pull keeps logging the engine's `Output::Discontinuity` rather than forwarding it: `media_plane::SessionEvent` has no discontinuity event, so unlike `broadcast-client` (`Event::Discontinuity`) the trunk gets no marker; pinned by a unit test.
- Every pull honours the server's `Retry-After` (RFC 9110 §10.2.3) on a `429`/`503`, not only HLS resource fetches: an HLS playlist fetch is retried after the wait instead of ending the session, a DASH retry waits the longer of its backoff and the server's wait, and a Smooth retry passes the wait to `smooth-runtime` (#2393).
- An RTSP pull reads the SETUP reply's transport with `take_negotiated_transport()`, so a track whose reply has no `Transport` header fails with a SETUP protocol error instead of inheriting the previous track's channels.
- An RTSP pull routes interleaved media by the RTP channel the server negotiated for each track, so a server answering `interleaved=1-2` no longer has every frame dropped as an odd channel.
- `rescale_to_90k` now wraps the rescaled RTP timestamp into the 32-bit range explicitly (RFC 3550 §5.1) instead of relying on `as u32`.
- `Recorder::lines` and `Recorder::len` recover a poisoned lock via `PoisonError::into_inner` instead of returning an empty golden.
- DASH, LL-DASH and Smooth answered `404` for every segment after a source reconnect: the MPD `startNumber` and the Smooth fragment names used the new `Trunk`'s numbers while the resource route serves the HLS playlist's. They now use the same public segment numbers, a reconnected run starts its media timeline at the time the DASH manifest derives for its first number (the leader's and every split-audio and WebVTT follower's `tfdt`/`MPEGTS`, the segment timeline, Smooth `c@t`/`tfxd` and the DVR's `start_pts_ns` all agree), and its first segment carries `EXT-X-DISCONTINUITY` with `EXT-X-DISCONTINUITY-SEQUENCE` continuing from the previous origin, and the MPD keeps its `availabilityStartTime`, `startNumber` and Period unchanged across the reconnect (a dynamic MPD update must not change them).
- Retention removed an evicted period's index and data file but left its `pN.event.json` programme sidecar behind, one small file per period for the life of the archive on an EIT-tracked route; it is removed with the period.
- A DVR period roll that failed to open the new file (a transient I/O error) had already advanced the period number and recorded the old period, so the next period started with no init and one period number was skipped; the roll now opens the new file first and only then commits, leaving the recorder unchanged on failure.
- The DVR archived the last segment closed under an fMP4 init in the period of the next init: the init change was applied before the pending segments were drained. Each pending segment is now archived under the init it was closed under (`DvrRecorder::poll_and_persist_inits`, `InitGeneration`).
- Segments a program had closed but the DVR had not yet archived were lost when a source reconnect replaced the program; the replacement's recorder now archives them first.
- The push `ReconnectEngine` reset its backoff and attempt counter as soon as a connection was established, so a destination that accepted the connection and then dropped it was never backed off or given up on. The series now restarts only after the connection stayed up for `push::HEALTHY_CONNECTION` (30 s); `ReconnectEngine::on_connect` no longer resets the counter.
- A catch-up request dropped mid-scan (a client disconnect) released its scan permit while the archive scan kept running on the blocking pool, so aborted requests could exceed `MAX_CONCURRENT_SCANS`; the permit now moves into the blocking task.
- The HLS, DASH and Smooth pull sources' fetch scheduler spawned a delayed fetch (a retry backoff or a paced playlist reload) at once, so it held an in-flight slot while it slept and could keep ready segment fetches from starting; a fetch now takes a slot only when it is due.
- The catch-up playlist joined the archive and the live tail with no `EXT-X-DISCONTINUITY` when the tail did not continue the archive's numbering, as after a DVR recorder panic stopped archiving while the live window advanced; the first tail segment is now marked discontinuous.

- A blank or whitespace-only Bearer token is rejected at config validation (`output_auth.token`, `routes.input.auth.bearer_token`) with `ConfigInvalid`; it previously passed and `Authorization: Bearer ` then authenticated.

### Tests
- WebVTT subtitle renditions after a source reconnect: the run's `X-TIMESTAMP-MAP` starts at the number-derived time and every cue lands where the TSDuck reference puts it on the video timeline, end to end through the production segmenter and the router.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-auth` 0.6 -> 0.7, `broadcast-client` 0.4 -> 0.5, `broadcast-common` 11 -> 12, `broadcast-hls` 0.6 -> 0.7, `caption-convert` 0.5 -> 0.6, `container-probe` 0.3 -> 0.4, `dash-runtime` 0.3 -> 0.4, `dvb-si` 13 -> 14, `hls-runtime` 0.12 -> 0.13, `media-plane` 0.10 -> 0.11, `mpeg-ts` 0.7 -> 0.8, `rtmp-runtime` 0.9 -> 0.10, `rtp-packet` 0.6 -> 0.7, `rtsp-runtime` 0.10 -> 0.11, `srt-runtime` 0.8 -> 0.9, `timed-metadata` 0.9 -> 0.10, `transmux` 0.30 -> 0.31, `webrtc-runtime` 0.6 -> 0.7.
- New sibling dependencies: `broadcast-dash` 0.1, `broadcast-smooth` 0.1, `dvb-stream` 0.9, `smooth-runtime` 0.1.

## [0.17.0] - 2026-11-08
### Changed
- The RTSP, TS-HTTP, HLS-pull, DASH-pull and Smooth-pull inputs share one `spawn_pull::<K>` supervised spawn path and one `pull_route::<K>` constructor over a crate-private `PullDrive` trait, replacing five per-input spawn closures in `spawn_ingest` (#1725).
### Removed
- BREAKING: `MultimuxError::Depay`, never constructed since a malformed RTP datagram is dropped without failing the route and demux/depayload failures keep their `transmux` source (#1726).
- BREAKING: `dashif_ingest::IngestError::{Auth, UnknownPublishingPoint, UnsupportedMedia}`, never constructed: the listener answers those three statuses (output auth challenge, path mismatch 404, demux failure 415) directly (#1726).
### Dependencies
- Sibling crates move to a new epoch: `webrtc-runtime` 0.5 -> 0.6 (one WHIP/WHEP engine, #1725), `rtsp-runtime` 0.9 -> 0.10 (`Error` carries source errors, #1726) and `broadcast-client` 0.3 -> 0.4. The `Cargo.toml` requirements name the new versions.

## [0.16.0] - 2026-11-07
### Fixed
- The DASH and LL-DASH `type="dynamic"` MPDs now carry `MPD@publishTime` (ISO/IEC 23009-1 section 5.3.1.2 Table 3: shall be present for dynamic MPDs, and a later value marks an update). It is the instant the newest listed segment became available, so it is unchanged while the window is unchanged and later after every new segment.
- `rescale_to_90k` (segment ingest) and `ticks_to_us` (DASH period stitcher) divided by a zero timescale; both now share `broadcast_common::timescale` and treat 0 as 1. The call sites already skipped a zero timescale, so no panic was reachable, but the helpers no longer rely on that (c2 H6).
### Changed
- Depends on `broadcast-client` (its `tshttp` module) instead of the absorbed `tshttp-runtime` crate; the policy types are unchanged.
- The Smooth output manifest is written through the shared `broadcast_common::xml_chars` writer helpers (output byte-identical); the in-crate XML test readers are namespace-aware.
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- DASH and LL-DASH share one manifest handler and `ServedEgress` (`output::dash::serve_mpd`); the in-crate tests share `body_string`, `drain` and `video_spec` from `testutil` (c7 G7).
- The DASH period stitcher's `ticks_to_us` uses `broadcast_common::timescale::to_micros` (c6 F7).
- The WHIP and WHEP outputs share one CORS middleware (`webrtc_session::add_cors`), one session registration (`register_session`) and one `SignallingMachine` implementation macro; the push egress, DASH output and segmenters call `CodecConfig::is_video` instead of private copies (c4 D2, M4).
- The five pull routes are one generic `PullRoute<K: PullKind>`; `RtspRoute`, `HlsPullRoute`, `SmoothPullRoute`, `TsHttpRoute` and `DashPullRoute` are type aliases over it with unchanged constructors and builders (c4 D4). The marker types `RtspKind`, `HlsPullKind`, `SmoothPullKind`, `TsHttpKind` and `DashPullKind` are public.
- WHIP and WHEP share their `PATCH`/`DELETE` handlers, the H.264 payload-type choice and the ICE candidate extraction (`webrtc_session::{patch_resource, delete_resource, h264_payload, candidate_lines}`), and the LL-HLS/TS-HLS/catch-up outputs share one master-playlist response and one playlist content-type constant (c3 d:W1, d:H1).
- `split_audio` compares ticks with `broadcast_common::timescale::cmp_ticks` (c3 L1).
- URL userinfo decoding and stripping (RTSP source, HTTP pulls, RTSP push) use `broadcast_auth::{credentials_from_url, strip_userinfo}` instead of four private copies (dedupe D7).
- WHIP source and WHEP output share `webrtc_session::{ensure_connect_info, ice_attr}` (dedupe D14).
- hls-pull, smooth-pull and dash-pull share one `source::driver::terminal_result` (dedupe D13).
- WHIP and WHEP offer parsing share `webrtc_session::single_video_media` (c2 M6).
- The five pull routes (`RtspRoute`, `HlsPullRoute`, `SmoothPullRoute`, `TsHttpRoute`, `DashPullRoute`) share a crate-private `PullTarget` (name, URL, timeouts, credentials, redacting `Debug`); public constructors unchanged (c2 M1).
- DASH-pull fetch retries use the shared `ReconnectSchedule` (500 ms to 4 s, equal-jittered) instead of a private jitter-free doubling (c2 L2).
- TS packet size and sync byte come from `mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE}` instead of a local copy (c6 C6-07).
### Removed
- BREAKING: Unused `origin::limit::RETRY_AFTER_SECS` (c2 TH1).
### Added
- `MultimuxError::Flv(transmux::FlvError)`: an RTMP ingest FLV demux failure keeps its source instead of a flattened `Depay` string; WHIP RTP depayload failures surface as `MultimuxError::Transmux` (c6 C6-14).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-client` 0.2 -> 0.3, `broadcast-common` 10 -> 11, `broadcast-hls` 0.5 -> 0.6, `caption-convert` 0.4 -> 0.5, `container-probe` 0.2 -> 0.3, `dash-runtime` 0.2 -> 0.3, `dvb-si` 12 -> 13, `hls-runtime` 0.11 -> 0.12, `media-plane` 0.9 -> 0.10, `mpeg-ts` 0.6 -> 0.7, `rtmp-runtime` 0.8 -> 0.9, `rtp-packet` 0.5 -> 0.6, `rtsp-runtime` 0.8 -> 0.9, `srt-runtime` 0.7 -> 0.8, `timed-metadata` 0.8 -> 0.9, `transmux` 0.29 -> 0.30, `webrtc-runtime` 0.4 -> 0.5. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.15.0] - 2026-11-03
### Fixed
- A Playlist blocking reload now waits three published Target Durations (never less than 5 s) before answering `503`, instead of a fixed 5 s, so a request for the next segment of a route with 5 to 6 s segments is served rather than shed just before the media arrives (RFC 8216bis section 6.2.5.2, issue #1651). The `503` carries `Retry-After: 1`. Applies to the media, I-frame, audio and subtitle playlists and the TS-HLS playlist.

### Added
- `CLOSED-CAPTIONS` renditions take `LANGUAGE` from the ATSC `caption_service_descriptor` in the video's PMT loop (issue #1428): a 708 service by `caption_service_number`, 608 channels when all declared 608 entries agree on the language. `closed_caption_overrides` still win, and a stream without the descriptor gets no `LANGUAGE`. `RouteHandle::note_closed_caption_languages` is the new hand-off.
- Caption detection reads the real channel and service (issue #1428): CEA-608 text is attributed to `CC1` to `CC4` by field and control-code channel bit (a stream carrying text on both fields declares `CC1` and `CC3`), XDS, text mode, null padding and bad-parity pairs declare nothing, and every CEA-708 service present is declared as `SERVICEn`. After 10 seconds of video with no caption found a route declares `CLOSED-CAPTIONS=NONE` on every variant; a caption found later replaces it with the caption group.

## [0.14.0] - 2026-11-01

### Changed (BREAKING: epoch)
- Builds against new caret epochs of workspace siblings (`transmux` 0.27 -> 0.28, `broadcast-hls` 0.4 -> 0.5, `hls-runtime` 0.9 -> 0.10, `media-plane` 0.7 -> 0.8, `timed-metadata` 0.7 -> 0.8, `caption-convert` 0.3 -> 0.4). A caret-epoch change is major-class for a 0.x crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` section 2), whatever its own API diff, so this release is a minor bump; consumers must resolve a single copy of each of those crates.
- LL-HLS media playlists change on the wire through `hls-runtime` 0.10 (migration note): `EXT-X-TARGETDURATION` is frozen once published and rounded up instead of to the nearest integer (5.1 s segments: `6`, was `5`); `EXT-X-SERVER-CONTROL` adds `HOLD-BACK` (3 x Target Duration, see the entry under Fixed), `CAN-SKIP-UNTIL` (6 x Target Duration) and `CAN-SKIP-DATERANGES=YES`, and `_HLS_skip` is answered with an `EXT-X-SKIP` delta update; `EXT-X-DISCONTINUITY-SEQUENCE:0` is always present. Non-LL clients hold back three target durations, so the rounding moves them one segment-length-rounded-up further from the live edge (18 s instead of 15 s for 5.1 s segments).
### Added
- `tests/hdr10plus_route.rs`: HDR10+ over a route fed the Tears of Steel TS fixture (issue #1428): `SUPPLEMENTAL-CODECS` `/cdm4` + `VIDEO-RANGE=PQ`, all 259 HDR10+ SEI byte-identical in the served fMP4, ffprobe HDR10+ side data on every frame, and `mediastreamvalidator` findings equal to the same stream without the SEI.
- Dolby Vision profile 5, 8.1 and 8.4 routes (issue #1428): the fMP4 init carries `dvcC`/`dvvC` (and `dvh1` for profile 5) and the multivariant playlist carries the Dolby Vision `CODECS`/`SUPPLEMENTAL-CODECS`/`VIDEO-RANGE`; RPU NAL units pass through unchanged.
- HDR10 routes (issue #1428): an HEVC HDR10 MPEG-TS input now yields an fMP4 init with `colr` + `mdcv` + `clli` and a multivariant playlist with `VIDEO-RANGE=PQ` (HLG: `HLG`; SDR stays omitted), with `CODECS` taken from the real SPS (`hvc1.2.4.L153.90`, via the `transmux` codec-string fix). Pinned by `tests/hdr10_route.rs` against `private/fixtures/hdr10/meridian-hdr10-60f.ts`, with ffprobe, GPAC `MP4Box -diso` and Apple `mediastreamvalidator` as external oracles (they skip when absent); the ffprobe check strips all in-band SEI so only the boxes can supply the values.
- WebVTT subtitle renditions on a low-latency route now publish real partial segments (issue #1592). Each subtitle part is cut where the video part is cut and has the same duration, and is a complete WebVTT document: the `WEBVTT` line, the same `X-TIMESTAMP-MAP` as the segments and the cues displayed during that part. The subtitle playlist lists `EXT-X-PART-INF`, `EXT-X-PART` and `EXT-X-PRELOAD-HINT` like the video playlist, and blocking reload with `_HLS_msn` and `_HLS_part` waits for the requested subtitle part.

### Fixed
- Concurrent first requests to a freshly built route now all see complete playlists (issue #1637): a media playlist no longer shows `EXT-X-MAP` without segments, a subtitle playlist no longer shows 0 segments, and the master playlist keeps its `FRAME-RATE` and `AVERAGE-BANDWIDTH`. The fix is in `hls-runtime`; the shared test rigs no longer prime the route before sharing it.
- A mid-stream PMT change keeps each teletext subtitle page on its own rendition: pages are matched to the declared renditions by identity (page number, language, hearing-impaired flag), never by position, so a dropped or reordered page no longer serves one language under another rendition's `EXT-X-MEDIA`, and a page with no declared rendition is not served. `SubtitleServing` gained `identity`.
- When two teletext pages share a language and hearing-impaired flag, every one after the first is declared without `AUTOSELECT=YES`, so AUTOSELECT=YES renditions keep distinct LANGUAGE/CHARACTERISTICS combinations (RFC 8216bis §4.4.6.1.1). Hearing-impaired pages stay `AUTOSELECT=YES` (Apple HLS authoring spec 4.6 is a MUST).
- A syntactically invalid `Range` (`bytes=5-3`, `bytes=-`) is ignored and the full body served with `200`, not answered `416` or a whole-body `206` (RFC 9110 §14.1.1, §14.2).
- The video `PART-TARGET` follows the segmenter's frame-grid target (issue #1621), so non-terminal partial segments stay within 85% to 100% of it at 23.976, 25, 29.97, 30, 50 and 59.94 fps; `PART-HOLD-BACK` stays three times the largest target across renditions. `mediastreamvalidator` no longer reports `#EXT-X-PART non-terminal partial segment duration must be at least 85% of PART-TARGET` on the Tears of Steel route, and `tests/hdr10plus_route.rs` requires its absence.
- RTSP, RTP and WHIP video inputs with B-frames now carry a monotonic DTS no later than the PTS (issue #1611, via `transmux::RtpStreamDepacketiser`), so their fragmented-MP4/TS outputs get real composition offsets instead of `dts == pts` in decoding order.
- The reconnect schedule's equal jitter is strictly below the raw delay (`[raw/2, raw)`, as documented): `Duration::mul_f64` rounds to the nearest nanosecond, so a top-of-band draw on a raw delay under about 16 ms could round up to exactly the raw delay. Its test `a_long_life_resets_the_backoff` (issue #1617) also no longer treats a delay observed on the millisecond-rounded paused clock as out of band.
- A Playlist blocking reload (`_HLS_msn`) that the stream never satisfies now answers `503` after the blocking timeout on the media, I-frame, audio and subtitle playlists and the TS-HLS playlist, as RFC 8216bis section 6.2.5.2 says ("SHOULD return Service Unavailable, such as HTTP 503"). It answered `404`, which the validator reports as a missing playlist.
- Split-audio followers drop audio samples that precede the shared origin even when they arrive after the first leader cut fixed it. They used to be packed into the first audio part, which lasted 0.352 s against a 0.2 s Part Target Duration on the france2 capture (issue #1599, RFC 8216bis section 4.4.4.9).
- Split-audio playlists carry their own `PART-TARGET`: the route's part target rounded up to a whole number of audio frames (0.224 s for 32 ms E-AC-3 frames against 0.2 s), so no audio Partial Segment exceeds it (RFC 8216bis section 4.4.4.9). `PART-HOLD-BACK` follows the largest `PART-TARGET` and `EXT-X-SERVER-CONTROL` stays identical on every playlist (sections 4.4.3.8 and 6.2.4). Apple `mediastreamvalidator`'s level-4 'Partial Segment duration exceeds PART-TARGET' finding on every audio playlist is gone (issue #1603).
- Split-audio playlists resolve their resources from the playlist directory (see `hls-runtime`), and the validator tests now mirror them that way (issue #1599).
- On a route without split audio or subtitles the I-frame playlist's rendition report for the media playlist now carries the media playlist's live edge including `LAST-PART` (issue #1595, fixed in `hls-runtime`); the media playlist itself has no required report (RFC 8216bis Appendix B.1).
- A low-latency playlist (video, split audio, WebVTT subtitles) no longer lists an `EXT-X-PART` with `DURATION=0` (issue #1597): the subtitle parts copied the leader's part durations, and the leader's final part of a segment had a zero duration when only audio or teletext samples remained at the cut (fixed in `transmux`, which now merges them into the part before the cut). Every playlist with an `EXT-X-PART` also carries an `EXT-X-PRELOAD-HINT` right after a segment closes (issue #1577, fixed in `hls-runtime`).
- The WebVTT subtitle playlists of a low-latency route now carry the same `EXT-X-SERVER-CONTROL` attributes and values as the video playlist (RFC 8216bis section 6.2.4) plus `EXT-X-PART-INF`, so Apple's `mediastreamvalidator` no longer reports "Missing EXT-X-PART-INF tag" or "Missing server control attribute" three times on them (issue #1589).

### Changed
- The subtitle followers no longer hold a segment back for up to one target duration waiting for its open cues to close. A segment or part is published at the video cut. A cue that is still on screen at that moment is written with its end clamped to the end of the part or segment and written again, with its original start, in each following part and segment until it closes, when its real end is used (RFC 8216bis section 3.1.4). A cue whose closing teletext data arrives after the part or segment that contains its real end was published keeps the clamped end in that copy.
- Route `audio_profiles` HE-AAC tracks now use the output sample rate as their media timescale (`mdhd` 44100 for a 22050 Hz core, 2048-tick AAC frames) in every fMP4 output.

### Added
- WebVTT subtitle renditions from DVB teletext (issue #1428): once the track set shows a teletext PID, every page its PMT teletext descriptor lists as a subtitle page (type 0x02) or a subtitle page for hearing impaired people (type 0x05) is declared as an `EXT-X-MEDIA TYPE=SUBTITLES` rendition in group `subs` (`LANGUAGE` from the ISO 639-2 code as BCP 47, `NAME` the language plus ` (SDH)` for type 0x05 and the page number where two names would clash, `AUTOSELECT=YES` for hearing-impaired pages, Apple's hearing-impaired `CHARACTERISTICS`, `DEFAULT=NO`), with `SUBTITLES="subs"` on every `EXT-X-STREAM-INF` and `wvtt` in `CODECS`. Each is a sibling LL-HLS playlist (`subs-{n}.m3u8`, up to 8 per program) of `.vtt` segments served as `text/vtt` with the primary's target duration and low-latency setting, in the rendition reports of every playlist. Subtitle segment N covers the span of video segment N with the same media sequence number, including when it has no cue. A segment is published when every cue overlapping it has closed, or once the video's media time has passed its end by one target duration; a cue still open then is written with the segment end as its end and again, with its original start, in the next segment. Each segment starts `WEBVTT` / `X-TIMESTAMP-MAP=LOCAL:00:00:00.000,MPEGTS:0` (the fMP4 timeline starts at zero at the timeline origin the split-audio followers share) and cue times are the cue PTS minus that origin. New route field `subtitles` (default `true`; `false` leaves the master and segments as they were). `RouteHandle::with_subtitles`, `RouteHandle::subtitle_servings`, `SubtitleServing`. Apple's `mediastreamvalidator` adds only its low-latency tag findings for these playlists (`EXT-X-PART-INF`, part-related `EXT-X-SERVER-CONTROL` attributes: a WebVTT playlist has no partial segments yet). **Not yet:** routes with a `ts_hls` output get no subtitles (only fMP4 routes do). **Breaking:** `Route` is not `#[non_exhaustive]`, so code that builds it with a struct literal must add `subtitles` (use `true` for the default behaviour); deserialised configs are unaffected (`#[serde(default)]`). New dependency `caption-convert` (feature `teletext`).
- Closed captions in the multivariant playlist (issue #1428): the per-program segmenter looks for A/53 caption data in H.264/HEVC SEI and MPEG-2 picture user data while the route runs, and once found the master advertises one `EXT-X-MEDIA TYPE=CLOSED-CAPTIONS` per stream (field 1 -> `CC1`, field 2 -> `CC3`, CEA-708 services -> `SERVICEn`) with `CLOSED-CAPTIONS="cc"` on every `EXT-X-STREAM-INF`. The master claims no captions before the first detection and is byte-identical for a route with none. New route field `closed_caption_overrides` (`{"instream_id":"CC1","name":"English","language":"en"}`, validated in `Config::validate`) sets `NAME`/`LANGUAGE` per stream; it never advertises a stream the video lacks. `RouteHandle::with_closed_caption_overrides` / `note_closed_captions`. **Breaking:** `Route` is not `#[non_exhaustive]`, so code that builds it with a struct literal must add `closed_caption_overrides` (use `Vec::new()`).
- Route `audio_profiles` (issue #1428): per-track `"he-aac"` / `"he-aac-v2"` declaration (`track` is an `index` or `track_id` selector) so an ADTS HE-AAC track gets explicit hierarchical SBR / SBR+PS signalling in its fMP4 init `AudioSpecificConfig` and `mp4a.40.5` / `mp4a.40.29` in the HLS `CODECS`, instead of the implicit AAC-LC `mp4a.40.2`. Applied where tracks leave the `Trunk` for an init segment or master playlist; wins over the PMT `AAC_descriptor`. HE-AAC v1 is reachable only through this declaration (a v1 descriptor value is also valid for plain AAC-LC, EN 300 468 Table 26 note 7); transmux itself honours only an HE-AAC v2 descriptor. New public items: `config::AudioProfile`, `config::AudioProfileOverride`, `Route::audio_profiles`, `RouteHandle::with_audio_profiles`. Adding the `Route::audio_profiles` field means a `Route` struct literal must name it (`Vec::new()` keeps today's behaviour); deserialised configs are unaffected (`#[serde(default)]`). Output is byte-identical when neither the declaration nor a PMT descriptor says HE-AAC.
- Split-audio routes now expose `#EXT-X-RENDITION-REPORT` between sibling renditions (issue #1428 slice 4); Apple `mediastreamvalidator` no longer reports "Missing rendition report".
- Split-audio routes serve a correct multivariant playlist (issue #1428 slice 3): per-group `CODECS` including the audio codec, `BANDWIDTH`/`AVERAGE-BANDWIDTH` summing video and audio, and `LANGUAGE`/`NAME`/`CHARACTERISTICS`/`CHANNELS` derived from the PMT when the route's `audio_renditions` leave them unset (config values win). `declared_bandwidth_bps` applies to the video part only. The primary playlist's `CODECS` no longer names audio mapped to a separate rendition. Config validation accepts empty `language`/`name` on a route with `audio_rendition_sources`.
- Split-audio followers now cut audio parts on the leader's part boundaries, so each audio playlist's live edge (MSN, part) tracks video's within one part; blocking reload on an audio part unblocks as soon as the matching audio part is published. Rendition reports show audio LAST-PART equal to video's within one part.

### Changed
- Dependency `sdp-types` 0.2 -> 0.3. No public API exposure.

### Changed
- Dependency `getrandom` 0.2 -> 0.4 (internal OS-RNG call sites: `getrandom::getrandom` -> `getrandom::fill`). No public API exposure.

### Changed
- Dependency `parking_lot` 0.12 -> 0.13.

### Changed
- `ProgramSegmenter::apply_track_change` now forwards a changed track spec (audio ASC / sample rate / channels, video frame rate / display parameters) to the running TS-HLS segmenter via `update_track` so it arms `#EXT-X-DISCONTINUITY` instead of rebuilding or ignoring the change (issue #1425). `update_track`'s result is now typed so an unknown (new) track is admitted via `add_track` without a spurious warning.

### Changed
- HTTP listeners now serve HTTP/2 (RFC 9113) alongside HTTP/1.1 on the same port via hyper-util's auto builder: h2c prior-knowledge connections are accepted, with HTTP/2 keep-alive and concurrent-stream limits applied. HTTP/1.1 clients continue to work unchanged.

### Added
- LL-HLS origin responses now set the RFC 9218 `Priority: u=<urgency>` response header (`u=1` for playlists, `u=2` for parts and segments).
- Route-level `audio_renditions` config field (serde, default empty) listing audio renditions for the HLS master playlist, plumbed into `HlsOriginBuilder::audio_renditions` (issue #1428 slice 1; audio playlist URIs 404 until split-mux slices land).
- Opt-in split audio (issue #1428 slice 2b): route field `audio_rendition_sources` (one `{"index": n}` or `{"track_id": n}` selector per `audio_renditions` entry, validated in `Config::validate`: matching count, `llhls`-only outputs, unique selectors, unique relative rendition URIs) serves each mapped audio track as its own LL-HLS media playlist at its declared URI, from its own sibling `Trunk`/`HlsOrigin`, while the primary playlist carries only the remaining tracks. Renditions share the primary's media sequence numbers and one timeline origin (the start of the leader's first segment), so audio and video `tfdt` align to within one audio frame; a leader segment with no audio sample is published as an `EXT-X-GAP` segment of the leader's duration. Audio segments and parts are produced one leader segment behind the leader (a leader cut is known only once it has finished); a track appearing mid-stream starts at the next leader cut. Empty by default: output is unchanged.

### Fixed
- I-frame playlist `EXT-X-RENDITION-REPORT` now uses the configured `playlist_name` instead of the hardcoded `"media.m3u8"`.
- `_HLS_skip` query parsing now accepts only the exact spec tokens `YES` and `v2`; lowercase variants are ignored (full playlist).
- `stream_in_progress_segment` now serves the streamed whole-segment response with `Content-Type: video/iso.segment` (was `video/mp4`), matching other `.m4s` segments and parts (Apple HLS authoring spec 10.4).

- The `dash_pull` HTTP client now refuses a redirect to another origin (scheme, host or port) unless the route sets `allow_cross_origin` (default off), in addition to the hop cap and the https->http downgrade refusal; the DASH core pins the same origin for MPD-derived URLs. `hls_pull`, `ts_http` and `smooth_pull` have no such setting and keep following cross-origin redirects.

### Changed (BREAKING: `dash_pull` runs on `dash-runtime`)
- **`dash_pull` is a host over `dash_runtime::client::DashClient`.** The tokio loop and the media-plane mapping stay; MPD parsing, segment addressing, the UTC clock, refresh, the live join, availability gating, failure classification and track selection are the core's. Every observable difference is listed here and, with the reasons, in `docs/dash-runtime/DESIGN.md` section 12.3.
  - **Clock.** `jiff::Timestamp::now()` is gone from the pull path (a guard test keeps every clock read out of `source::dash_pull`; time comes from one `HostClock` seam). The host UTC clock is anchored at open and every 600 s; for a live MPD the ladder is `UTCTiming` (`direct`, `http-xsdate`, `http-iso`, `http-head`, `http-ntp`) over the host clock over the MPD response `Date`. A dynamic MPD without `availabilityStartTime`, or with no usable clock source, now ends the attempt with a typed error (it used to start at `@startNumber`).
  - **Join point and early requests.** A live pull joins `suggestedPresentationDelay` (else the larger of 4 s and three maximum segment durations) behind the UTC live edge and delivers that much media at once; it never requests a segment before its availability start. A `425`, or a `404`/`410` within 1 s of availability, is retried at 250 ms doubling to 1 s without counting; the old fixed 500 ms retry of any live `404` (240 times, about two minutes) is gone. A `404`/`410` inside the window is a counted failure.
  - **Failures.** Per resource, consecutive failures back off 0.5 s doubling to 4 s. A segment is given up after 4 (a static presentation ends the attempt; a live one skips it, marks a discontinuity and counts `multimux_pull_fragment_abandoned_total`), an init or `sidx` after 4, MPD refreshes after 8 in a row; a refresh that does not parse is retried instead of ending the attempt. The first MPD failing or not parsing, and any `401`, still end the attempt at once.
  - **Periods and tracks.** Every Period plays, in order (it was the last Period only), and the sample timeline is stitched across Period boundaries and gaps so a Period that restarts its clock does not run time backwards in the `Trunk`. Per Period one video AdaptationSet (Role `main`, else the first) at its highest Representation and one audio AdaptationSet play, where it was the first Representation of every AdaptationSet; text, MPEG-2 TS, WebM, trick-mode and protected sets are dropped with a logged reason. Protected content with nothing else to play is `MultimuxError::Encrypted`.
  - **Addressing and requests.** `SegmentList`, `SegmentBase` + `sidx` with byte-range requests, `BaseURL` alternates at every level, `$Bandwidth$`, `S@n`, `@endNumber` and `urn:mpeg:dash:urlparam:2014` now work. The MPD refresh is conditional (`If-None-Match`/`If-Modified-Since`, `304` absorbed) and follows `minimumUpdatePeriod` with a 1 s floor; a redirect of the MPD is the base of its relative URLs. `UTCTiming` requests never carry credentials. The MPD body cap is 4 MiB (64 MiB before) and a window of 4 segment requests replaces one per Representation.
  - **Cross-origin URLs are refused by default.** Every URL an MPD makes the server request (`BaseURL`, segments, `UTCTiming`) must have the MPD's own origin, so a remote manifest cannot make a server-side pull fetch an internal address; a Representation that leaves it is dropped. An MPD served from one host with segments on a CDN needs `"allow_cross_origin": true` on the route.
  - **Metrics.** No metric was added or renamed; `multimux_pull_fragment_abandoned_total` now counts the segments the core gives up on.
- **API.** `InputSpec::DashPull` gains `allow_cross_origin` (serde default `false`; a constructor or exhaustive pattern without `..` breaks). `source::dash_pull`: removed `DashAction`, `DashResourceId`, `RepIndex` and `DashIngestSession::with_clock`; `DashIngestSession` is now fed `DashInput` and hands out `dash_runtime::client::Action`, with `set_wall_clock(mono_us, unix_us)` in place of the clock closure; added `DashPullRoute::with_cross_origin_urls`, `dash_config`, `pull_limits`, `FetchTarget`, `PROGRAM`. New dependency: `dash-runtime`.

### Fixed (DASH-pull adoption)
- Samples of a fragment whose `trun` carries sizes only now have their real duration and sync flags: `transmux::Fmp4Demux` takes them from the init movie's `trex` (see the `transmux` changelog). GPAC's multi-Period output played through `dash_pull` had every sample of such a fragment at one `dts`.

### Fixed (round-9 audit F1/F3)
- **`ts_hls` no longer serves an empty playlist forever for an H.264 stream with no IDR picture.** The `idr_only` default (Apple HLS Authoring Spec 7.4) stays the preferred cut rule, but after `IDR_FALLBACK_TARGETS` (3) target durations, at least `IDR_FALLBACK_MIN_SECS` (6 s), of IDR-less video the start gate replays the stream from the oldest non-IDR sync sample it saw and the segmenter cuts on non-IDR random-access points for the rest of the stream. New per-route option `Route::ts_hls_idr_fallback` (`"auto"` default, `{"targets": N}`, `"never"` = the old strict behaviour). Either way the operator is told once: a `warn` log, the counter `multimux_ts_hls_non_idr_total{route,mode}` and the admin route status field `ts_hls_idr` (`"fell_back"` / `"awaiting"`, `null` while IDR-aligned). A route that is IDR-aligned reports and counts nothing.
- **A PMT-declared PID that never carries a packet no longer holds every TS output back until 4 MiB of input.** `TsIngestSession` now calls `StreamingTsDemux::release_silent_heads` once one second (`SILENT_PID_SETTLE`) of arrival time has passed, so a low-bitrate SPTS starts in about a second instead of tens of seconds or never. A silent PID that sends later is announced by a later track change.
- `ts_hls` segment `EXTINF` now matches the segment's audio and video content (transmux: the segmenter holds a cut for lagging audio); verified with Apple's `mediastreamvalidator` through the full route.

### Fixed (round-9 audit F4/F5)
- A finite source no longer reconnects forever. An `hls_pull`/`dash_pull`/`smooth_pull` route whose playlist or manifest ends cleanly (`#EXT-X-ENDLIST`, a static MPD or Smooth manifest) used to be re-pulled about three times a second (47 segment GETs/s against the origin), each re-publish rejected as a "second concurrent publisher". The route is now marked `HealthState::Ended` (new variant, label `ended`), keeps serving what it published, and the supervisor does not reconnect it. `GET /readyz` and `multimux_route_up` count an `Ended` route as serving, like a `loop: false` file route.
- The supervisor releases a route's publisher slots when an attempt ends, so a reconnect is never rejected as a concurrent publisher; the backoff only restarts from the floor after an attempt stayed live for at least 30 s (`HEALTHY_LIFE`), so a source that goes live and drops within seconds backs off 1, 2, 4 s up to the cap instead of retrying every 250-500 ms.
- A live `hls_pull`/`dash_pull`/`smooth_pull` route now produces closed segments on its outputs. A pulled segment delivers all of its samples in one fetch, which overran the 64-entry timed ring before the segmenter could drain it; the cursor reported `Lagged`, the samples were lost, and no segment ever closed. Pull inputs now use a 2048-entry timed ring (`source::pull_trunk_config`), and a segmenter that lags logs a warning instead of dropping samples silently. Covered by `tests/hls_pull_live.rs` (a sliding-window live origin and a finite playlist, both cut from a real fixture).

### Changed
- TS-over-HTTP ingest (`source::ts_http`) now consults the shared `tshttp-runtime` policy core (new dependency): a finite response (`Content-Length` / 206 `Content-Range`) that ends before all declared bytes arrived is a failed `Connect` ("truncated transfer") instead of a clean `Ended`, and the post-establishment stall (same threshold, `ingest_read_timeout_secs`, same error text) is decided by the core. Reconnect/backoff stays with the route supervisor; the core's start timeout is disabled. Redirect and auth behaviour is unchanged. Covered by `tests/ts_http_policy.rs` and the `source::ts_http` unit tests.

### Added
- `ts_hls` outputs now cut segments on IDR pictures only by default (Apple HLS Authoring Spec 7.4, issue #1425): new per-route option `Route::ts_hls_cut` (`"idr_only"` default, `"any_rap"` restores the previous open-GOP-tolerant rule; unknown values are rejected by serde), `RouteHandle::with_ts_cut_policy`. Open-GOP-only sources (no IDR at all) therefore produce no `ts_hls` segments unless `any_rap` is set. fMP4/CMAF outputs always cut on any random-access point. The start gate opens on the first IDR under `idr_only`.
- A `ts_hls` output refuses HEVC and AV1 (Apple HLS Authoring Spec 1.5): the program is not segmented and the typed `MultimuxError::UnsupportedCodec` text is exposed as `RouteHandle::output_error()` and as `output_error` in the admin route status. This is a runtime check (codecs are only known once a program's tracks arrive); `Config::validate` cannot know them.
- `Route::declared_bandwidth_bps: Option<u64>` (serde, default `None`) and `RouteHandle::with_declared_bandwidth_bps(...)` — operator-declared peak bitrate wired into `HlsOriginBuilder::declared_bandwidth_bps`. Master playlist requests before the first measurable segment now return `503 Service Unavailable` with `Retry-After: 1` instead of a fabricated `BANDWIDTH`.


### Fixed
- A TS-over-HTTP route whose connection sent bytes but never produced a program (a PAT with no PMT, a PAT trickling forever) was never bounded by the handshake deadline, because the driver is `Live` from the first byte: silence was only caught after `IngestTimeouts::read_idle` and a trickle never. The shared policy core's start timeout is now the route's `IngestTimeouts::connect` and its `sampled` input is "a program was announced", so such a route fails with `ts/http handshake timed out: no media within <connect>` and the supervisor reconnects. Behaviour change: a TS stream that takes longer than the connect budget to announce its first program now fails instead of waiting.
- HLS pull input no longer stalls forever on an `#EXT-X-KEY:METHOD=AES-128` playlist (issue #1477). `run_hls_pull` now fetches every `Action::FetchKey` through the same authenticated GET path as segments (credentials stay scoped to the configured origin; redirect policy unchanged), bounds a key body at 4096 bytes, treats a non-2xx, transport error, oversized body or non-16-byte body as a failed fetch (`HlsClient::on_key_error`, then the existing bounded retry), and feeds a good key to `HlsClient::on_key`. A segment that does not decrypt (`DecryptFailed`) and any unsupported encryption (`SAMPLE-AES`, encrypted `EXT-X-MAP`, key without URI) end the session with the typed `MultimuxError::LlHls(..)` error instead of stalling or passing ciphertext through. `HlsFetchId` gains a `Key(KeyId)` variant and `HlsIngestSession::key_fetch_failed`. Covered by `tests/hls_pull_keys.rs`.

- `parse_segment_filename` now accepts the real instance form `seg-{track}-{instance}-{seq}.m4s` in addition to the legacy `seg-{track}-{seq}.m4s` (issue #1422). As a result `inject_segment_events` (DASH SCTE-35 `emsg` splice) and the in-progress chunked whole-segment fallback now actually run for real HLS/DASH filenames instead of only the unit tests' short names. `iframe-seg-…` URIs are deliberately excluded so I-frame byte ranges never drift. Box-scan assertions in `tests/origin_iframe.rs` cover the new behaviour.


### Changed
- LL-HLS media playlists now carry `HOLD-BACK` (3 x Target Duration, RFC 8216bis §4.4.3.8) in `#EXT-X-SERVER-CONTROL`; Apple's `mediastreamvalidator` rejects a low-latency playlist without it. Wire-visible: `media.m3u8` grows by `,HOLD-BACK=<3 x target>` (golden `origin_response_headers` content-length 248 -> 261). Remaining validator findings on the live origin are tracked in #1429.
- HTTP origin resource responses now serve fragmented-MP4 segments and parts (`.m4s`) as `video/iso.segment` instead of `video/mp4` (Apple HLS authoring spec 10.4); init segments (`init-*.mp4`) stay `video/mp4` and MPEG-TS segments stay `video/mp2t`. Wire-visible: DASH clients fetching `.m4s` from the shared resource route also see the new type — DASH players use the MPD `@mimeType`, not the response header.

### Added
- DASH-IF Live Media Ingest listener now streams a `Segment` request body as CMAF chunks (P3b): `Begin`/`Chunk`/`Finish` jobs over the pump, with per-object byte cap and total body timeout preserved; `IngestError::SegmentInProgress` (409) on concurrent same-representation segments.
- DASH-IF Live Media Ingest HTTP listener (`InputSpec::DashifIngest`): axum catch-all POST/PUT handler, bounded channel to a per-publishing-point pump task owning `DashifIngestSession`, status mapping, publishing-point prefix enforcement. (P2b-1)
- DASH-IF Live Media Ingest sans-IO ingest session (`DashifIngestSession`, `IngestObject`) under `dashif_ingest::session`: per-Representation init bytes + `local_to_global` track-id remap in MPD order, `Established`/`NewProgram`/`Sample` events, buffered flush, `lmsg`/`slat` handling.
- Live HLS playlists (`media.m3u8`, `iframe.m3u8`, and TS-HLS `media.m3u8`) now carry `#EXT-X-PROGRAM-DATE-TIME` by default (Apple HLS authoring 8.4 MUST): `Config::program_date_time` defaults to `"arrival"` (wall-clock at arrival, sampled once per origin; an explicit trunk time anchor still wins). Set `"off"` to restore the previous output. `RouteHandle::with_program_date_time(...)` exposes the same knob for non-config routes.
- `ProgramSegmenter` now start-gates on the first video sync (IDR) sample (Apple HLS authoring 7.4 MUST, issue #1425): for programs whose track set contains a video track, timed samples (all tracks) are dropped until the first video sync sample, which opens the stream; audio-only programs are not gated. Dropped samples never pin the media anchor. The gate re-arms only when the segmenter is rebuilt for a changed track set.
- LL-HLS output now serves an I-frame (trick-play) playlist at the fixed path `/iframe.m3u8` and advertises it in `/master.m3u8` via `#EXT-X-I-FRAME-STREAM-INF` when available (issue #1413 P3); `_HLS_part` on `/iframe.m3u8` is rejected with `400`.
- HTTP origin now delivers HLS playlists (and DASH MPDs) with `Content-Encoding: gzip` when the client sends `Accept-Encoding: gzip` (Apple HLS authoring spec 10.1): tower-http `CompressionLayer` (new `compression-gzip` feature) gated by a response content-type predicate so only `application/vnd.apple.mpegurl` / `application/dash+xml` responses are compressed; media segments, init segments and parts stay byte-exact (no `Content-Encoding`, no `Accept-Ranges` removal). `Vary` carries both `Origin` and `Accept-Encoding`. `gzip;q=0` and unknown encodings (e.g. `br`) yield the identity body.
- HTTP origin resource responses (`init-*.mp4` / `seg-*.m4s` / `part-*.m4s`) now honour `Range: bytes=...` (RFC 9110 §13.1.5, §14.1-14.4, §15.3.7, §15.5.17): a single satisfiable byte range returns `206 Partial Content` with a matching `Content-Range`/`Content-Length`, unsatisfiable ranges return `416` with `Content-Range: bytes */<total>`, suffix and open-ended ranges are supported, multiple ranges and non-`bytes`/invalid ranges (and any request carrying `If-Range`) are answered with `200` and the full body, and every response advertises `Accept-Ranges: bytes`. This is the P0 prerequisite for serving I-frame playlist `EXT-X-BYTERANGE` entries. Range is applied to the final (emsg-spliced) bytes.

## [0.13.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `broadcast-auth` 0.4 -> 0.5, `broadcast-hls` 0.3 -> 0.4, `container-probe` 0.1 -> 0.2, `dvb-conformance` 11 -> 12, `dvb-si` 11 -> 12, `hls-runtime` 0.8 -> 0.9, `media-doctor` 0.10 -> 0.11, `media-plane` 0.6 -> 0.7, `mpeg-ts` 0.5 -> 0.6, `rtmp-runtime` 0.7 -> 0.8, `rtp-packet` 0.4 -> 0.5, `rtsp-runtime` 0.7 -> 0.8, `scte35-splice` 3 -> 4, `srt-runtime` 0.5 -> 0.6, `timed-metadata` 0.6 -> 0.7, `transmux` 0.26 -> 0.27, `webrtc-runtime` 0.3 -> 0.4). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed (determinism of multi-program ingest)

- **Behaviour change (ProgramIds are now stable):** `ProgramTracker` (the TS ingest session under `ts_udp`/`ts_http`/`srt`) minted `ProgramId`s by iterating a `HashMap`, so on a multi-program transport stream the `ProgramId` of each `program_number`, the `NewProgram` announce order and (mid-stream) the `TracksChanged` order were random per process (the same bug exists in `multimux-v0.12.0`, not a later regression). Programs resolved together are now assigned `ProgramId(0..)` in ascending `program_number` order, and `TracksChanged` is emitted in `ProgramId` order with tracks sorted by `track_id`; a program's URL is stable across restarts. A program first seen mid-stream still takes the next id in arrival order. Any consumer that hard-coded a `ProgramId` observed from a previous random run must re-read it.
- `RouteHandle`'s per-program map and `media_plane::ingress::IngestDriver::programs()` iterate in `ProgramId` order (they were `HashMap` iteration), so per-program drive/DVR-drain order is reproducible; the config-reload diff reports removed routes in name order.

### Fixed (end-of-input flush of RTP depacketisers)

- `RtpUdpIngestSession::finish`, `RtspIngestSession::finish` and `WhipIngestSession::finish` were no-ops, but `RtpStreamDepacketiser` always holds the last access unit (the one-AU-late `pending` sample, and any AU whose marker bit never arrived). They now call `RtpStreamDepacketiser::flush` per track at end of input (a pending AU is complete by definition at end of stream); the last frame of every track is no longer lost. Idempotent.

### Fixed (end-of-input demux flush)

- `TsIngestSession::finish` (the session under `ts_udp`/`ts_http`/`srt`) was a no-op, so it never called `StreamingTsDemux::finish()`. On a capture whose declared PID never carries data (the private `france-tnt-m6-eac3-zenith.ts`: PID 0x8D has 0 PES) `TracksResolved` never fires, and nothing was announced at end of input: no `NewProgram`, no tracks, and every probing/parked track's backlog plus each live track's held-back final access unit were lost (present since at least multimux 0.12.0, which has the same no-op). `finish()` now flushes the demux and translates the events it emits, so the programme is announced and per-track samples equal the raw demux output after its own `finish()`. A second `finish()` queues nothing.
- The file reader's TS and FLV paths (`demux_streaming_ts`/`demux_streaming_flv`) fed the whole file but never called `finish()`: the last access unit of every track, and any track a silent declared PID kept unresolved, were dropped from the published timeline (and from each loop pass). Both now flush at end of input; the reader's "source's own sample set" test helpers include the flush too.

### Fixed (stream-start data loss in TS ingest)

- The TS ingest session (`ts_udp`/`ts_http`/`srt`) no longer drops the first access units of every track at stream start. `transmux::StreamingTsDemux` replays a track's probe backlog as `Sample` events the moment the track is promoted, which is before `TracksResolved`, the signal the programme is announced on; the `track_program` guard dropped all of them (present since at least multimux 0.12.0 / transmux 0.26.0). Samples of an already-announced track are now held and flushed in arrival order immediately after `NewProgram`, ahead of any later sample (no loss, no duplicate, no reordering; a sample never precedes its programme's announcement). The hold is bounded at 65,536 samples or 64 MiB; on overflow (a head track that never resolves while others flow) the oldest held samples are dropped and counted in the new `multimux_ts_backlog_dropped_total` counter. Samples for a track the demux never announced are still dropped. Pinned by a synthetic stalled-head stream and the real France TNT capture (per-track bytes, timestamps and order equal to the raw demux output) plus unit tests for ordering and both bounds.

### Fixed (adversarial review of the WHIP/WHEP/DASH-pull runtimes, #1267)

- **BREAKING (behaviour):** a WHIP trickle `PATCH` without `If-Match` is now `428 Precondition Required` (RFC 9725 sections 4.3.1/4.3.2: the session supports ICE restarts, so it always issues an `ETag` and entity-tags are mandatory for Trickle ICE); before it was `204`. Clients must send the `ETag` of the `201` (or of the last restart `200`).
- CORS: the session resource (`/whip/session/{id}`, `/whep/session/{id}`) now answers a preflight `OPTIONS` `204` (it was `405`, so a cross-origin browser could never `DELETE` or trickle), and `Access-Control-Expose-Headers` is `Location, ETag` (the `ETag` is not CORS-safelisted, so a browser could not read it).
- An ICE-restart `PATCH` the transport cannot apply (an empty `a=ice-ufrag`/`a=ice-pwd`) is a `400` with the existing ICE session and `ETag` kept (RFC 9725 section 4.3.3), instead of a `200` with new credentials the transport then refused (client and transport diverged). Applies to WHIP and WHEP.
- WHIP/WHEP `POST` whose admit channel is closed (route shutting down) is `503` with the resource unregistered, instead of a `201` + `Location` for a session nothing would ever run.
- DASH pull: a negative `S@r` (run to the Period end) with a non-zero `@presentationTimeOffset` resolved to zero segments because the Period end was not shifted by the offset while `S@t` is on the media timeline (ISO/IEC 23009-1 section 5.3.9.6; DVB-DASH MPDs carry a large PTO). A timeline refresh that restarts LOWER than the previous high-water mark (a new Period, an encoder restart) is re-baselined instead of being filtered to nothing, which stalled the route.
- Known tradeoff (documented, not changed): `WhipClient`/`WhepPlayer` (`webrtc-runtime`) do not send the bearer token to a `Location` on another origin (#1142, origin-scoped credentials: a hostile or compromised endpoint must not be able to redirect the token to a host of its choosing). RFC 9725 section 4.7.1 says the token goes to the session resource; a deployment whose session URLs live on another origin has to host them on the endpoint's origin. An explicit opt-in allow-list is left for a follow-up.

### Changed (BREAKING)
- `output::dash::xs_duration_for_test` (a `#[doc(hidden)]` test seam) is removed; the `xs:duration` spelling is `transmux::dash::xs_duration`, the one shared implementation. For a duration beyond `i64::MAX` seconds (~292 billion years) the manifest value is now the saturated maximum instead of `PT{secs}S` (#1216).

### Fixed (DASH timeline + availabilityStartTime, #1187)

- **BREAKING (behaviour):** the DASH/LL-DASH output's `MPD@availabilityStartTime` is the program's presentation origin (the instant its `Trunk` was minted, new `RouteHandle::presentation_origin(program)`), no longer the route's construction time. The route is built before ingest connects and does not move when a reconnect mints a fresh `Trunk` that restarts at segment 1, so the old value broke `AST + (N - startNumber) * duration` (ISO/IEC 23009-1 §5.3.1.2, §5.3.9.5.3). Before a program is published the MPD is not served (503) instead of carrying a made-up AST. `render_mpd_at`/`render_ll_dash_mpd_at` take the origin explicitly.
- DASH pull: a live `SegmentTimeline` (`$Time$`) MPD refresh is extended by **time** (`S@t` is absolute; the window slides and the enumerated numbers restart), not by `$Number$`; before, a refreshed `$Time$` MPD with a constant `@startNumber` never added another segment and the route stalled. A negative `S@r` is resolved to the next `@t`/Period end (via `transmux::SegmentTimeline::resolve`) instead of one segment. Tests use real DASH-IF livesim2 MPDs (`fixtures/dash/livesim2/`, BSD-3-Clause).

### Security (secrets and identity handling, #1142)

- **BREAKING:** `Config::allow_open_ingest` (default `false`). `Config::validate` now refuses an ingest listener that admits a publisher with no authentication (an RTMP route without `stream_key`, a WHIP route, a listener-mode SRT route) on a non-loopback address unless the config opts in with `"allow_open_ingest": true`. Loopback listeners, RTMP routes with a `stream_key` and caller-mode SRT are unaffected. `Config` struct literals must add the field (or use `..Default::default()`).
- **BREAKING (behaviour):** HLS/DASH/Smooth pull and TS-over-HTTP credentials are bound to the origin (scheme, host, port) of the configured source URL. A request to any other origin (an absolute playlist/manifest URL on another host, a redirect target) is sent without `Authorization`, and a Digest challenge from a redirect target is not answered.
- ICE `ufrag`/`pwd`, WHIP/WHEP session resource ids, `ETag` tokens and RTP SSRCs are drawn from the OS CSPRNG (`getrandom`) instead of `RandomState` hashing.
- `Debug` of `RtmpTransportConfig` (stream key), `RtspTransportConfig` (credentials) and the internal ICE restart/fragment types no longer prints the secret. New `tests/secret_debug_guard.rs` and `tests/secret_hygiene.rs`.

### Changed

- **BREAKING (#1188):** follows `media_plane::ids::{SegmentSeq, PartIndex}`: `DashWindowSegment::segment_seq` is a `SegmentSeq`, and the DVR archive reader/recorder (`archive_seq_floor`, `needs_poll`) and catch-up internals are typed. `latest_progress` no longer overflows (`last_closed + 1` panicked in debug at `u32::MAX`; now `saturating_next`). The on-disk DVR index (`IndexEntry::seq`) stays a plain `u32`, its JSON format unchanged.

- **BREAKING (#1159):** follows `transmux::TrackId` (`route_channel` returns `Option<TrackId>`, `TrackInit::track_id`, the per-source track maps) and `hls_runtime::server::Generation`; `TsProgramTracker` keys programs by `ProgramNumber`.
### Changed (BREAKING)
- **WHIP/WHEP session resources are real.** The `201 Created` `Location` is now a per-session resource, `/whip/session/<id>` / `/whep/session/<id>` (a 32-character unguessable id, RFC 9725 section 8), instead of the constant `/whip/session` / `/whep/session`; the id-less paths no longer exist (`404`). `DELETE` on the resource ends the session (`200`, RFC 9725 section 4.2 / draft-ietf-wish-whep section 5): the media task drops the transport (WHIP also releases the published program), the `Trunk` cursor (WHEP) and the capacity slot, and a repeated `DELETE` (or one for a session that already ended by idle reap / error) is `404`. `PATCH` carries Trickle ICE (RFC 9725 section 4.3): `application/trickle-ice-sdpfrag` with an optional `If-Match` adds the fragment's candidates to the live transport (`204`); a wrong `Content-Type` is `415`, an `If-Match` naming another entity-tag `412`, a fragment for another ICE generation / with nothing to add / unparsable `400`, an unknown resource `404`,. `If-Match: *` is an **ICE restart** (RFC 9725 section 4.3.2): the PATCH carries the client's new `ice-ufrag`/`ice-pwd` (and candidates); the server restarts ICE in place under new credentials of its own (DTLS/SRTP untouched, media keeps flowing), and answers `200` with a new `ETag` and an `application/trickle-ice-sdpfrag` body holding its new credentials and candidates. A restart fragment that keeps the current ufrag or lacks a pwd is `400`; after a restart the old `ETag` is stale (`412`). Previously both methods answered `405` (#1149). Any client that hard-coded `/whip/session` instead of following `Location` must follow the header. The WHEP `201` now also carries the `ETag` the state machine owns (as WHIP's always did).

### Fixed
- Push (RTMP/SRT/RTSP) no longer starts a (re)connected stream mid-GOP (audit r07-W17, #1083): `PushTransportEgress` drops every sample until the first video sync sample after the connect (no gating when the selection has no video track).
- WHIP: an overdue transport (ICE/DTLS) timer could be postponed indefinitely by a datagram flood with sub-millisecond gaps, because the floor was re-measured from "now" on every datagram. The per-session last fire is now carried across reads and an already-overdue deadline is serviced before the next datagram is read (at most one datagram is handled per loop turn). Pinned by a paused-clock test with a 2 kHz flood (#1150).

### Added
- `whip_session_resource` / `whep_session_resource` integration tests (real HTTP against the real routes, including a real ICE + DTLS loopback peer for WHIP), and `#[doc(hidden)]` test seams for them.

### Fixed
- An RTSP interleaved frame whose RTP payload does not parse no longer ends the ingest session (audit T16, #1144): it is skipped, logged and counted (`RtspIngestSession::malformed_media_frames`), and the frames after it are still depayloaded. Events decoded before a terminal RTSP protocol error are now handled before the error is raised (rtsp-runtime `HandleOutcome`).

### Changed
- Adapted to rtsp-runtime's breaking `ClientSession::handle_data` return type (`HandleOutcome`); caret epoch of `rtsp-runtime` moves 0.7 -> 0.8.

## [0.12.0] - 2026-10-13
### Fixed
- SRT and RTSP push now deliver one continuous MPEG-2 TS (#1024, audit r07-C1). The default `PushTransport::encode_media` ran a fresh one-shot `TsMux::package` per sample, so the receiver saw PAT/PMT before every frame, continuity counters restarting at 0 and the same PTS/PCR on every frame. `SrtTransport`/`RtspTransport` now own a per-connection `transmux::StreamingTsMux` (new hook `PushTransport::ts_mux`, default `None` = the old stateless path, so out-of-tree transports are unaffected): continuity counters, PCR and one shared DTS/PTS origin continue across samples, and PAT/PMT repeat on a media-time interval. `PushTransportEgress` also hands the muxer the full carried track set with every sample (a one-track `Media` per sample mapped every track onto the first ES PID and flipped the PMT).
- `SrtTransport::send` splits a muxed frame into 1316-byte (7 x 188) SRT messages. SRT delivers one message per UDP datagram and the receiver drops and counts anything over its MTU-sized cap, so every frame over ~1.3 kB (all keyframes) was silently lost.
- **Behaviour change:** the DASH and LL-DASH MPDs now keep `SegmentTemplate@startNumber` fixed at the first segment number (`1`, the number a `Trunk` gives its first segment) (and `@duration` at the nominal target) instead of sliding it to the window's oldest segment (#1058, audit r07-C9). With `availabilityStartTime` fixed, a sliding `startNumber` made players derive a live edge of segments that were never published (404, stalled playback) once the window slid (ISO/IEC 23009-1 section 5.3.9.5.3). Segment URLs are unchanged (`seg-1-<N>.m4s`); the DVR depth is still bounded by `timeShiftBufferDepth`. `availabilityStartTime` remains the route's creation time, so number-derived availability is exact only to the extent segments close at their nominal duration. Smooth already emitted absolute `c@t`.

### Added
- `dash_sliding_window` and `push_ts_stream` integration tests: the sliding window is run past several slides with every derivable segment URL requested and the MPD validated with `media-doctor`; the SRT push is loopback-captured and checked for continuity, PSI cadence, source-matching DTS and TR 101 290 (`dvb-conformance`).

## [0.11.1] - 2026-10-11
### Fixed
- Admin runtime install no longer uses `expect` on internal state: rollback ownership moved to a `RollbackGuard`, so the invalid state is unrepresentable. No public API change.
- WHIP media transport mutex is `parking_lot` (no poison panics); `take_transport` returns `Option` and a missing transport skips that session with an error log.

## [0.11.0] - 2026-10-05

### Security
Fixes security issues in route/output auth, push outputs, RTP input and WHIP/WHEP ingest (the WHIP/WHEP
ones via webrtc-runtime 0.2.0). No public advisory is published.

### Changed (breaking)
- Requires `hls-runtime` 0.7 (was 0.6), `broadcast-auth` 0.4 (was 0.3; needs
  `Verifier::challenge_for`), `rtsp-runtime` 0.7 (was 0.6) and, with the `whip`/`whep` features,
  `webrtc-runtime` 0.2 (was 0.1).

- **`axum` 0.8, `tower-http` 0.7, `reqwest` 0.13.** The path-parameter syntax
  moves to `{param}`/`{*rest}` (matchit 0.8); `hls-runtime`'s `reqwest::Error`
  epoch bumps with it.
- **Every HTTP listener is served through a hyper-util `http1` server**
  (`origin::serve_hyper_util_with_*`) instead of `axum::serve`: a **header-read
  timeout** (10 s), a **connection cap** (1024) enforced at `accept`, and a
  **graceful shutdown drain** (up to 30 s) — with **no total per-connection
  deadline** (a hard cap would truncate long-lived LL-HLS/DVR/TS responses).
  The listeners are plain HTTP/1: h2c prior-knowledge is no longer served,
  and `h2` is no longer served. Finished connection tasks are
  reaped continuously, so a long-running listener does not accumulate one
  finished entry per connection ever accepted.
- **WHIP and WHEP are served from axum `Router`s.** `POST` is answered only on
  the `/whip` and `/whep` paths (main accepted any path); `PATCH`/`DELETE` on
  the `/whip/session`/`/whep/session` resources now answer `405` + `Allow`
  (main answered `405` too — there is no trickle-ICE/teardown this cut, and no
  success-without-effect stubs). Chunked request bodies are accepted; the
  hand-rolled `webrtc_http` reader is deleted. The WHIP/WHEP responses now
  carry `Date`/`ETag`, and a `text/plain` `Content-Type` on `413`; the WHEP
  `401` now carries the CORS headers (main hand-built a bare `401`). The WHIP
  `413` carries the CORS headers but the WHEP `413` does not (a layer-order
  asymmetry, not a behaviour goal).
- **The WHIP/WHEP SDP answers are built through `sdp-types` `Session::write`**
  (not hand-formatted): offer *parsing* and answer *writing* both go through
  sdp-types 0.2, ICE credentials read media-level-first, and candidate lines
  come from `MediaTransport::local_candidates()`. Intended wire differences:
  - main hard-coded the origin/connection lines to the loopback address
    (`o=- 0 0 IN IP4 127.0.0.1` / `c=IN IP4 127.0.0.1`) regardless of the bound
    local address, while `Session::write` now writes the actual local IP (e.g. a
    non-loopback listener answers `o=- 0 0 IN IP4 192.0.2.7` / `c=IN IP4
    192.0.2.7`).
  - **WHIP `m=` fmt list** now lists only the chosen payload type (RFC 3264
    §6.1): an offer `m=video 9 UDP/TLS/RTP/SAVPF 96 97 98` was answered
    `m=video 9 UDP/TLS/RTP/SAVPF 96 97 98` on main (the whole offered list
    echoed), and is answered `m=video 9 UDP/TLS/RTP/SAVPF 96` now. WHEP already
    listed only the selected PT on main, so its answer is byte-identical.
  - **WHIP offer candidates are read from the media section only** (main
    scanned every line for `a=candidate:`), so a session-level candidate line
    is no longer picked up.
  The answer ordering is pinned by `tests/golden/whip_answer.golden` /
  `whep_answer.golden`.
- **The origin's concurrency budgets are tower layers** whose shared pools are
  owned by the layer (`BudgetLimitLayer`), with `503` + `Retry-After` shed
  after a queue timeout; the permit is pinned to the response body. The admin
  media router is an `ArcSwap`.
- **WHIP/WHEP use a single shared request-concurrency pool per listener**
  (`GlobalConcurrencyLimitLayer`), not one per route/method.
- **WHIP/WHEP signalling adds `Access-Control-Expose-Headers: Location`** back
  onto every response (main had it on the 201 so a cross-origin browser can
  read `Location`); the axum move initially dropped it.
- **WHIP/WHEP/RTMP accept pumps are defect-fixed:** timers fire off
  `MediaTransport::poll_timeout` (never reaped by the timer arm, never re-arming
  the idle read timeout), accepts are admitted without a 20 ms sleep-poll, and
  the pumps are tracked/cancel-aware (a blocked accept is cancelled and the
  port released). The WebRTC session tasks now OWN their `MediaTransport`
  outright (no lock held across `send_to().await`). A stuck transport deadline
  is floored to a 1 ms minimum interval (so it cannot spin a core), and a
  fatal ICE/DTLS [`MediaEvent::TimerError`] ends the session.

- **The Smooth client Manifest changed shape** (#1083): HEVC tracks are no
  longer advertised (Smooth cannot serve them — they 404'd); each
  `StreamIndex` now carries its **own** `c` timeline in absolute 10 MHz ticks
  derived from that track's samples (so audio reflects AAC's real frame timing
  and a chunk's `t`/`d` is stable as the window slides), replacing the shared
  muxed segment duration; `QualityLevel@Bitrate` is now a real bitrate (was the
  quality ordinal), and a fragment URL's `QualityLevels(N)` carries that
  bitrate; `mfhd.sequence_number` is the segment sequence number (was the
  constant track ordinal). A client that keyed on the old values must be
  updated.
- **An SRT push URL is now validated at config time** (#1083): a missing host,
  an unsupported `mode` (only `caller`), a `passphrase` (SRT encryption is not
  implemented), an out-of-range `latency`, or an unbracketed IPv6 authority is
  a config error (surfaced on admin add/reload too).
- **A live DASH `$Number$` route now starts at the live edge** (#1083),
  derived from `availabilityStartTime`, `Period@start`, `presentationTimeOffset`
  and a documented 3-segment suggested-presentation-delay, computed in the
  template's tick domain — not at `@startNumber`. A dynamic `$Time$` MPD plans
  only its last few `SegmentTimeline` entries.
- **Config validation now rejects values it previously accepted** (#1083):
  a `ReconnectPolicy` with a zero backoff, an `initial_backoff_ms` greater
  than `max_backoff_ms`, or a backoff above 24 h; and an
  `ingest_connect_timeout_secs`/`ingest_read_timeout_secs` that is not a
  finite number in `(0, 86_400]` (so a non-finite or overflowing value such
  as `1e20` is now a config error, not a startup panic). A config that
  validated before this change still does unless it used one of those
  degenerate values.
- **WHIP/WHEP and the origin's CORS responses changed** (#1083): WHIP/WHEP
  now answer a preflight with `Access-Control-Allow-Methods: POST, PATCH,
  DELETE, OPTIONS` and `Access-Control-Allow-Headers: Authorization,
  Content-Type, If-Match`; the origin adds `Access-Control-Expose-Headers`
  (`Content-Length, Content-Range, Date, ETag`), `Vary: Origin` (appended),
  and `GET, HEAD, OPTIONS`.
- **Pull sources bound their responses** (#1083): a `$Number$` plan is capped
  at `dash_pull::MAX_PLAN_ENTRIES`, and every pull-source HTTP client follows
  at most 3 redirects and refuses an `https`→`http` downgrade. An origin
  that relied on following more redirects, or on a downgrade, is affected.
- `push::RtmpTransportConfig` gained a `connect_timeout: Option<Duration>`
  field (#1083) — `None` uses the new `RTMP_CONNECT_TIMEOUT` (15 s). A
  struct literal outside this crate must add it (`..Default::default()`).
- `RouteHandle::add_segment` returns `Result<(), AddSegmentError>` instead of
  logging and dropping a segment it could not publish (#1082).
- `source::advance_route` is now `async` (#1083): its DVR-drain step writes
  segment bytes to disk, so it is dispatched to the blocking pool rather than
  run inline on the calling runtime worker.
- **Newly rejected configuration** (#1083): a route name that is not a single
  safe path segment (`[A-Za-z0-9._-]`, not `.`/`..`, at most
  `MAX_ROUTE_NAME_LEN` = 255 bytes), a duplicate name differing only in case
  (they share one `archive_root/<name>` directory on a case-insensitive
  filesystem), and two outputs mounting the same manifest path (which panics
  the axum router build). Multiple push/`custom`/`whep` outputs on one route
  — which mount no HTTP path — remain valid; the previous
  `mem::discriminant`-based check wrongly rejected them.
- `ProgramSegmenter` is now `pub` (#1083) so an embedder or test can drive the
  exact production segmenting path (`try_new` → push → `pump` → `flush`).
- **Two public structs gained fields** (#1083), so a struct literal or
  exhaustive pattern outside this crate must be updated:
  `origin::HttpLimits` gained `queue_timeout: Duration`, and
  `config::Config` gained `concurrency_queue_timeout_secs: f64` (its serde
  default is the 5 s `DEFAULT_QUEUE_TIMEOUT`). `HttpLimits::from(&Config)` now
  clamps an unvalidated (NaN/negative/overflowing) timeout to the default
  rather than panicking in `Duration::from_secs_f64`.
- `catchup::read_archived_bytes` now returns `Result<Bytes,
  ReadArchivedError>` instead of `Result<Bytes, String>` (crate-private), and
  `catchup::read_period_segments` returns `Arc<Vec<ArchivedSegment>>` — both
  to distinguish an evicted period (a `404` to a racing catch-up request)
  from a corrupt archive (a `500`).
- **`IndexEntry::seq` in the DVR archive, and the numbers `catchup/seg-{n}`
  uses, are now the route's playlist numbers** (Trunk number + media-sequence
  offset) instead of the bare `Trunk` number (#1083). They are equal until the
  route's source reconnects or the process restarts. A pre-existing archive
  written by an older version keeps its own numbers; a restarted process
  numbers above the highest it finds.
- `DvrRecorder` never appends into a period file an earlier recorder wrote: a
  recorder built over an existing archive starts a new period after the
  highest on disk (#1083).
- **Restarts rename.** The origin's playlist names every init, segment and
  part with the origin's instance token (`seg-{t}-{instance}-{msn}.*`, see the
  Cache-Control entry and `hls-runtime`); the bare `init-{t}.mp4` and the
  token-less `seg-{t}-{msn}`/`part-…` still resolve, but are no longer served
  `immutable`. A route restart renames everything and, without DVR, renumbers
  from 1 (media sequence continuity across a *process* restart needs the DVR
  archive's floor); within a process a reconnect continues the numbers and
  skips the old origin's open segment's (#1030/#1083).
- `OutputKind`'s `Debug` output redacts push URLs and `Custom` params (it was
  derived) (#1083).

### Fixed
- WHIP input and WHEP output pass the offer's `a=fingerprint` to the media transport, so the
  DTLS peer is authenticated (webrtc-runtime 0.2.0); an offer without a fingerprint is rejected.
- Push outputs await the trunk listener instead of blocking a runtime worker, and back off when
  every listener slot is taken.
- An RTP/UDP route drops a malformed packet instead of failing, and a failed session now ends
  the route so the supervisor reconnects it.
- WHEP applies the configured output auth, ends sessions after 30 s without inbound traffic, and
  WHIP/WHEP cap HTTP header and body size and time out slow requests; WHIP checks capacity before
  allocating a session.
- The WHIP/WHEP session-capacity slot is released on every failure path after it is reserved;
  both accept loops cap concurrent connections; chunked transfer-encoding is refused (411) and an
  unparseable `Content-Length` is a 400; the WHEP silence timer resets only on RTP, RTCP or a
  completed DTLS handshake.
- A WHEP viewer's session no longer ends after 30 seconds. The silence timer counted only
  RTCP that `rtcp-packet` could decode, but a browser viewer sends RFC 4585 feedback (PLI,
  NACK, REMB), which it cannot. Any SRTCP packet that authenticates now counts (needs
  `webrtc-runtime`'s new `MediaEvent::RtcpUnsupported`). A datagram that fails authentication
  still does not.
- A route now rejects a second, concurrent RTMP/WHIP publisher instead of letting it silently
  take over (or freeze, once the first disconnects) the program the route is already receiving
  from. The rejected connection's own session is reaped normally by its listener's usual
  timeout/error handling; once the active publisher's session ends, the route accepts a new one
  for that program again (a legitimate reconnect, or a backup encoder taking over).
- Output-auth and admin-auth Digest challenges now use `broadcast_auth::Verifier::challenge_for`
  instead of `challenge`, so a request that correctly answers an expired nonce gets a fresh
  challenge carrying `stale=true` (RFC 7616 §3.3) rather than being silently re-prompted for
  credentials.
- Config docs for `InputSpec::Rtmp`/`Whip`/`Srt` now say plainly when an ingest listener runs
  with no authentication at all, and a startup log line warns for each such route.

- **Slow-loris header reads are dropped** at the header-read timeout and every
  listener still serves the next request.
- **WHIP/WHEP protocol timers fire while a session is idle** (defect 1): the
  transport deadline drives `handle_timeout` without reaping the session.
- **Accepts are admitted under steady reads** (defect 2): the WHIP/RTMP accept
  pumps drain on a wake and every loop iteration, never a starved sleep-poll.
- **The WHIP/WHEP/RTMP accept pumps are tracked and cancel-aware** (defect 3):
  a blocked accept is cancelled and the bound port released.
- **ICE credentials resolve media-level-first** so a stale session-level pair
  no longer wins over a media section's own pair.
- **A non-finite `target_duration_secs` no longer panics the route.**
  `Config::validate` accepted `NaN` and `+inf` (it only checked `<= 0.0`), and
  `ProgramServing::new` then `expect`ed `HlsOriginBuilder::build` — which
  rejects a non-finite target — so publishing the first program aborted the
  ingest task. `validate` now requires a finite positive value, and
  `RouteHandle::publish_program` logs and declines (releasing the publish slot)
  instead of panicking if the origin cannot be built.
- **`master.m3u8` carries the measured peak `BANDWIDTH` and `CODECS`** instead
  of a fixed 5 Mb/s with no `CODECS`, via
  `hls_runtime::server::HlsOrigin::master_playlist`. `CODECS` comes from the
  init segment for fMP4 routes and from the TS demux's track specs (synced
  with the DASH specs) for TS-HLS routes (#1089).
- **A reconnect continues the HLS Media Sequence Number.** `publish_program`
  binding a fresh `Trunk` (which numbers segments from 1 again) over an
  already-served program now builds the replacement `HlsOrigin` with
  `media_sequence_offset` set from the previous origin's
  `next_media_sequence()`, so `EXT-X-MEDIA-SEQUENCE` never decreases (#1089).
- **An unvalidated in-process `Config` no longer panics on an extreme
  ingest timeout** (#1083). `IngestTimeouts::from` used
  `Duration::from_secs_f64`, which panics on a non-finite or overflowing
  value; it now falls back to the default (matching `HttpLimits::from`), so an
  embedder or the runtime admin API presenting `NaN`/`1e20` fails soft instead
  of aborting the process. (Config *validation* of these fields is a
  behaviour change — see "Changed (breaking)".)
- **CORS preflight now allows `Authorization`** (#1083). The origin sent
  `Access-Control-Allow-Headers: *`, but the Fetch spec's `*` wildcard never
  covers `Authorization` — so a browser player sending Basic or Bearer output
  auth cross-origin failed the preflight. The header is now an explicit list
  (`Authorization, Range, Content-Type`).
- **Push transports bound their connect/handshake, and the SRT URL's query
  string is no longer mistaken for the address** (#1083). The RTMP push's
  `TcpStream::connect` plus C0/C1/C2 handshake and `connect`/`publish` command
  exchange had no timeout, so a server that accepted the TCP connection but
  never finished the handshake wedged the push forever (`drive_push` only
  checks its cancel flag between iterations) — the whole exchange is now
  bounded (`RTMP_CONNECT_TIMEOUT`, exposed as
  `RtmpTransportConfig::connect_timeout`). The SRT push stripped only the
  `srt://` scheme, passing a URL's `?streamid=…&latency=…` through as part of
  the dial address; the address is now `host:port` alone, and `streamid`/
  `latency` are applied to the handshake configuration.
- **Pull sources cap a response body before buffering it** (#1083). Every
  DASH/HLS/Smooth fetch read its whole body into memory, so a misconfigured
  or hostile origin answering with a multi-gigabyte segment within the read
  timeout could OOM the process. Bodies are now bounded
  (`source::MAX_HTTP_BODY_BYTES`, 64 MiB) both from a declared
  `Content-Length` and from the streamed byte count, so a chunked response
  with no length (or a lying one) is bounded too.
  A hostile MPD's `$Number$` plan is also capped
  (`dash_pull::MAX_PLAN_ENTRIES`), and every pull-source HTTP client now uses
  a redirect policy (`source::redirect_policy`) limited to 3 hops that refuses
  an `https`→`http` downgrade.
- **The Smooth-pull "encrypted" check no longer false-positives on clear
  content** (#1083). It byte-scanned the *entire* fragment — including `mdat`
  payload — for `senc`/`saiz`/`saio`, so a random four-byte run in clear
  coded media tore the route down with a false `Encrypted` (roughly once
  every 45 minutes per stream at 2 s fragments). It now walks the box tree
  and inspects only the `moof` box's `traf` children, where
  `senc`/`saiz`/`saio` (and the PIFF sample-encryption `uuid` box) can
  legitimately appear (ISO/IEC 14496-12:2015 §8.8.7/§8.8.8).
- **Live pull sources no longer stall silently** (#1083). Four liveness
  defects in the DASH/HLS/Smooth pull sources, each fixed:
  - a **live `$Number$` DASH MPD produced nothing**: its plan was sized from
    `mediaPresentationDuration`, which a live MPD does not carry, so the plan
    was empty forever and the route went Live but emitted no samples — a
    dynamic MPD with no known total now enumerates a bounded look-ahead
    window that the refresh loop extends as the live edge advances;
  - a **tolerated `404` stalled the route forever** (DASH **and** Smooth):
    the segment/fragment was retried without a bound, so the Representation
    stayed in flight and the MPD/manifest was never refreshed (an encoder
    restart that resets numbering froze the route) — the retry is now bounded
    in both sources, after which the entry is abandoned (counted in
    `multimux_pull_fragment_abandoned_total`) and the manifest refreshed;
  - a **Smooth manifest refresh matched streams by `Type` alone**: with two
    audio `StreamIndex`es the second adopted the first's URL template and
    timeline, so it fetched the wrong fragments under a non-matching track id
    — streams are now matched by their full identity (`Type` + `Name` + `Url`
    template, MS-SSTR §2.2.3);
  - **one failed HLS resource fetch ended the session**: a single `404` from
    an eviction race (or one dropped connection) tore down and reconnected
    the whole route, disrupting every viewer — a resource fetch is now
    retried (bounded) before the session is failed; a failed playlist fetch
    remains terminal.
- **Smooth Streaming fragments are per-track, and no codec is advertised
  under a fabricated FourCC** (#1083). MS-SSTR §2.2.4 defines a fragment
  response as **one track's** samples (`moof`+`tfxd`+`mdat`), and each
  `StreamIndex` addresses its own track via
  `Fragments({type}={start time})` — but the fragment handler ignored the
  requested `TYPE` and returned the same muxed program segment for every
  StreamIndex, so an audio request was answered with the video (or muxed)
  fragment. The muxed segment is now demuxed and re-packaged into the
  requested StreamIndex's own track (via the crate's own `Fmp4Demux` +
  `SmoothPackager`) before it is served. Separately, a track whose codec
  Smooth cannot describe was advertised as `FourCC="H264"` with an empty
  `CodecPrivateData`, telling a client to initialise an H.264 decoder it
  could never use; such a track is now omitted from the manifest (a request
  for it 404s) and logged, never silently mislabelled.
- **A catch-up playlist that can lose leading segments no longer claims
  `EXT-X-PLAYLIST-TYPE`** (#1083). `GET /catchup.m3u8` rendered
  `PLAYLIST-TYPE:EVENT` unconditionally, but a `window_secs` bound
  (`apply_window`) or DVR retention (which evicts whole leading periods)
  both remove segments — RFC 8216 §6.2.2 forbids the EXT-X-PLAYLIST-TYPE tag
  on a Live Playlist because neither value lets Media Segments be removed,
  and §6.2.1 forbids an `EVENT`
  playlist from changing or deleting any part. The tag is now omitted
  whenever either is active (retention is required by `DvrConfig::validate`,
  so in practice the live catch-up playlist never claims `EVENT`), and kept
  for the still-growing single-period `/vod/p{N}.m3u8`, whose own segment
  list only ever grows. An empty rendered playlist also declares
  `#EXT-X-MEDIA-SEQUENCE:0` now (RFC 8216 §4.3.3.2) instead of reusing the
  unrelated `#EXT-X-TARGETDURATION` floor.
- **A `ts_hls` route's `.ts` segments are served as `video/mp2t`, not
  `video/mp4`** (#1083). The shared resource route hard-coded `video/mp4`
  for every body, so a classic TS-HLS segment (a `seg-{track}-{seq}.ts`
  URI) was advertised with the wrong content type — Apple's
  `mediastreamvalidator` flags this and a strict player rejects it. The
  content type is now chosen from the route's container (`video/mp2t` for
  `Container::MpegTs`, `video/mp4` for fMP4/CMAF).
- WHIP ingest keeps an inbound RTP header extension (RFC 3550 §5.3.1, e.g. RFC 8285 `mid`/`rid`/CVO) when it rebuilds the wire packet for the depacketiser, now that `webrtc-runtime` reports it (#1090).
- The RTSP push transport (#1025) now targets the configured push URL instead of a hard-coded
  `rtsp://localhost/push`, checks every response status, writes the `AuthRetry` bytes rtsp-runtime
  computes on a 401 (previously dropped, so an authenticated push always failed even after
  rtsp-runtime's own retry-body fix), sends interleaved data as RTP (RFC 2250 §2, MP2T/90000)
  instead of raw unframed TS bytes, and advertises a spec-valid SDP (session-level `c=` line,
  matching `a=control`) for the single SETUP/interleaved channel it actually uses.
- `ProgramSegmenter` no longer calls the blocking `SegmentWriter::publish_segment`
  from `pump`/`flush`, which run synchronously on whatever thread the owning
  async ingest task is scheduled on (a shared tokio worker in production): a
  stalled `ArchiveOverrun::StallIngest` DVR pin could park that worker for
  seconds, starving every other task scheduled on it. Now uses the
  non-blocking `SegmentWriter::try_publish_segment`, queuing anything that
  cannot go through yet and retrying it (in order) on every `pump`/`flush`
  call (not only when something new is ready to publish), so a backlog
  keeps draining on an otherwise-idle tick and the tail is not lost at end
  of stream. The pending queue also holds live parts, not just segments, so
  a later segment's parts can never appear before an earlier segment still
  stuck in it (media-plane issue #1082, T7).
- The pending-publish queue above is now bounded: once its oldest entry has
  waited 30 seconds, or 8 SEGMENTS have accumulated behind a stuck one
  (whichever comes first — a hard cap so memory stays bounded even for a
  pin that never advances at all), the blocking `ArchiveOverrun::StallIngest`
  pin is force-expired (`SegmentWriter::expire_stalled_pins`, terminated the
  same way the blocking path's own bound already does) and draining
  retried immediately — a DVR disk error whose pin never advances no
  longer freezes live output past that bound (media-plane issue #1082,
  T6/T7). The cap counts queued segments only, never queued parts — a part
  always rides immediately behind its own segment, so counting parts
  toward the cap made an LL-HLS route (a new part roughly every
  `part_target_ms`, 200ms is a typical target) force-expire a `StallIngest`
  pin in well under 2 real seconds regardless of how briefly the pin was
  actually stuck, nowhere near the 30s deadline.
- `pending_since` (the "how long has the front of the pending-publish queue
  been stuck" clock) now resets whenever the front item actually publishes,
  not only once the whole queue drains empty — previously, a resolved
  stall's timestamp could leak onto a later, different item's brand-new
  stall (still queued behind it), making that item look like it had already
  waited past the 30s deadline the instant it got stuck, and force-expiring
  the pin for a stall that had not actually happened yet.
- `RouteHandle::add_segment` now uses `SegmentWriter::try_publish_segment`
  instead of the blocking `SegmentWriter::publish_segment` — this is a
  test/fallback direct-write path with no retry queue of its own, so a
  segment that cannot go through right now is logged and dropped rather
  than blocking the calling thread (media-plane issue #1082, T7).
- `ProgramSegmenter`'s fMP4 AND classic-TS (`Container::MpegTs`) paths now
  both seed their sequence numbering from `SegmentWriter::next_sequence_number`
  instead of starting at `1`/`0` — `publish_segment` now rejects a
  non-monotonic `sequence_number` (media-plane issue #1082), which a
  `Trunk` that already has segments from an earlier `SegmentWriter`
  (dropped and re-issued), or a TS segmenter rebuilt mid-stream after a
  track-set change (`ProgramSegmenter::apply_track_change`'s
  `Container::MpegTs` rebuild path — previously fMP4-only), would
  otherwise trigger, silently dropping every segment the reseeded/rebuilt
  segmenter cut until its own counter happened to catch back up. Needed a
  new `transmux::ts_hls::StreamingTsHlsSegmenter::with_start_sequence`
  seeded constructor, mirroring `LlHlsSegmenter::with_part_target_at`.
- `ProgramSegmenter::publish_ready`/`apply_track_change`'s fMP4 rebuild now
  queue a segmenter's ready parts and closed segments interleaved by
  sequence number (segment N's own parts, then its close, then segment
  N+1's parts, …) instead of every ready part followed by every ready
  segment. The old order could let a later segment's opening part reach
  the `Trunk`'s live-part log before an earlier, already-closed segment's
  own `SegmentEntry` — `Trunk::parts_in_segment` (see media-plane's own
  entry below) then lost that earlier segment's still-resident parts
  entirely, silently dropping its `#EXT-X-PART` tags from a served LL-HLS
  playlist.
- A `Stall`-policy `DvrRecorder` whose pin is force-expired by the
  non-blocking safety valve above no longer stops recording for good. The
  force-expiry produces the identical `SegmentCursorItem::Terminated`
  signal an `ArchiveOverrun::Terminate` pin's own intended stop does, and
  the recorder previously treated both the same way (permanently stopping,
  and logging "ArchiveOverrun::Terminate" even for a `Stall`-policy pin —
  the wrong policy name). It now re-arms with a fresh pinning cursor at
  the live edge, counts the segments lost in between as a gap (a new
  `multimux_dvr_pin_rearmed_total` counter, labelled `route`, plus a
  corrected log line naming the real policy), and keeps recording.

- **The runtime admin API could still leak runtimes under a concurrent
  mutation, and never started WHEP outputs** (#1083). `add_route`/`reload`/
  `remove_route` now serialise on an async mutation lock, so two concurrent
  adds/reloads of the same name can no longer overwrite one another (the
  loser's `RouteRuntime` was dropped with no `drain_route`, detaching its
  supervisor task and leaving every listen port bound). A reload's rollback
  now cancels each already-prepared route's push/WHEP tasks before aborting
  the supervisor, not just the supervisor (which left push tasks dialling
  their destinations forever). And `spawn_route` now calls
  `spawn_whep_outputs`, so a `whep` output on a route added through the
  admin API — which is every startup route when the admin API is enabled —
  is actually served instead of silently never started. Plugin (`Custom`)
  input/output factories no longer run while the registry lock is held, so a
  panicking third-party factory can no longer poison the registry into a
  permanent admin lockout.
- **A route name of `..` let the DVR/catch-up archive escape
  `archive_root`** (#1083). A name is both a URL path segment and an on-disk
  directory component, so it is now restricted to `[A-Za-z0-9._-]`, must not
  end in `.` or a space, must not be a Windows reserved device name (`CON`,
  `PRN`, `AUX`, `NUL`, `COM1-9`, `LPT1-9`, with or without an extension), and
  `.`/`..` are rejected; a name containing `*` (which panicked axum's
  nest-wildcard handling at router build) and two outputs mounting one
  manifest path (an axum "overlapping method route" panic at build) are
  rejected as config errors too. `add_route` builds the route before inserting
  it, so a build panic can no longer leave a route in the registry that every
  later rebuild also panics on.
- **`max_concurrent_requests` was per endpoint, not global** (#1083).
  `Router::layer` clones a layer once per route, so the documented
  slow-loris bound was `bound × routes × methods × streams` and sat inside
  the request timeout, leaving queued requests with no timeout at all. It is
  now one server-wide semaphore (`origin::limit::GlobalLimit`), applied inside
  the public `router()` — so a library caller driving `router()` directly
  gets the bound too, not only a `serve*` entry point. Three budgets now:
  the ops endpoints (`/healthz`, `/readyz`, `/metrics`) are *exempt* (a `503`
  there would have an orchestrator restart the process during a load spike);
  LL-HLS blocking reloads (`_HLS_msn`/`_HLS_part`) draw from their own,
  smaller pool so a reload flood starves only other reloads; everything else
  shares the main pool. A request that cannot get a permit within the
  configurable queue timeout is answered `503 Service Unavailable` with
  `Retry-After`, and counted in `multimux_http_shed_total`. The permit is
  held until the inner service — which in this origin collects the whole
  response body — resolves, so it bounds the entire response, not just
  header time.
- **Every lock this crate holds now recovers from poisoning instead of
  cascading** (#1083) — *except* the DVR recorder's, which **fails closed**:
  `DvrRecorder` holds multi-step state (write offset, index, period records,
  byte totals) that a panic mid-append can leave disagreeing, so a poisoned
  recorder is abandoned (recording stops, `multimux_dvr_failed_total`
  increments) rather than recovered into writing an archive whose index does
  not match its data. Every other guard covers state mutated only by
  single, panic-free assignments, so recovery there is sound and a panic
  while one is held (a plugin factory, a segmenter, an allocation failure)
  no longer permanently disables a route, a router rebuild, or the admin
  API.
- **SCTE-35 → DASH `emsg` injection was dead in production** (#1083).
  `Trunk::events_in_segment` resolves against segment boundaries recorded by
  `SegmentWriter::note_segment_start`, which had no production caller — so
  every served segment saw an empty event list. `ProgramSegmenter` now
  reports each segment's start, derived from a real sample's PTS and the
  segment's exact internal-timeline offset (re-anchored on a PTS
  discontinuity), on the trunk's 90 kHz event clock. Id-less SCTE-35 events
  (a `time_signal` has no `splice_event_id`) get unique presentation-time
  ids instead of all colliding on `0` (which DASH clients de-duplicate by
  `(scheme, value, id)`, dropping every one after the first); a declared
  `splice_event_id` is kept verbatim.
- **RTSP's permanent-failure classification was dead, and there was no
  keepalive** (#1083). `run_rtsp` flattened every terminal session state into
  a `Connect` with a `{:?}`-formatted reason, discarding the typed
  `MultimuxError::Auth`/`Protocol` the session actually produced — so the
  supervisor's `is_auth_failure` checks (written for RTSP) never matched and
  a wrong password retried forever. The typed error is now returned as-is. A
  per-DESCRIBE-`404` classification that declared a route permanently failed
  on a single attempt is now bounded like the auth path (5 attempts), since
  relays commonly answer `404` until their publisher is up. A periodic
  `OPTIONS` keepalive keeps a session alive against servers that enforce
  `Session;timeout=N` (Live555-based cameras tore it down every 60 s); its
  interval is clamped to `[KEEPALIVE_MIN, KEEPALIVE_MAX]` so a hostile
  `timeout` value cannot overflow the clock or spam sub-second `OPTIONS`, and
  a non-success reply to the keepalive (many servers answer `405`) no longer
  tears the live session down.
- **DVR durability** (#1083). A partial write (ENOSPC mid-`write_all`) left
  the append-mode period file grown while the cached offset stayed put, making
  every later `IndexEntry.byte_offset` short by that amount and serving
  shifted, corrupt bytes for the rest of the period — the offset is now
  derived from the file's real length, and a failed append truncates any
  partial tail (`set_len`) so the next segment does not sit behind junk. The
  period data is `sync_data`d before its index entry is written, and the
  index write (`File::flush` was a no-op) `sync_all`s the sidecar and its
  directory, so the "flushed synchronously" claim is backed by real
  durability. Byte-based retention now counts the still-open period, and a
  byte-capped route rolls its period once it passes a per-period budget
  (`retention_bytes / retention_periods`) so one file can no longer grow past
  the whole cap; `period_duration_secs: 0` with only count-based retention is
  rejected as unbounded. `rebuild_index` reports a period shorter than the
  init prelude instead of panicking on the slice.
- **W1 (`StallIngest` deadlock) needed no new fix** (#1083): the ingest
  segmenter already publishes non-blockingly
  (`SegmentWriter::try_publish_segment` with a bounded retry queue,
  `ProgramSegmenter::drain_pending`), so the "DVR pin blocks the ingest task,
  which is the only DVR drainer" deadlock is not reachable; and the drain it
  does perform now runs off the runtime worker (the W3 change above). The
  covering test is the pre-existing
  `source::segment::tests::publish_without_blocking_never_blocks_the_calling_thread`
  — this release adds no new W1 test.
- **An RTSP session that completes its handshake and answers keepalives but
  sends no media is now detected as stalled** (#1083). The read timeout was
  measured per `timeout(..)` call, so a keepalive wakeup slightly under the
  read timeout reset it forever and the stall was never reported; the loop
  now tracks the instant of the last received byte and fails once
  `now - last_rx >= read_timeout`, independent of keepalive wakeups.
- **A mid-segment PTS discontinuity no longer retro-stamps the segment being
  filled** (#1083). The new source-clock anchor is recorded as *pending* and
  applied at the next segment boundary, so the in-progress segment keeps the
  anchor its start was actually on.
- **DVR byte-rolling and eviction hardened** (#1083). The roll guard checks
  `!index.is_empty()` (not `write_offset > 0`, which equals the init length
  right after `start_period`, so a single oversized segment rolled an empty
  period). The per-period budget is `retention_bytes / (retention_periods +
  1)`, reserving room for the open period, so a roll no longer immediately
  evicts the whole closed history. Eviction removes the period's index before
  its data file, so no racing catch-up request can see a listed period whose
  file is gone.
- **All three catch-up scan paths share the blocking-pool bound** (#1083):
  `vod_playlist` and `catchup_resource` now take the same scan semaphore
  `catchup_playlist` does, and a cached index hit in
  `read_period_segments` is an `Arc` bump rather than a `Vec` clone.
- **The `emsg` oracle test fails rather than silently skips** (#1083) when
  `mp4dump` is absent, unless `MULTIMUX_ALLOW_ORACLE_SKIP=1` is set.
- **Serving a catch-up playlist no longer blocks a runtime worker** (#1083).
  `scan_archive` read and JSON-parsed every `pN.idx` on each
  `GET catchup.m3u8`, synchronously, on a tokio worker; a handful of
  concurrent unauthenticated requests pinned every worker and stalled ingest
  for every route. The archive scan, the per-period index read, the archived
  byte read, the DVR persist, and the file-input probe/demux all run on the
  blocking pool now, and a parsed period index is cached keyed by the
  sidecar's `(mtime_ns, len, inode)` — a bounded LRU — so a finished period
  is not re-parsed per request. Concurrent archive scans are capped so a
  catch-up flood cannot occupy the blocking pool the DVR persist shares. The
  DVR persist itself is skipped entirely when the trunk has closed no new
  segment since the last poll (the UDP ingest path calls `advance_route` once
  per datagram).

- **A source reconnect no longer orphans push and WHEP egress** (audit
  r07-C4, #1083). Push (SRT/RTMP/RTSP) and WHEP outputs subscribed to the
  route's first `Trunk` once and kept draining it after a redial replaced it
  with a fresh one, so they went silent with no error. Each is now bound by
  `follow_trunk`: cancelled when the route's first program is bound to a
  different `Trunk`, given 5 s to wind down, and started again on the new one.
  The wait for a `Trunk` (`RouteHandle::await_first_trunk`) no longer loses a
  publish that lands between its check and its wait, and "the first program"
  is the lowest-numbered one rather than whichever the map yields (#1083).
- **The DVR archive survives a reconnect or restart** (audit r07-C5, #1083).
  A new recorder started at period 0, appended to the old `p0.<ext>` and
  rewrote `p0.idx` from its own entries alone — orphaning every earlier
  segment, skipping every segment of an fMP4 route (the file was non-empty so
  no init was written), and leaking the old periods past retention. It now
  adopts the periods already on disk (retention covers them), always opens a
  new one, and indexes its first segment `discontinuous`. Segments are indexed
  under the number the route's playlist shows (Trunk number + the origin's
  media-sequence offset), so archive, live tail and by-number fetch agree and a
  reconnect's restarted `Trunk` numbers no longer collide; the live tail the
  catch-up playlist merges is mapped to the same numbers. A process restart
  starts numbering above the highest archived number
  (`RouteHandle::with_archive_floor`) (#1083).
- **RTMP and WHIP ingest accept a publisher that connects after the route has
  been up for the connect timeout** (audit r07-C6, #1083). Every session was
  fed a clock measured from the route's start, so the handshake deadline
  (`now + connect timeout` from that origin) had passed for any later session,
  which was reaped on its first feed. Each session's clock now starts at its
  own admission (#1083).
- **A Data/Subtitle track appearing mid-stream no longer breaks an fMP4
  route** (audit r07-C7, #1083). The track-change rebuild installed a TS
  segmenter as a placeholder (its `expect` panicked the ingest task for an
  empty track set) and left it installed when the fMP4 rebuild failed — the
  route then published MPEG-TS bytes as `seg-*.m4s`. The rebuild now filters
  the fMP4-muxable tracks exactly as the initial build does, builds the
  replacement before touching anything, and on any failure keeps the working
  segmenter (#1083).
- **The metrics middleware no longer buffers response bodies** (audit
  r07-C10, #1083), so an in-progress LL-DASH segment streams while it is
  produced (#721). The byte count is taken from the frames as they pass and
  recorded when the body ends or is dropped; a sized body keeps its
  `Content-Length`. The global concurrency permit is carried into the body, so
  it still bounds the whole response (a stalled streaming response keeps its
  permit) (#1083).
- **`Cache-Control: immutable` only where the name carries the origin's
  instance token** (audit r09-C2, #1030/#1083). `hls-runtime`'s origin puts a
  per-instance token (distinct for every origin built, across reconnects *and*
  process restarts, with or without DVR) in every resource name it serves
  immutably, so a name never maps to other bytes. What multimux sends:

  | resource | success | otherwise |
  |---|---|---|
  | playlists / manifests | `no-cache` | `no-cache` |
  | `init-{t}-{instance}-{gen}.mp4`, `seg-{t}-{instance}-{msn}.*`, `part-{t}-{instance}-{msn}.{i}.*` | `max-age=31536000, immutable` | `no-cache` |
  | token-less `seg-{t}-{msn}.*` / `part-…` (DASH/Smooth templates), `catchup/seg-*` | `max-age=10` | `no-cache` |
  | bare `init-{t}.mp4` (the current init), anything else | `no-cache` | `no-cache` |

  A reconnect to a source with a different SPS/ASC, a restart of a route with
  no DVR (numbering starts again at 1), and the old origin's open segment's
  number no longer put new bytes under a cached `immutable` name; every
  non-success response was `immutable` before and is now `no-cache` (#1083).
- **A mid-stream codec-config change reaches the init segment** (deferred
  item, #1083). The FLV and TS demuxers report a changed `avcC`/ASC/SPS as
  `TrackUpdated`; the TS `ProgramTracker` and the RTMP session ignored it, so
  the init segment kept describing a stream that was no longer being sent. Both
  now announce the updated track set (`TracksChanged`) (#1083).
- **`multimux_route_up` was never `1`, and a deleted route stayed up**
  (audit r07-O5, #1083). `Live` is reached from the ingest facade, which has
  no route name, so only the supervisor wrote the gauge and never wrote `1`;
  `RouteHandle::set_health` now mirrors every state into it. A route removed
  through the admin API (delete, or dropped by a reload) is reported `0`
  after its supervisor has stopped — the metrics facade and exporter have no
  per-series removal, so the series stays at `0` rather than at its last value (#1083).
- **Push destinations never reach a log line, error text or `Debug` output**
  (audit T14, #1142/#1083): a push URL's userinfo and stream key (path/query)
  are replaced by `scheme://host[:port]/<redacted>` in every log line;
  transport errors are scrubbed of every secret derived from the URL before
  logging; `validate_srt_url`'s config error no longer echoes the URL
  (`streamid`/`passphrase`); `RtspTransport`'s and `OutputKind`'s `Debug` print
  the destination only (and `<redacted>` for a `Custom` output's params)
  (#1083).
- The DVR index sidecar is extended in place instead of rewritten and
  fsynced whole per segment (audit r07-O3, #1083): about 25 ms and 680 KB per
  segment, 3.6 GB per 3-hour period at 2 s segments, down to a few hundred
  bytes. A torn tail after a crash is recovered by the catch-up reader
  (every complete entry); the whole-file atomic rewrite remains for a period's
  first entry and after a failed append (#1083).
- A file route's sample ring no longer scales with the file (audit r07-O4,
  #1083): it is a fixed few drains deep, and the paced session hands out at
  most `MAX_SAMPLES_PER_DRAIN` samples per drain, so a stall that makes a long
  stretch due at once cannot overflow the ring (#1083).
- **`catchup.m3u8?window_secs=N` is correct across a reconnect** (audit
  r07-C5, #1083): the window is measured by walking back from the live edge
  summing segment durations, not by `start_pts_ns` arithmetic — that clock
  restarts near 0 with every new `Trunk`, so the old floor selected the whole
  previous run's archive.
- **The catch-up playlist carries a per-run `EXT-X-MAP`** (#1083): each archived
  period file starts with the init of the run that wrote it, served at
  `catchup/init-p{N}.mp4`; the playlist emits that run's map after the
  `EXT-X-DISCONTINUITY` that opens the run (a segment still in the live origin
  names the origin's versioned init). Previously only the bare, current
  `init-1.mp4` was named on the first segment, so older runs decoded with the
  wrong init. Validated with Apple's `mediastreamvalidator` over two real-CMAF
  runs with different inits.
- The DVR's EIT reader drops (and counts, `multimux_dvr_si_errors_total`) a
  section it cannot act on instead of keeping its packet in the carry buffer
  to fail again on every call (#1083).
- Hot-path copies (audit r07-O2, #1083): WHEP builds each RTP packet once
  (header + payload straight into the buffer it patches, not via a temporary
  contiguous `Bytes` and a second copy) and the DVR's EIT reader reuses its
  event and carry buffers across calls. The per-segment/once-at-start sites the
  audit also named (`dash_pull`, `smooth_pull`) copy a URL string or a first
  fragment and are not on a per-packet path; left as they are (#1083).
- The origin's ten near-identical `supervise_driver` wrappers are one
  `spawn_supervised`, and push/WHEP egress share `spawn_following`; the shift
  based `ReconnectPolicy::backoff_for` and the supervisor's `Backoff` are one
  capped-exponential implementation (`Backoff::delay_for_attempt`) (audit
  r07-O1, #1083).
- Catch-up's `EXT-X-MAP` is rendered by `broadcast-hls` instead of formatted
  by hand; a few `as` conversions on disk-derived lengths are checked; the
  catch-up index cache recovers from a poisoned lock; seven string literals
  that had lost their line-continuation (runs of spaces inside the message)
  are repaired (#1083).

### Added
- **DASH SCTE-35 inband event signalling** (issue #969). MPD now declares
  `<InbandEventStream schemeIdUri="urn:scte:scte35:2013:bin">`, and served
  fMP4 segments carry serialized `emsg` boxes (after `styp`, before `moof`)
  for segments with resolved SCTE-35 events in the trunk's event ring.
  Non-segment resources and eventless segments pass through unchanged.

- `RouteHandle::release_program` — gives a program's publish slot back once
  the driver-backed session that owned its `Trunk` is reaped, so a later
  publisher can bind (the counterpart to `publish_program`'s
  second-concurrent-publisher rejection) (#1083).
- `source::release_route` — the session-level wrapper a `Listener`-backed
  `run_*` (or a `Custom` factory driving its own sessions) calls right before
  reaping a driver, releasing every program that session held (#1083).
- `output::whep::run_whep` — binds a WHEP route's listen socket and drives up
  to `WhepRoute::with_max_sessions` viewers concurrently until cancelled;
  spawned once per `OutputKind::Whep` output (#1083).
- `DvrRecorder::needs_poll` — a cheap "could a poll make progress" check so
  the per-datagram `advance_route` path can skip the blocking-pool round trip
  (#1083).
- `source::rtp_udp::RtpUdpIngestSession::depay_dropped` — packets dropped so
  far for failing depayload (#1083).
- `source::rtsp::DEFAULT_KEEPALIVE_INTERVAL` (30 s) — the RTSP `OPTIONS`
  keepalive interval used when a server declares a session timeout and the
  config does not override it (#1083).
- `multimux_pull_stream_refresh_miss_total` Prometheus counter: manifest
  refreshes in which a live stream had no matching `StreamIndex` (#1083).
- `DashIngestSession::with_clock` — inject the wall clock used to place a live
  `$Number$` plan at the live edge (#1083), for a deterministic test.
- `source::redirect_policy`, the SRT push URL's `streamid`/`latency` query
  parsing (internal to the push transport, see the entries above), and
  `MAX_TIMEOUT_SECS` — see the entries above.
- `ReconnectPolicy::validate` — rejects a zero initial/max backoff (#1083),
  called from `Route::validate_standalone`.
- `source::MAX_HTTP_BODY_BYTES` — the response-body cap every pull-source
  fetch now applies (#1083).
- `DvrConfig::retention_active` — whether configured retention can evict
  leading segments (`retention_periods` or `retention_bytes` set), used by
  the catch-up playlist to decide whether it may claim
  `EXT-X-PLAYLIST-TYPE:EVENT` (#1083).
- `multimux_dvr_pin_rearmed_total` Prometheus counter (labels: `route`) —
  see the `DvrRecorder` re-arm fix above.
- `multimux_http_shed_total` Prometheus counter (label: `kind` =
  `ordinary` | `blocking_reload`): requests the global concurrency bound
  answered `503` before they reached any route (#1083).
- `multimux_pull_fragment_abandoned_total` Prometheus counter (label:
  `source`): a live-edge segment/fragment a DASH/Smooth pull abandoned after
  exhausting its bounded tolerated-`404` retries (#1083) — see the pull-source
  fix above.
- `multimux_dvr_failed_total` Prometheus counter (label: `route`): a DVR
  recorder abandoned because its mutex was poisoned (#1083). The poisoned
  DVR recorder is abandoned (recording stops) at whichever entry observes the
  poison first — `poll_dvr`'s production `try_lock` pre-check, or
  `poll_dvr_blocking`.
- `origin::limit`: `GlobalLimit`, `GlobalLimitLayer`, `GlobalLimitService`,
  `DEFAULT_QUEUE_TIMEOUT`, `DEFAULT_BLOCKING_RELOAD_DIVISOR`,
  `RETRY_AFTER_SECS`, `HTTP_SHED_TOTAL` — the server-wide concurrency bound,
  applied inside `origin::router` (#1083).
- `origin::DEFAULT_QUEUE_TIMEOUT` and the `concurrency_queue_timeout_secs`
  config key: how long a request waits for a concurrency permit before it is
  shed with `503 Service Unavailable` + `Retry-After` (RFC 9110 §10.2.3).
  Default 5 s.
- `source::rtsp::{KEEPALIVE_MIN, KEEPALIVE_MAX}`: bounds on the RTSP
  keepalive interval derived from a server's `Session;timeout` (#1083).
- `config::MAX_ROUTE_NAME_LEN`.
- `dvr::validate_route_dir_name` — the defence-in-depth check
  `DvrRecorder::new` applies to a route name before joining it into a path.
- `scte35-splice` as a dev-dependency, for the independent `emsg`
  `message_data` oracle in `tests/emsg_mp4box.rs`.
- `RouteHandle::with_archive_floor`, `RouteHandle::await_trunk_change` and
  `DvrRecorder::with_seq_offset` (see the DVR / egress fixes above) (#1083).
- `multimux_dvr_si_errors_total` counter (label: `route`); `catchup/init-p{N}.mp4`
  route; `source::SessionClocks` (crate-private) (#1083).
- `Backoff::delay_for_attempt` — the stateless form of repeated `next()`
  (#1083).

### Changed (breaking) — W2b-2
- **Every reconnect/retry delay is equal-jittered.** `supervisor::Backoff`,
  `config::ReconnectPolicy::backoff_for`, `ReconnectEngine`, `file_reader`'s
  probe retry and `hls_pull`'s resource retry now share one schedule
  (`reconnect::ReconnectSchedule`). A delay is no longer exactly
  `min * factor^attempt`: the raw capped series is multiplied by
  `uniform[0.5, 1.0)` (**equal jitter**), so the delay is always in
  `[raw/2, raw)` and stays **spread even at the cap** (`[max/2, max)`) — the
  add-only jitter `backon` provides collapses to exactly `max` in steady
  state, which is where a long outage lives. A fleet of inputs pointed at one
  server therefore no longer reconnects in lockstep. Seeds are mixed with a
  per-process counter so schedules created in one clock tick differ.
  `Backoff`'s public shape
  (`new`/`production_default`/`next`/`delay_for_attempt`/`reset`) is unchanged.
  A new public module `reconnect` exposes the schedule.
- **The three pull sources share one fetch scheduler; the `WaitMs` hint is
  now a pacing floor AND a ready fetch is no longer starved.**
  `hls_pull`/`dash_pull`/`smooth_pull` drive a single
  `source::pull::PullScheduler` (in-flight bound, retry queue, session
  `WaitMs` hint, idle park) instead of three hand-rolled `JoinSet` loops.
  The HLS engine's `Action::WaitMs(target_duration/2)` reload hint was a
  *pacing floor on the next playlist fetch* on `main` (RFC 8216 §4.3.3.1):
  the pre-migration loop slept the hint inline before joining, so the next
  playlist GET started one hint after the previous one — but that same inline
  sleep also starved a ready resource fetch (a segment completing 50 ms into
  a 1 s hint waited another 950 ms, defect 5). The scheduler keeps both: the
  hint arms a not-before floor on the *next* paced fetch's dispatch
  (`PullScheduler::push_at`), and the floor is anchored to the **real dispatch
  instant** of the previous playlist fetch (`max(now, floor)`, not the earlier
  instant it was merely pushed), so N reload cycles with hint `h` and a small
  RTT dispatch at exactly `0, h, 2h, 3h, …` — anchoring to the push instant
  instead let a second GET slip through back-to-back, i.e. roughly 2× the
  intended rate. An already-running fetch's result is returned the moment it
  completes. Without the floor a non-LL live source reloads back-to-back at
  RTT rate (hundreds of GETs/s against a local or CDN origin).
  `source::may_spawn_fetch` is removed (the scheduler owns the bound).
- **UDP binds go through `socket2` with configurable socket options.**
  `ts_udp`/`rtp` inputs gain optional `recv_buffer_bytes`, `reuse_address`
  and `multicast_interface` keys (SP1.6); `source::udp::bind_udp` is now
  public and takes a `source::udp::UdpBindOptions`, and a requested
  `SO_RCVBUF` is applied rather than left at the OS default; a default
  (4 MiB) is now requested when none is given, best-effort (the OS may clamp
  it and a failed `set` never fails the bind). A **new `reuse_port` option**
  (Unix only, gated with socket2's own `set_reuse_port` target predicate;
  ignored elsewhere) is available alongside `reuse_address` for the per-OS
  multicast-sharing semantics `source::udp` now documents.
  **Rust-level breaking additions:** `InputSpec::Rtp`/`InputSpec::TsUdp` gain
  a `socket: UdpSocketSpec` field, and `UdpSocketSpec` itself gains
  `reuse_port: bool` — an exhaustive construction or pattern match on any of
  these outside this crate must be updated (the JSON shape is additive via
  serde defaults; only the Rust types changed).
- **Push transport configs gain fields (Rust-level breaking additions).**
  `RtspTransportConfig` gains `timeouts: rtsp_runtime::RtspTimeouts`;
  `RtmpTransportConfig` gains `write_timeout: Option<Duration>`. An
  exhaustive struct construction or pattern match outside this crate must be
  updated (both keep a `Default`).
- **The five one-connection dial sources share one ingest scaffold.** The
  `rtsp`/`rtp`/`ts_udp`/`ts_http`/`srt` drive loops become one
  `source::driver::run_ingest_scaffold` (deadline, cancel, bounded write,
  stall check, `advance_route`, terminal tail) with a small per-source
  `IngestStep` (its read + `feed`). The **RTSP source's outbound write** is
  now bounded by a 10 s timeout (defect 4: it was an unbounded
  `write_all`). A session that goes `HandshakeTimedOut` now ends the route
  promptly instead of reading until the stall. `run_rtsp`/`run_ts_udp`/
  `run_rtp_udp`/`run_ts_http`/`run_srt_caller`/`run_srt_listener_once`/
  `drive_socket` each take a `CancellationToken`.
- **The RTSP push uses rtsp-runtime's `AsyncRtspClient`.** `RtspTransport`
  drives `announce`/`setup`/`record` and sends media with `send_interleaved`
  rather than a hand-rolled `ClientSession` + raw `TcpStream` loop, and the
  ANNOUNCE body is built and rendered with `sdp-types`. **Every awaited IO is
  now bounded**: the OPTIONS/ANNOUNCE/SETUP/RECORD exchanges and each
  interleaved write honour `RtspTransportConfig::timeouts` (new, a
  `rtsp_runtime::RtspTimeouts`), where the old transport's `roundtrip` read
  and its `write_all` had no bound at all (defect 4). The ANNOUNCE SDP bytes
  are unchanged, pinned by `tests/golden/rtsp_announce.sdp`. `close()` now
  sends a bounded best-effort `TEARDOWN` (RFC 2326 §10.10) on a spawned task
  owned by the transport (a second `close()` is a no-op, a superseded handle
  is aborted, and outside a Tokio runtime the TEARDOWN is skipped, never
  panicking), so a server frees the publisher slot immediately rather than at
  its own timeout — best-effort at process shutdown, where a spawned TEARDOWN
  may not run; and a server `454 Session Not Found` surfaces as a distinct
  `RtspPushError::SessionLost` (new variant) rather than a generic protocol
  error, so the push reconnects.
- **The RTMP push uses rtmp-runtime's `AsyncRtmpClient`.** `RtmpTransport`
  drives `connect`/`publish` and sends media with `send_video`/`send_audio`/
  `send_metadata` rather than hand-rolling the C0/C1/C2 handshake and a raw
  `TcpStream` write loop. **Every write is now bounded** by
  `RtmpTransportConfig::write_timeout` (new, `None` = a 10 s default), which
  the old transport's bare `write_all` had no bound on (defect 4). The
  sans-IO `encode_media` path (for `PushTransportEgress`) uses the adapter's
  new `encode_video`/`encode_audio`/`encode_metadata` methods. The `tcUrl`
  bytes are unchanged.
- **Locks use `parking_lot`; `src/lock.rs` is deleted.** Every
  `std::sync::Mutex`/`RwLock` reached through `crate::lock::*` (route,
  admin, smooth, catchup, srt) is now a `parking_lot` lock with infallible
  `.lock()`/`.read()`/`.write()`, so a panicking holder can never poison a
  lock and cascade a permanent panic. The generic poison-recovery wrappers are
  deleted. **The DVR fail-closed safety property is KEPT, not deleted**: a
  panic while persisting a `DvrRecorder`'s multi-step state still stops
  recording for that program (the recorder is dropped), logs, and increments
  `multimux_dvr_failed_total` — now via `catch_unwind` around the persist in
  `poll_dvr_blocking` rather than via poisoning.

### Changed (breaking) — W2b-1
- **A single `CancellationToken` replaces the `watch<bool>` shutdown.** The
  public `watch<bool>` graceful-shutdown signal is removed:
  `origin::supervisor::supervise_driver` now takes
  `cancel: tokio_util::sync::CancellationToken`, and `registry::InputCtx` exposes
  `cancel: CancellationToken` (was `shutdown_rx: watch::Receiver<bool>`). A
  `Custom` input factory watches `ctx.cancel` instead of a `watch` receiver.
  `multimux-cli` needs no change (`serve`/`serve_config_file` already translate
  Ctrl-C/SIGTERM into the token).

### Changed — W2b-1
- **Every URL is built with the `url` crate.** `push::rtsp`'s control URL uses
  `Url::path_segments_mut`, `push::rtmp`'s `tcUrl` comes from
  `rtmp_runtime::target::RtmpTarget` (IPv6 hosts stay bracketed), `push::srt`'s
  authority parse uses `url`/`SocketAddr`, and `config::validate_host_port`
  validates through `url`. The SRT *query* split stays manual (a Haivision
  `streamid=#!::r=…` value contains a `#` a `Url` parser would cut).
- **Dates and durations go through `jiff`.** `availabilityStartTime` (DASH and
  LL-DASH), the DASH `xs:duration` attributes (`@minimumUpdatePeriod`,
  `@timeShiftBufferDepth`), the DVR EIT start time, and the DASH-pull
  `parse_iso8601_utc`/`now_unix_secs` use `jiff` instead of hand-rolled
  `civil_from_days`/manual parsing. The whole-second `availabilityStartTime`
  spelling is unchanged (pinned by the `dash_mpd`/`ll_dash_mpd` goldens).
- **DASH `xs:duration` values >= 60 s now use the balanced spelling.** The
  `@minimumUpdatePeriod`/`@timeShiftBufferDepth` durations are formatted by
  `jiff`'s span printer, which balances up to hours — one spelling rule shared
  with `transmux`'s DASH writer. Sub-60 s values are byte-identical to the old
  `PT{secs}S` spelling, but a `@timeShiftBufferDepth` >= 60 s (e.g. a
  15-segment x 4 s window) now prints `PT1M` where the pre-migration code printed
  `PT60S`, and >= 3600 s prints `PT1H`. Both are valid `xs:duration`. This is a
  deliberate wire change vs `main`, pinned against goldens captured from
  `origin/main`: `dash_mpd_window60.golden` vs `dash_mpd_window60_main.golden`
  (`PT60S` -> `PT1M`) and `dash_mpd_window3600_main.golden`
  (`PT3600S` -> `PT1H`), each asserted to differ by exactly that one token. The
  sub-60 s `dash_mpd.golden`/`ll_dash_mpd.golden` are byte-identical to main.
  A **fractional** target duration also differs from main, which printed the raw
  `f64`: for a 0.1 s target over 3 segments main emitted
  `timeShiftBufferDepth="PT0.30000000000000004S"` while this crate emits the
  rounded `"PT0.3S"` (pinned by `dash_mpd_frac.golden` vs the main-captured
  `dash_mpd_frac_main.golden`).
- **`validate_rtsp_push_url` now also enforces the scheme.** An `rtsp_push`
  output URL must use the `rtsp://` or `rtsps://` scheme; a push URL with any
  other scheme (e.g. `srt://`, `http://`) is rejected at config validation with
  a clear error rather than failing deep in the RTSP transport at connect time.
  This is stricter than main, which accepted any scheme here.
- **The test harness binds `127.0.0.1:0` and passes the live listener.** New
  `serve_with_registry_on`/`serve_with_registry_on_admin`/
  `serve_config_file_with_registry_on_admin` entry points take a pre-bound
  listener, so the reserve-then-rebind loops are gone for the HTTP media/admin
  listeners. `multimux/tests/support/bounded.rs` uses `wait-timeout`
  (`ChildExt::wait_timeout`) instead of a `try_wait` + `thread::sleep` poll.
- A push's connect, its reconnect backoff, and its listen-wait are raced against
  the cancellation token; the no-free-waiter-slot branch parks on
  `media_plane::trunk::Trunk::waiter_slot_freed` instead of a 50 ms sleep-poll
  (which needed the additive `Trunk::waiter_slot_freed`, and `WaiterSlot::drop`
  now notifies it).

### Added — W2b-1
- **New public API from the URL/harness work.** `pub mod redact`;
  `push::{rtmp, rtsp, srt}` are now `pub`; `multimux::redact::{redact_url,
  redact_destination}` are public; `output::whep::WhepRoute::with_listener` and
  `source::ts_udp::TsUdpRoute::with_socket` accept a caller-bound
  listener/socket; and `source::whip::WhipRoute::with_listener`,
  `origin::serve_with_registry_on`/`serve_with_registry_on_admin`/
  `serve_config_file_with_registry_on_admin`, and `origin::PreboundListeners`
  take pre-bound listeners (SP7.1). A `test-seams`-only
  `origin::serve_config_file_with_registry_on_admin_prebound` additionally
  threads `Config::prebound` into a *file-loaded* config, so a route defined only
  in the config file can also consume a caller-bound socket.
- **Test-only WHIP/WHEP entry points moved behind the non-default `test-hooks`
  feature.** No longer part of the default published API (enabling `test-hooks`
  restores them): `output::whep::serve_whep_run_for_test`, `WHEP_TEST_OFFER`,
  `output::whep::{whep_router_for_test, render_whep_answer_for_test,
  serve_whep_for_test, serve_whep_for_test_saturated_accept,
  serve_whep_for_test_with_trunk}`, `source::whip::{serve_for_test,
  serve_for_test_with_read_timeout, serve_for_test_with_read_load,
  serve_for_test_with_read_load_and_timeout,
  serve_for_test_with_read_load_timeout_and_policy, parse_offer_for_test,
  render_answer_for_test, whip_router_for_test}`, and the `Config::prebound`
  caller-bound-socket field. The integration tests that drive them
  (`whip_http`, `whip_ingest`, `whep_egress`, `whip_whep_sdp`, `whip_whep_timers`,
  `whep_sdp_golden`, `whep_http`, `accept_lifecycle`, `limit_budgets`) now
  declare `required-features = ["test-hooks", …]`.
- **A dependency-free `test-seams` feature gates the pre-bound-socket seams.**
  `Config::prebound` and `Config::PreboundBinds` moved out of `test-hooks` (which
  pulls `webrtc-runtime`'s ICE/DTLS-SRTP tree) into a new, dependency-free
  `test-seams` feature; `test-hooks = ["test-seams", …]` implies it. The three
  integration binaries that need *only* a pre-bound socket — `dispatch_ingest`,
  `smooth_oracle`, `ts_hls_oracle` (the TS-UDP route-dispatch end-to-end and the
  Smooth/TS-HLS oracles) — now declare `required-features = ["test-seams"]`, and
  a self dev-dependency (`multimux = { path = ".", features = ["test-seams"] }`)
  enables the feature for every test build, so a plain `cargo test -p multimux`
  compiles and runs them again (previously they were silently skipped unless
  `--all-features` was passed).
  Note the feature-unification hazard: `Config` is a `pub`, exhaustive struct, so
  a downstream that enables `test-seams` anywhere in its graph makes every
  `Config { .. }` literal outside this crate require a trailing
  `..Default::default()`. See the field doc on `Config::prebound`.
  The remaining `#[doc(hidden)] pub` `*_for_test` seams stay on the default
  build because gating them would force `test-hooks` (and its `webrtc-runtime`
  dependency) onto tests that do not otherwise need it:
  `source::dash_pull::parse_iso8601_utc_for_test`,
  `output::dash::{format_iso8601_for_test, xs_duration_for_test}`,
  `push::{rtmp::tc_url_for_test, srt::parse_srt_url_for_test,
  rtsp::control_url_for_test}`.
  `redact::redact_url`/`redact_destination` are NOT test seams — they are the
  crate's real redaction API and stay public.
- `source::file_reader::SpawnedReader` now owns a cancellation token: dropping
  it cancels the reader's task instead of detaching it, and a cancelled run
  resolves to `FileReaderError::Cancelled`.

### Fixed — W2b-1
- **Every dial-source session exit path releases its publisher slot.** The
  ingest scaffold's stall, write-failure, `StepOutcome::Failed`, peer-EOF,
  terminal-health and cancel exits all call `release_route` (M1/I-E), so the
  supervisor's reconnect is never rejected as a second concurrent publisher.
  The bounded-write failure message now describes the per-write bound it
  enforces (M2).
- **A push reconnect no longer ignores shutdown** (defect 5): cancelling during
  the connect or the backoff sleep returns promptly.
- **A cancelled route abandons its in-flight ingest attempt** rather than
  awaiting it to its own end (`supervise_driver` races the attempt against the
  token).
- **A route's WHEP session tasks are owned by the route's `TaskTracker`**
  (defect 3): cancelling the route drains them and releases the listen port.
- **A dropped `SpawnedReader` no longer plays a file forever** — it cancels.
- **Redaction never leaks a URL the parser rejects.** The `url`-rejected
  fallback is masking-only: the whole authority AND the path/query collapse to
  `<redacted>`, so an RTMP stream key or SRT token in the tail cannot reach a
  log line.
- **A hostless RTSP push URL (`rtsp:cam`) is rejected** at config load and at
  connect, instead of silently dialing `127.0.0.1` and then panicking.
- **`xs_duration_secs` rejects NaN/inf/negative/overflow** with an error rather
  than panicking through `Duration::from_secs_f64`.
- **`target_duration_secs` is now capped at 24 h** (`MAX_TARGET_DURATION_SECS`)
  and rejected above it. This is a new rejection of a previously accepted
  config; it is a policy limit on a segment duration, not a `Duration`-overflow
  guard. Exactly 86400.0 is accepted, 86400.1 is rejected. A part/chunk longer
  than one whole segment (`part_target_ms/1000 > target_duration_secs`) is
  rejected too, since the LL-DASH packager refuses that combination.
- **A `TsUdp` route whose pre-bound socket carries a `multicast_group` is
  rejected** rather than silently using the socket without joining the group.
  `TsUdpRoute::with_multicast_group` now carries the group onto a
  `with_socket` route so `bind` can detect the contradiction.
- **`config::validate_host_port` restored to its strict shape.** Adopting `url`
  had silently accepted `host:9000/path`, `user@host:9000`, and
  `host:9000?x`; they are rejected again, and an SRT authority with a userinfo
  prefix is rejected rather than silently dropped.
- **Redaction of a parseable URL now goes through `url`**, so the host is
  lowercased, a trailing `/` added, and percent-encoding normalised — a
  behaviour change from the previous text-only scrub.

### Changed
- Dependency bumps, non-breaking: `md-5` 0.11 and `base64` 0.23 (Digest/Basic auth output unchanged), plus semver-compatible lock updates (`tokio-rustls` 0.26.6, `rustls` 0.23.45).
- `rtc-dtls` is added as a **dev-dependency** (for the WHIP loopback tests that
  pre-generate a client certificate); it was already a transitive dependency via
  `webrtc-runtime/media`, so no new package version enters the lock.
  The `errno`/`quinn-udp`/`winapi-util` `windows-sys` edges stay on `0.52.0`, as on `main`.
  Also a dev-dependency: `webrtc-runtime` with its `test-support` feature (hidden test hooks).
- The Smooth manifest renderer (`output::smooth`) now writes through
  `quick_xml::Writer` (every attribute value escaped by quick-xml) instead of
  string concatenation; the rendered bytes are identical. The Smooth-pull
  encryption probe is a real `quick-xml` pull loop instead of a text scan, so a
  namespace-prefixed `<ms:Protection>` is now detected and a `<Protection>`
  inside a comment or attribute value no longer false-positives. Adds the
  single XML dependency of the XML-handling crates, `quick-xml`; `multimux` already required
  `transmux`'s `std` XML paths. (Hand-rolled XML replaced by quick-xml
  workspace-wide.)

- The origin's CORS/`Cache-Control` headers are written through typed
  `headers` values. Wire-visible, semantically-identical differences: the
  `Access-Control-Allow-Headers`/`Expose-Headers` header NAMES render
  lowercased (`authorization, range, content-type`, …), and the instance-named
  `Cache-Control` renders `immutable, max-age=31536000` (directive order).

- HLS-pull resource-fetch retry delay now comes from `origin::supervisor::Backoff::delay_for_attempt` (the third, shift-based capped-exponential copy is gone; schedule unchanged and pinned by a test) (#1141).

### Known limitations
- The WHIP/WHEP `201 Created` `Location` resource (`/whip/session`,
  `/whep/session`) is still not deletable: `DELETE` answers `405`, where RFC
  9725 §4.2 expects the resource to be deletable. This is parity with the
  previous release (which also answered `405`), tracked as a follow-up rather
  than a regression.

## [0.10.0] - 2026-08-14

### Fixed

- **Crate description and README understated the output set.** Both advertised
  `LL-HLS/DASH/LL-DASH` while `OutputKind` has shipped `Smooth`, `TsHls`,
  `Catchup`, `SrtPush`, `RtmpPush`, `RtspPush` and `Custom` for several
  releases; the 0.10.0 release note already listed TS-HLS, so the crates.io
  description was the surface that disagreed. Corrected everywhere the set is
  named (crate description, workspace README, `multimux-cli`'s description and
  README).
### Added
- **`InputSpec::File { path, loop }` — stream a media file as a route input**
  (issue #748). Point a route at a file on disk and it is served through the
  same `supervise_driver` + `advance_route` path as every other source, so the
  existing outputs (LL-HLS, DASH, LL-DASH, TS-HLS) work unchanged:

  ```json
  { "name": "slate",
    "input": { "type": "file", "path": "/media/slate.ts", "loop": true },
    "outputs": ["llhls"] }
  ```

  The container is identified with the new `container-probe` crate over the
  whole file, and the verdict selects the demuxer — including the ISOBMFF
  fragmented/progressive split via `IsobmffLayout`, so no box-walking is
  duplicated here. A format `transmux` cannot demux, and every ambiguous or
  undetermined verdict, fails with its own structured error: **a file is never
  fed to a guessed demuxer.**

  `loop` defaults to `true`. Looping refills from the already-parsed content
  with a per-track PTS offset so the output timeline stays strictly monotonic
  across the loop point. That offset derives from the **presentation-max** PTS
  rather than the decode-order last sample — a track with B-frames reorders, so
  a decode-order basis would step backwards across the loop.

  Samples are paced to wall clock on both the standalone reader and the route
  path, in every `pace` x `loop` combination, including across the loop
  boundary. Unpaced, the route republished the whole file every 10 ms (~300x
  realtime), leaving the playlist's segment cadence meaningless to a player.

  **Known limit:** a long asset holds its parsed samples in memory — the file is
  demuxed in one pass and the sample ring is sized to it. Suited to slates and
  short assets; a long-file path would need incremental demux.

### Note on scope

Issue #748 originally designed a linear-playout **channel** — scheduled
switching between sources, a rebased shared timeline, and SCTE-35 ad-break
signalling. **That was cancelled during implementation** and its code reverted
rather than left half-finished; the complexity was not earning its keep. Only
the file-input capability above shipped. See
`docs/history/specs/2026-08-11-linear-playout-design.md`, marked
`SUPERSEDED`, for what was dropped and why.

(An earlier draft of this entry claimed the cancelled controller's dependency on
`playout-runtime`/`ssai-runtime` would have blocked publishing `multimux`
because neither was on crates.io. That was wrong — both are live at 0.1.0. The
check had queried crates.io without a `User-Agent`, which the API answers with
HTTP 403, and the rejection was misread as absence. The cancellation stands on
its own merits; the claim does not.)

## [0.9.0] - 2026-08-11

### Added
- **Catch-up / time-shift / VOD-from-live serving over the DVR archive**
  (issue #900, follow-up to #746/#903): a new `"catchup"` output
  (`OutputKind::Catchup`) serves `GET /catchup.m3u8` (optionally
  `?window_secs=N` to bound the trailing catch-up window),
  `GET /vod/p{N}.m3u8` (one archived period rendered as a complete,
  `#EXT-X-ENDLIST`/`PLAYLIST-TYPE:VOD` asset once a later period exists on
  disk proving it finished), and `GET /catchup/seg-{seq}.{ext}` (the
  resource route both playlists reference). Requires
  `routes.dvr.enabled: true`; rejected otherwise by `Config::validate`.
  Shares the same output auth (Basic/Digest/Bearer/Forwarded) every other
  output gets — no separate auth path.
  - **The straddle boundary** (the reason this exists): the DVR archive and
    the live `Trunk` are different sources sharing one sequence-number
    space. `catchup.m3u8` merges the archive's segments with only the live
    `Trunk`'s still-unarchived tail (`crate::catchup::merge_segments`),
    producing one continuous, gap-free, duplicate-free playlist across the
    boundary — never two disjoint lists a client has to stitch together.
    A request for an archived segment reads its exact byte range off disk;
    a request for the unarchived tail resolves through the same
    `HlsOrigin` the live outputs already share. No second in-memory cache
    of live data is built — per #746's hard constraint, the archive is
    read fresh from disk per request, and the live tail is read through
    the existing `HlsOrigin` cursor (`HlsOrigin::closed_segments`, new)
    rather than a second one.
  - `crate::dvr::IndexEntry` gained `duration_ns`/`discontinuous` fields
    (`#[serde(default)]`, so an old `pN.idx` still parses) — needed to
    render an archived segment's `#EXTINF`/`#EXT-X-DISCONTINUITY` without
    decoding its media bytes.
  - `hls_runtime::server::HlsOrigin` gained `closed_segments()` (returning
    the new public `hls_runtime::server::ClosedSegment`), reusing its
    existing live-window cursor rather than requiring a caller to open a
    second one on the same `Trunk`.
- **Programme-aligned DVR rolling** (issue #903, follow-up to #746): a DVR
  route can now opt in to rolling its archive period on the DVB EIT
  present/following transition (ETSI EN 300 468 §5.2.4) instead of only on
  the clock, so one recording is one programme rather than an arbitrary
  time slice. `DvrConfig::dvb_service_id` names the service to track;
  `DvrRecorder::feed_si` (fed raw TS bytes by `source::ts_udp`/
  `source::ts_http`/`source::srt` via the new
  `RouteHandle::feed_si_ts`/`ProgramServing::feed_si`) reassembles the
  service's EIT p/f actual section and rolls the period the moment the
  present `event_id` changes. Each period gets a `pN.event.json` sidecar
  (`event_id`, `service_id`, title, announced start/duration) alongside its
  `pN.<ext>`/`pN.idx`, so an operator can find a programme rather than a
  timestamp. The existing `period_duration_secs` clock stays active
  unconditionally as both the fallback (routes/sources with no SI) and the
  hard cap (an EPG whose EIT carousel never signals a transition) — EIT
  alignment only ever shortens a period, never removes the cap.
- **WHEP egress output** (`OutputKind::Whep`, config token `"whep"`, issue
  #743): accepts a viewer's HTTP `POST`ed SDP offer, negotiates ICE +
  DTLS-SRTP, and pushes the route's `Trunk` samples out as SRTP RTP over
  `transmux::RtpPacketiser::packetise_video` (RFC 6184 single-NAL/STAP-A/
  FU-A). A sibling `whep` Cargo feature to `whip` (below) — both pull in
  `webrtc-runtime/media` and share its rustc >= 1.88 floor, kept optional so
  an HTTP-only consumer isn't forced to build the ICE/DTLS-SRTP tree. Scope:
  video (H.264) only, no trickle ICE, no `PATCH`. Verified against a real
  second `RTCPeerConnection` (not a mock peer): 119 decoded H.264 frames,
  `<video>` `currentTime` advancing to ~6.13s, reproduced across two
  independent runs.
- **WHIP ingest** (`InputSpec::Whip`, config token `"whip"`, issues #740/
  #743): an inbound WHIP publisher (RFC 9725) — HTTP `POST`/SDP-offer
  signalling plus `webrtc-runtime`'s `MediaTransport` for ICE + DTLS-SRTP —
  behind a new `whip` feature. Real `avcC` config is captured from the
  in-band STAP-A SPS/PPS (browsers omit it from SDP) rather than fabricated,
  using the same deferred-announce gate `source::rtmp` already uses for
  "wait for the first sample". Video-only (H.264); no RTP/Opus depayloader
  exists anywhere in this workspace, so audio is out of scope rather than
  half-built. Verified against a real browser (headless Chromium, fake video
  device, forced H.264) over a real UDP socket and multimux's own generated
  certificate.
  - **Push egress converged onto the same sans-IO `PushEgress` shape as
    WHIP/WHEP** (issue #942): `PushTransport` gained `encode_media`
    (sans-IO encode) and `write_message` (raw verbatim write, distinct from
    the framing `send`), so `PushTransportEgress<T>` can implement
    `PushEgress` — `send()` encodes and queues, `flush_transmit()` writes.
    RTMP's ad-hoc `is_flv_codec`/`warned_refused_tracks` refusal logic now
    lives in `supports_codec` + `negotiate`/`renegotiate` returning
    `NegotiationOutcome::Refused`; `drive_push` also detects a mid-stream
    track-set change via `Trunk::track_generation` and renegotiates, which
    it previously never handled.

### Changed (BREAKING — issue #903, EIT-boundary DVR rolling)
- `InputSpec::Custom` and `OutputKind::Catchup` are **additive**. Both enums
  were already `#[non_exhaustive]` at the `multimux-v0.8.0` tag
  (`git show multimux-v0.8.0:multimux/src/config.rs`, line 75 —
  `#[non_exhaustive]` immediately above `pub enum InputSpec`; and
  `.../src/output/mod.rs` line 50 for `OutputKind`), so no external
  exhaustive `match` over either compiled at 0.8.0, and none breaks now. Two
  successive pre-release audits recorded one of these as a breaking
  `#[non_exhaustive]` *addition* — both were wrong, in opposite directions.
  This entry replaces them, and would have sent every consumer on a migration
  for a break that never happened.
- **`source::ts_udp::recv_and_feed` now returns `Result<usize>`** (was
  `Result<()>`): the number of bytes read, so a caller can also feed the
  exact same slice to the new `RouteHandle::feed_si_ts` EIT tracker without
  a second read. Source-breaking for any direct caller of this `pub` async
  function.
- **`source::srt::StreamStatus::Fed` and `source::ts_http::StreamStatus::Fed`
  now carry the payload (`Fed(Vec<u8>)`)** (were the unit variant `Fed`),
  for the same reason — feeding `RouteHandle::feed_si_ts` from the drive loop
  without a second read. Both `StreamStatus` enums are `pub`; a direct match
  on either no longer compiles without a binding on `Fed`.

### Changed
- **`broadcast-common` floor raised `9` -> `9.3`.** `output::smooth` calls
  `broadcast_common::hex::hex_encode`, absent at the 9.0.0/9.1.0 tags
  (verified against all three: 9.0.0 -> 0 hits, 9.1.0 -> 0, 9.2.0 -> 1).
  multimux 0.8.0 shipped this understated, so a lock resolving
  broadcast-common 9.0/9.1 fails to build published 0.8.0 today. The API
  reason bounds it at 9.2; the declared floor is 9.3 because the MSRV-1.95
  wave (#949) moved broadcast-common there in the same release.
- **`transmux` floor raised `0.23` -> `0.24`.** `push::rtmp` calls
  `transmux::flv_sequence_header_payloads`/`flv_frame_payloads`, absent at
  transmux-v0.23.0 and present at v0.23.1. Same understated-floor class as
  the broadcast-common entry above, found by the same audit. The API reason
  bounds it at 0.23.1; the declared floor is 0.24, the epoch this release
  builds against (a caret bucket spanning two epochs breaks consumers of
  both lines — #858).
- **`hls-runtime` floor raised `0.5` -> `0.6`.** `src/catchup.rs` uses
  `hls_runtime::server::ClosedSegment`/`HlsOrigin::closed_segments()`, which
  do not exist in published hls-runtime 0.5.0 (verified: 0 hits at the
  hls-runtime-v0.5.0 tag, 7 at HEAD). multimux declared `"0.5"`, so a
  consumer resolving 0.5.0 would fail to compile multimux; hls-runtime's own
  0.5.0 -> 0.6.0 minor (new public API) ships alongside this fix.
- **`broadcast-auth` floor raised `0.2` -> `0.3`.** `config.rs` uses
  `Verifier::signed_url` / `SignedUrlKeySet`, which were added in 0.2.1
  (#747). The `"0.2"` bound admitted 0.2.0, which does not have them, so
  multimux 0.8.0 shipped declaring a requirement weaker than its real one and
  fails to build against any lock that resolves 0.2.0. Hit for real while
  bumping `acap-multimux`, where the lock picked the floor. The API reason
  bounds it at 0.2.1; the declared floor is 0.3, the epoch this release
  builds against.
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Fixed

- **One authenticated `POST /admin/routes` could permanently disable the admin
  API** (requires the `whep` feature). `spawn_route` filtered a route's outputs
  by `!k.is_push()` alone, where the startup path filters
  `!k.is_push() && !k.is_whep()`. A `whep` output therefore reached
  `build_output`, which is `unreachable!()` for it — WHEP egress is driven by a
  raw listen socket, not an `Arc<dyn Output>` — and `validate_standalone` does
  not reject such a route, since it only checks the listen address.

  The panic is not the damage; where it panics is. `add_route` holds
  `self.inner.write()` across `spawn_route`, so the unwind **poisoned the
  registry lock**, and every later admin operation and router rebuild calls
  `.expect("RouteRegistry::inner lock poisoned")`. One request disabled the
  admin API for the remaining lifetime of the process. The `reload` path calls
  `spawn_route` without the lock and so lost only that one request.

  A one-word divergence between two filters that had to agree. The regression
  test asserts the registry is still usable afterwards — poisoning is what it
  destroyed, so a test that only asserted "no panic" would not have caught it.

- **A wrong RTSP password retried forever instead of failing the route**
  (issue #957, found end-to-end against a real Axis camera). `origin::
  supervisor::supervise_driver` treated every ingest failure as transient,
  including `MultimuxError::Auth` (a `401`/`403` that persisted after
  credentials were supplied) — a wrong password is never going to start
  working, so it just produced an endless warn-level reconnect loop. Auth
  failures (and a `404 Not Found` specifically on RTSP DESCRIBE, a wrong
  URL path — also never self-healing) now stop the supervisor outright and
  mark the route `HealthState::Failed`, surfaced by the admin API's route
  status without reading logs. A camera still finishing its boot can
  transiently answer `401` before its auth subsystem is ready, so auth
  failures are tolerated for a bounded number of consecutive attempts
  (`MAX_AUTH_ATTEMPTS_BEFORE_PERMANENT`, 5, chosen against the default
  backoff schedule's ~15.5s cumulative delay by attempt 5) before being
  declared permanent — every other failure kind keeps the existing
  supervised reconnect, unchanged.
- **`catchup::read_archived_bytes` allocated whatever a corrupt `pN.idx`
  sidecar claimed.** `byte_len` comes from a DVR-archive `IndexEntry` in a
  JSON sidecar on disk; `read_exact` caught a truncated container, but
  nothing bounded `byte_len` against the period file's real size *before*
  `vec![0u8; byte_len as usize]` allocated for it — a corrupt-but-JSON-valid
  sidecar (the same power-loss/full-disk class the DVR index-rebuild fix
  above addresses) meant an unbounded allocation. Now bound against
  `File::metadata().len()` (with a `checked_add` guard on `offset + len`
  too) before allocating, returning an error instead.
- **One unauthenticated datagram could tear down a live WHIP ingest.**
  `handle_datagram` returns `Err` on any SRTP authentication failure, and the
  WHIP read loop mapped that to a fatal transport error, reaping the session
  — but the post-handshake media socket accepts datagrams from anyone (no
  source-address/ICE-pair check), so a single garbage datagram in the RFC
  5764 §5.1.2 SRTP band ended an established ingest. Now logged at debug and
  skipped, matching how `output::whep` already handled the identical error;
  a genuine socket-level read error stays fatal.
- **Off-by-four panic in DVR index rebuild on a truncated period file.**
  `rebuild_index` guarded with `mdat_offset + 4 <= data.len()` but then read
  `&data[mdat_offset + 4..mdat_offset + 8]` — eight bytes behind a four-byte
  bound. A period file truncated between a `moof` and the `mdat` four-CC (a
  routine shape after a power loss or full disk mid-write — exactly when
  `rebuild_index` exists to recover) panicked instead of recovering.
- `routes.dvr` was validated (`Route::validate_dvr`) but never actually
  wired into the `RouteHandle` built for a config-driven or admin-API-added
  route — `RouteHandle::with_dvr` was only ever called from this crate's
  own unit tests, so DVR recording configured via `Config`/JSON silently
  never ran. Both `origin::serve_with_registry_impl` and
  `origin::admin::RouteRegistry::spawn_route` now call `.with_dvr(route.dvr.clone())`;
  found while implementing catch-up serving (issue #900), which depends on
  DVR actually recording.
- RTMP push (issue #934) shipped raw MPEG-2 TS as an RTMP `send_video`
  message payload — no RTMP server can decode that; RTMP Audio/Video
  messages carry FLV `AudioTagHeader`+`AACAUDIODATA` /
  `VideoTagHeader`+`AVCVIDEOPACKET` bodies. `PushTransport` gained
  `send_media` (default: mux with `TsMux` and send the blob, what SRT/RTSP
  push both want); `RtmpTransport` overrides it to split each batch into
  FLV-framed payloads (`transmux::flv_frame_payloads`) dispatched through
  `send_video`/`send_audio`, and its `setup` now sends `onMetaData` plus the
  AVC/AAC sequence headers once, before any frame data. Verified against a
  real, independent RTMP server implementation over a real TCP loopback
  connection (`tests/push_rtmp.rs`), not just an inspection of the client's
  own byte construction.
- RTMP push's `app`/`stream_key` were derived wrong from the push URL: `app`
  took the *whole* path and `stream_key` was always empty. An RTMP URL is
  `rtmp://host/app/streamkey` (or `.../app/instance/streamkey`) — the last
  path segment is now the stream key, everything before it the app.

## [0.8.0] - 2026-08-07

### Added
- **Push re-egress outputs** (issue #744): `OutputKind::SrtPush`,
  `OutputKind::RtmpPush`, `OutputKind::RtspPush` for relaying ingested media
  to downstream servers — turns multimux from an HTTP-only origin into a
  relay/gateway.
- `PushFormat` config enum (`Ts`, `Mp4`, `Mkv`) for per-output container
  format selection.
- `ReconnectPolicy` config for exponential-backoff reconnect on push outputs.
- SRT push transport (SRT Caller mode to a remote SRT Listener).
- RTSP push transport (client ANNOUNCE/RECORD to a remote RTSP server).
- RTMP push transport (client connect/createStream/publish to a remote RTMP
  server).
- `RouteHandle::await_first_trunk()` for push tasks to discover program
  availability.
- Supervisor lifecycle: push tasks spawn at route creation, cancel+join on
  route removal.

### Changed
- Requires `rtmp-runtime` 0.5 and `rtsp-runtime` 0.5 (new client-side
  publish APIs used by the push transports).

## [0.7.0] - 2026-08-05

### Added
- **MPTS (multi-programme transport stream) ingest** (issue #906):
  `ProgramTracker` now groups tracks by `TrackSpec::program_number`, producing
  one `ProgramId` per distinct TS programme. Every real DVB-T/S/C multiplex is
  MPTS — this was the sole gap preventing real DVB ingest. Non-TS sources
  (`program_number: None`) continue to collapse into one `ProgramId`.
- Mid-stream track additions (PMT version changes adding an elementary stream)
  now reach the running segmenter (issue #781). Previously, `track_specs` was a
  one-shot snapshot consumed at segmenter construction; a broadcaster adding an
  audio language or subtitle track mid-programme was logged and its samples
  silently dropped. Now `ProgramTracker` maps mid-stream additions to the same
  program, emits `SessionEvent::TracksChanged` with the complete track set, and
  `drive_program_segmenters` detects the `Trunk`'s `track_generation` change to
  admit the new track into the segmenter (or rebuild it, for fMP4) at the next
  segment boundary — with no media-sequence reset and no interruption to
  existing tracks. DASH output explicitly logs and continues serving existing
  tracks (adding a representation mid-stream needs a new `Period`, which is
  tracked for a follow-up).
- **Smooth Streaming output** (`OutputKind::Smooth`, config token `"smooth"`,
  issue #742): a route configured with it serves an MS-SSTR client Manifest
  (`/Manifest`) and fragment responses at the Smooth URL shape
  (`QualityLevels({bitrate})/Fragments({type}={start time})`), sharing the
  same fMP4 segment bytes every other output reads from the `Trunk`.
- **DVR durable segment archive** (issue #746): a per-route `dvr` config block
  with `enabled`, `archive_root`, `retention_periods`/`retention_bytes`,
  `period_duration_secs` (default 3 hours), and `overrun`
  (`"gap"`/`"stall"`/`"terminate"`). Finished segments are appended to a
  **period container file** (`<archive_root>/<route>/pN.<ext>`) — one file
  per period epoch, not one per segment. For fMP4, the init segment is
  written at the head of the file and media fragments follow; the resulting
  file is a valid CMAF track (init + concatenated fragments). For MPEG‑TS,
  segments are natively concatenable 188‑byte packets. A byte-range index
  sidecar (`pN.idx`) maps `(seq, pts, offset, len)` for O(1) lookup (issue
  #900) and is rebuildable by rescanning the period file. A new period is
  rolled on duration expiry or on fMP4 init change (mid-stream track
  addition — issue #781). Retention operates on whole periods, quantised
  to the configured duration. Recording is a `SegmentEgress` implementation
  draining its own pinning `SegmentCursor` — it never holds a lock the
  live-serving path needs and never perturbs live output.

## [0.6.0] - 2026-08-02

### Added
- **Classic MPEG-TS HLS output** (`OutputKind::TsHls`, config token
  `"ts_hls"`, issue #887): a route configured with it is served with whole
  `.ts` media segments (RFC 8216 §3/RFC 8216bis §3.1.1) instead of fMP4,
  self-initialising (no `#EXT-X-MAP`, no init segment) and classic (no
  low-latency parts — `transmux::ts_hls::StreamingTsHlsSegmenter` has no
  partial-segment concept). Container is a **per-route**, not per-output,
  property (`route::RouteHandle::with_container`): `"ts_hls"` is mutually
  exclusive with `"llhls"`/`"dash"`/`"ll_dash"` on the same route, rejected by
  `Config::validate()` at load time (a `media_plane::Trunk` has one segment
  ring per program — a program's samples are segmented into fMP4 *or* TS,
  never both, without a second ring; run two routes against the same source
  if both containers are needed today). See `output::ts_hls` and the
  README's new "Classic MPEG-TS HLS output" section.
- `OutputAuthSpec::SignedUrl` (issue #747): configures
  `broadcast_auth::Verifier::signed_url` as a route's output-auth scheme —
  `{ "scheme": "signed_url", "keys": [{ "kid": "...", "secret": "..." }, ...] }`.
  Multiple `keys` entries let secrets rotate without invalidating URLs signed
  under an older, still-listed key. `validate()` rejects an empty `keys`
  list, an empty `kid`, or a `secret` shorter than
  `broadcast_auth::SignedUrlKeySet::MIN_SECRET_LEN` (32 bytes) at config-load
  time, not per-request.
- **Runtime admin API** (issue #749): add/remove/list routes and reload the
  config file without restarting the origin — restarting previously dropped
  every live viewer on every route, not just the one being changed. Opt-in
  via the new `Config::admin` field (`AdminSpec { bind, auth }`), which binds
  a **separate** listener from the media port and requires auth (`auth` is
  mandatory, not `Option`) — starting the admin API unauthenticated is
  impossible by construction. Endpoints: `GET /admin/routes`,
  `GET /admin/routes/{name}`, `POST /admin/routes` (body: the same `Route`
  config shape, `409` on a duplicate name), `DELETE /admin/routes/{name}`
  (`404` if unknown; drains the removed route's supervisor without
  disturbing any other route), `POST /admin/reload` (re-reads the config
  file and converges added/removed/changed routes — an unchanged route is
  never restarted). See `crate::origin::admin` and the README's new
  "Runtime admin API" section.
- New `origin::serve_config_file`/`serve_config_file_with_registry` entry
  points: load a JSON config from a path and remember it, so
  `POST /admin/reload` has a file to re-read. `multimux-cli --config <FILE>`
  now goes through this path.
- `config::Route`/`InputSpec`/`AuthSpec`/`output::OutputKind` now derive
  `PartialEq` (used by the admin reload diff to detect an unchanged route).
- `error::MultimuxError` gained `RouteExists`/`RouteNotFound` variants (the
  admin API's `409`/`404` mappings).

### Changed
- `source::hls_pull` builds/parses HLS playlists via `broadcast-hls` directly
  instead of reaching through `transmux::hls` for it (issue #878). No public
  API or behaviour change.

## [0.5.2] - 2026-07-30

### Fixed
- Floor `media-plane` to `0.1.1`. The `^0.1` bucket also contains 0.1.0,
  which is built against `transmux` 0.20, so a consumer could resolve two
  `transmux` minors into one graph and hit trait-resolution errors pointing
  at this crate's internals (#858).

## [0.5.1] - 2026-07-30

### Fixed
- Smooth-pull ingest (`source::smooth_pull`) now skips any `StreamType`
  other than `Video`/`Audio` at manifest-parse time (previously only `Text`
  was filtered, so a future `StreamType` variant would have reached an
  exhaustive match and panicked). Surfaced by `transmux`'s `StreamType`
  gaining `#[non_exhaustive]` (issue #806).
- `output::llhls`/`origin::resource` now handle a future `LlHlsBody` variant
  defensively (same status as the existing `Resource`/`Playlist` fallback),
  consistent with `ll-hls-runtime`'s `LlHlsBody` gaining `#[non_exhaustive]`.
- **DASH and LL-DASH manifests returned 503 forever on every driver-backed
  route** (shipped in v0.5.0). `RouteHandle::set_track_specs` had no
  production call site — `report_driver_progress` now syncs track specs
  from each published program's `Trunk` into the route on every poll, using
  `track_generation()` to avoid redundant syncs (issue #831).

### Added
- `tests/label_coverage.rs` drift guard (issue #806).

## [0.5.0] - 2026-07-28

### Changed (BREAKING — pre-publish hardening)
- **Five publicly reachable enums in `crate::source` are now
  `#[non_exhaustive]`**: `DashResourceId`, `DashAction` (`source::dash_pull`),
  `HlsFetchId` (`source::hls_pull`), `SmoothResourceId`, `SmoothAction`
  (`source::smooth_pull`). Each answers "which resource am I fetching" or
  "which action next" for a pull protocol, so each is exactly the kind of enum
  that gains a variant as a protocol's surface is covered more fully — and
  adding a variant to a published exhaustive enum is a breaking change.
  Bundled into 0.5.0, which is already breaking, so it costs downstream
  matchers nothing beyond the wildcard arm they need for this release anyway;
  deferring it would have required a further breaking bump later purely to
  attach an attribute.
  - `media-plane` was audited the same way and needed nothing: every public
    enum there already carries it.

### Added (issue #805 task 6: per-program serving state, MPTS-ready)
- **`RouteHandle` gains per-program serving state.** A new crate-private
  `ProgramServing` bundle groups one program's `Trunk`, its
  `LlHlsOrigin`, and its `DashState` together, keyed by `ProgramId` in
  `RouteHandle`'s registry — replacing the single owned `Trunk`/`ll_hls`/
  `dash` triple `RouteHandle::new` used to build eagerly. A `ProgramServing`
  bundle is created the instant (and only the instant)
  `RouteHandle::publish_program` is called for that program, mirroring
  `media_plane::IngestDriver` minting a `Trunk` the instant it observes
  `SessionEvent::NewProgram`. Proven end to end by a new test
  (`route::program_registry_tests::two_programs_serve_distinct_media`): two
  programs on one route now serve genuinely distinct init bytes and segments.
- **`RouteHandle::publish_new_program(program) -> Arc<Trunk>`** (new, `pub`):
  mints a `Trunk` sized like the route's own configured ring capacities and
  publishes it under `program` in one step — the test/plugin-facing
  replacement for the deleted `publish_owned_trunk`, and the only way to get
  a `Trunk` handle back from a `RouteHandle` (it is always already
  registered).
- **`RouteHandle::name()`/`with_name()`** (new, `pub`): a route's own name,
  defaulting to `"unknown"`. `crate::origin::serve_with_registry`'s one
  production route-construction call site now chains `.with_name(route.name)`
  so `crate::source::segment::drive_program_segmenters` (issue #809, below)
  can label its metrics without threading a name parameter through every
  `run_*` call site.
- **`crate::source::{DriverProgress, advance_route}`** (new, `pub`): the one
  facade a driver-backed drive loop (in-tree `run_*`, or an external
  `SchemeRegistry` `Custom` factory) now calls once per iteration, replacing
  the caller-assembled pair `report_driver_progress` +
  `segment::drive_program_segmenters` those two functions used to require
  (both narrowed back to `pub(crate)` — see Changed, below). `DriverProgress`
  is the one opaque per-attempt state value a caller declares and threads
  through; `advance_route` performs both steps, in order, every time — a
  wrong order or a skipped step (the exact footgun the old two-call API
  invited) is no longer possible. `examples/custom_scheme.rs` and
  `tests/dispatch_ingest.rs`'s `Custom`-dispatch coverage are rewritten onto
  this facade.

### Fixed (issue #804)
- **`rtsps://` (RTSP over TLS) ingest works again.** The step-5a port left
  `source::rtsp::run_rtsp` wiring only a plain `TcpStream`, and refusing an
  `rtsps://` URL outright with an error quoting an internal task number — a
  user-visible capability regression against 0.4, on a scheme that is common
  on IP cameras. `run_rtsp` now branches on the URL scheme
  (`RtspDialer::is_tls`, already present and tested) and, for `rtsps://`,
  TCP-connects then performs a real `tokio_rustls` handshake before any RTSP
  is exchanged — trusting the public-CA `webpki-roots` bundle via
  `rtsp_runtime::io::default_tls_client_config`, the same config
  `rtsp_runtime::io::AsyncRtspClient::connect_tls_with` uses. Both transports
  are erased to a boxed `AsyncRead`/`AsyncWrite` pair, so the sans-IO
  `poll_transmit`/`feed` drive loop is written once and never has to know
  which one it got. Gated behind this crate's existing default-on `tls`
  feature; with `--no-default-features`, an `rtsps://` route fails fast with
  an error naming the missing feature.
  - The interim refusal did at least **fail safe** — it never opened a
    plaintext socket to a TLS port — and that property is preserved and now
    *asserted* rather than assumed: a new test points a real `rtsps://` route
    at a deliberately-plain loopback listener and checks the bytes the
    listener actually received begin with a TLS handshake record (`0x16`,
    major version `0x03`), never the ASCII first byte of an RTSP request
    line.
  - **SNI derivation restored.** `sni_server_name` (dropped in the 5a port,
    and *not* relocated — `AsyncRtspClient::connect_tls_with` takes a
    caller-supplied `server_name` and does no bracket-stripping of its own)
    strips brackets from IPv6 literals, since rustls'
    `ServerName::try_from` rejects them: `[2001:db8::1]` -> `2001:db8::1`,
    with hostnames and IPv4 literals passed through unchanged. Without it,
    an `rtsps://` camera addressed by IPv6 literal would fail — and *only*
    that case, which ordinary testing misses. Also exposed as
    `RtspDialer::sni_server_name`.
  - A real TLS handshake is exercised in-tree: a new loopback test runs a
    genuine `tokio_rustls` server (self-signed `CN=localhost` fixture cert,
    shared byte-for-byte with `rtsp-runtime`'s own TLS loopback test) and
    drives a full DESCRIBE -> SETUP -> PLAY -> interleaved-RTP-depayload
    exchange over the encrypted socket, asserting a real depayloaded sample
    lands in the `Trunk`.

### Fixed (issue #809)
- **`multimux_parts_produced_total`/`multimux_segments_produced_total` have
  an emitter again.** These two counters had no emitter at all since the
  media-plane port — they read zero while media flowed perfectly (worse than
  absent) before being deleted outright pending this fix (see the entry
  below). `crate::source::segment::drive_program_segmenters` — the one place
  in the driver-backed architecture that actually turns samples into
  parts/segments — now bumps both, labelled by the new `RouteHandle::name()`
  (see Added, above) rather than threading a route-name parameter through
  nine `run_*` call sites. A new test
  (`source::segment::tests::drive_program_segmenters_bumps_parts_and_segments_produced_counters`)
  asserts both counters actually increment for a driver-backed route.
  Swept the rest of `crate::prometheus` for the same failure mode: `ROUTE_UP`/
  `SOURCE_RECONNECTS_TOTAL` (`origin::supervisor`), `ACTIVE_BLOCKING_REQUESTS`
  (`origin::resource`/`output::llhls`), and `HTTP_REQUESTS_TOTAL`/
  `HTTP_REQUEST_DURATION_SECONDS`/`BYTES_SERVED_TOTAL` (`origin`'s HTTP
  middleware) all still have live emitters — no other casualty found.

### Removed (BREAKING — issue #805 task 6: the placeholder `Trunk` is gone)
- **`RouteHandle`'s owned placeholder `Trunk` field and `publish_owned_trunk`
  are deleted.** `RouteHandle::new` no longer builds any `Trunk`/`LlHlsOrigin`/
  `DashState` at all; every program's serving state lives only in the new
  per-program registry (see Added, above), created only by
  `publish_program`/`publish_new_program`. This makes the **publish-or-hang
  footgun structurally impossible** rather than merely documented against: a
  producer can no longer write into a `Trunk` that egress cannot resolve,
  because there is no `Trunk` to write into until it is published. Callers
  that used to build a route, write via `set_init`/`add_part`/`add_segment`,
  then call `publish_owned_trunk()` now call `publish_new_program(program)`
  **first** (it both mints and publishes), then write.
- **`RouteHandle::set_init`/`init_bytes`/`set_track_specs`/`track_specs`/
  `add_part`/`add_segment`/`window_segments` all take a new leading
  `ProgramId` parameter.** These used to operate on the single owned `Trunk`;
  they now resolve (or, for the writers, silently no-op with a logged
  warning if unpublished) the named program's `ProgramServing` bundle. Every
  in-tree egress call site resolves `crate::route::SPTS_PROGRAM_ID` (the
  SPTS default, unchanged behaviour for every existing route) via the new
  `crate::http::resolve_route_program` (renamed from `resolve_route_trunk`,
  which returned just the `Trunk`; the renamed function returns the whole
  `ProgramServing` bundle so a caller never risks pairing one program's
  `Trunk` with a different program's `LlHlsOrigin`).
- **MPTS addressing is documented, not implemented** (as scoped): with
  per-program serving state in place, a route can genuinely serve several
  programs, but there is still no way for an HTTP request to *select* a
  non-default one. `RouteHandle`'s own module doc records three options (URL
  path segment, query parameter, config-declared per-program route) and
  recommends the query parameter as the additive "MVP" choice, plus a known
  gap: `ProgramResolution::NotYetAnnounced` vs. `NotFound` is derived from
  "the registry is empty", which cannot yet distinguish "this MPTS program
  hasn't been minted yet" from "this program will never exist" for a
  route where at least one *other* program has already landed.

### Fixed (issue #808)
- **Samples published in the SAME `feed` call as `NewProgram` are no longer
  silently dropped.** `ProgramSegmenter::try_new` now subscribes with
  `media_plane::trunk::Trunk::subscribe_from_backlog` instead of `subscribe`:
  the driver's own feed batch that announces a program routinely carries its
  first samples too (a single MPEG-TS feed of 64 packets commonly carries
  the PMT and the first PES packets together), and those samples were
  already sitting in the ring by the time `drive_program_segmenters` built
  the segmenter — a live-tail `subscribe()` cursor never observed them. If
  the dropped batch held the opening IDR, the first segment either started
  on a non-keyframe or was delayed; this was silent (no error, no log).
  `examples/custom_scheme.rs` and `tests/dispatch_ingest.rs` no longer split
  their announce/sample script across two `feed` calls to work around this —
  both now announce and publish in one call, the ordinary shape.

### Removed (BREAKING — issue #805 task 5/6: convergence)
- **`SourceConnector`, `supervise`, and the whole `pipeline` module are
  deleted.** Every input kind now dials/listens over
  `media_plane::ingress`'s `Dialer`/`Listener` + `IngestSession` traits, driven
  by `supervisor::supervise_driver` — RTMP (task 4) was the last holdout, and
  once it moved, `SourceConnector`/`supervise` (and the `pipeline::SampleSource`/
  `run_pipeline`/`MockSource` trio it drove) had no remaining caller.
  - `pub use origin::supervisor::{Backoff, SourceConnector, supervise};` is now
    `pub use origin::supervisor::{Backoff, supervise_driver};` — a downstream
    crate implementing `SourceConnector` or calling `supervise`/
    `multimux::pipeline::*` directly no longer compiles against this crate;
    port onto `supervise_driver` over your own `Dialer`/`IngestSession` (see
    `examples/custom_scheme.rs`, rewritten to demonstrate exactly this).
  - The `testsupport` feature and the `serve_mock` example are removed with
    it: both existed solely to gate `pipeline::MockSource`.
- **`RouteHandle`'s owned `Trunk` field now has no production writer.** It
  stays (removing it forces `ll_hls`/`dash` to be built per-program instead of
  once in `RouteHandle::new`) but is now a pre-first-program **placeholder**,
  driven only by this crate's own `tests/*.rs` (via `set_init`/`add_part`/
  `add_segment` + `publish_owned_trunk`, which stays `pub` for exactly that
  reason). See `RouteHandle`'s own doc. **Superseded by issue #805 task 6,
  below: the placeholder and `publish_owned_trunk` are deleted outright.**
- **`crate::prometheus::{SEGMENTS_PRODUCED_TOTAL, PARTS_PRODUCED_TOTAL}`
  removed** (the two counters became dead code — the deleted `run_pipeline`
  was their only caller; no driver-backed `run_*` path ever bumped them, since
  `crate::source::segment::ProgramSegmenter` has no route name to label them
  with). Restoring `multimux_segments_produced_total`/
  `multimux_parts_produced_total` for the driver-backed architecture is a
  separate, unscoped follow-up (threading a route name through
  `drive_program_segmenters`/`ProgramSegmenter`, touching every `run_*` call
  site) — flagged here rather than silently dropped or hastily wired up
  underneath this task.

### Changed (issue #805 task 5/6: the plugin extension point)
- **`crate::source::report_driver_progress` and
  `crate::source::segment::{ProgramSegmenter, drive_program_segmenters}` are
  now `pub`** (were `pub(crate)`). These are the two per-iteration calls every
  in-tree driver-backed `run_*` makes; with `SourceConnector`/`supervise`
  gone, they are also the *only* way an external `SchemeRegistry`-registered
  `Custom` input factory driving its own `Dialer`/`IngestSession` can publish
  its ingest into `RouteHandle`'s (crate-private) program registry and turn
  its samples into LL-HLS-servable segments/parts — without this, the
  extension point documented in `crate::registry`/`examples/custom_scheme.rs`
  would be unusable for anything beyond a trivial connect-only stub.
  **Superseded by issue #805 task 6, above: narrowed back to `pub(crate)`
  behind the single `crate::source::advance_route` facade.**
- **`examples/custom_scheme.rs` rewritten** to demonstrate the supported
  plugin shape: a small `Dialer`/`IngestSession` pair (`DemoDialer`/
  `DemoSession`, synthetic single-track AVC media) driven by
  `supervise_driver`, publishing through `report_driver_progress` +
  `drive_program_segmenters` exactly like a built-in source. The example now
  actually invokes the registered factory and waits for real init bytes to
  land, rather than only checking registry lookup + config parsing. The
  `"silence"`-tagged scheme is renamed `"demo"` (`examples/custom-scheme.json`
  updated to match) since it now carries real synthetic media, not silence.
- **`examples/serve_mock.rs` deleted** rather than rewritten: its
  demonstration value (drive a synthetic ingest end to end, serve it over a
  real HTTP origin, no camera/ffmpeg needed) is now covered by
  `examples/custom_scheme.rs` (same Dialer/IngestSession/supervise_driver/
  segmenting mechanics) together with `tests/dispatch_ingest.rs`'s real
  end-to-end HTTP tests (`ts_udp`/`ts_http`/`rtmp` dispatch tests already
  serve real — not synthetic — fixture-derived media over real HTTP).
- **`tests/dispatch_ingest.rs`'s `InputSpec::Custom` coverage retargeted onto
  the new plugin shape**: `custom_dispatch_drives_a_driver_backed_source_and_serves_real_media`
  replaces `custom_dispatch_drives_run_pipeline_and_serves_real_media`,
  registering a `Custom` factory that spawns `supervise_driver` over a small
  `IngestSession` fed the real (demuxed, not synthetic) `h264_aac.ts` fixture
  — the dispatch path (`InputSpec::Custom` -> `SchemeRegistry` -> `InputCtx`
  -> factory -> real HTTP `#EXTINF:`) is still fully covered, just through
  the surviving architecture.
- **`tests/origin_llhls.rs`'s first test retargeted** onto a real
  `LlHlsSegmenter` fed directly (mirroring `tests/lldash_dashjs.rs`'s own
  `run_live_producer`) in place of the deleted `run_pipeline`/`MockSource`;
  the file's `#![cfg(feature = "testsupport")]` gate is removed (nothing in
  it needs `MockSource` any more).
- **`multimux::origin::supervisor::supervise_driver` gains direct unit
  test coverage** (`origin::supervisor::tests`): a fake `attempt` closure
  (replacing the deleted `SourceConnector`-based `FlakyConnector`/
  `PacedFlakyConnector` mocks) proves reconnect-after-failure,
  reconnect-after-live-attempt-ends, and shutdown-cancels-mid-backoff —
  properties `supervise`'s own tests used to prove for the now-deleted loop.

### Added (in progress — issue #805, task 1 of 6)
- **`RouteHandle` gained a `ProgramId -> Arc<Trunk>` registry**, the first step
  of converging multimux's two ingest architectures onto one. `publish_program`
  is the ingest-side write; `resolve_program` returns a typed three-case
  `ProgramResolution` — `Found(Arc<Trunk>)`, `NotYetAnnounced`, `NotFound`.
  Held in an `RwLock<HashMap<..>>` because resolution is the hottest read path
  once egress is wired to it (every served request, every viewer) while
  publication is rare and bounded by `IngestDriver`'s `max_programs`.
  - The three cases are deliberately **not** an `Option`: "this route is
    connected but no program has appeared yet" is a wait, whereas "no such
    program" is a 404, and collapsing them would make a still-connecting
    route indistinguishable from a typo in a request path.
  - The registry carries no single-program assumption, so MPTS support (one
    route, N programs, one handle) is an addition rather than a reshaping.
  - Additive only: `RouteHandle` still owns its legacy `trunk` field and
    egress still reads it, so nothing changes behaviourally yet.

### Fixed
- **`pipeline::run_pipeline` published nothing, so every consumer of it hung.**
  Once egress resolved exclusively through the route's program registry
  (task 2), a producer that writes `RouteHandle`'s own `Trunk` without
  indexing it there is served to nobody — and because a request then blocks on
  `ProgramResolution::NotYetAnnounced` waiting for a program that is already
  present, the symptom is an **infinite hang, not a 404**. `run_pipeline` is a
  public entry point and never published. It now calls
  `RouteHandle::publish_owned_trunk()`, matching `origin::supervisor::supervise`.
  - Caught by `ll-hls-runtime`, which dev-depends on this crate and drives
    `RouteHandle` + `LlHlsOutput` directly: its `glass_to_glass` test tripped a
    25 s hang guard and `golden_gate` a 20 s one, both reproducibly, both green
    before task 1/2 landed. An external consumer found this, not our own suite.
  - `RouteHandle::new`'s docs now state the contract and that the failure mode
    is a hang. `new()` deliberately does **not** auto-publish: a bare,
    unpublished route is the genuine driver-route connecting window that the
    four `NotYetAnnounced` → 503 tests assert, and the owned field carrying
    this hazard goes away once every route is driver-backed.
- **The workspace doc gate is green again (26 `error:` lines → 0).** The 5a/5b
  port renamed and deleted types without updating the prose that referenced
  them, leaving dead intra-doc links across twelve files: `RtspSource` (split
  into `RtspDialer` + `RtspIngestSession`), `RtpUdpSource`/`TsUdpSource`/
  `TsHttpSource`/`SrtSource` (renamed to their `*Route` config types), and
  `crate::store::MediaStore`/`HealthState` (that module was deleted outright;
  `HealthState` now lives at `crate::route::HealthState`). Public docs also
  linked to private items (`crate::http::resolve_blocking`,
  `into_response`, `select_representable_track`), which are now plain
  backticked code rather than links — no API was widened to satisfy rustdoc.
  - One correction went beyond relinking: `serve_with_registry`'s docs claimed
    every `InputSpec` variant dispatches through `supervisor::supervise`. Only
    `Rtmp` and `Custom` do. The prose now says so (see issue #805).
### Changed (issue #805 task 2/6 — wire the eight `media_plane`-ported inputs)
- **All nine ingest input kinds now genuinely ingest and serve, via
  `RouteHandle`'s program registry** (task 1 added the registry additively;
  this wires both sides of it). `rtsp`/`rtp`/`ts_udp`/`ts_http`/`srt`/
  `hls_pull`/`dash_pull`/`smooth_pull` were ported onto
  `media_plane::ingress::{Dialer, IngestSession, IngestDriver}` at plan step
  5a but left unreachable from `origin::serve_with_registry` — a combined
  match arm logged an error and spawned a no-op. That stub is deleted.
  - New `origin::supervisor::supervise_driver`: the driver-backed sibling of
    `supervise`, reusing its exact operational shape (`Backoff` between
    attempts, `RouteHandle::health` transitions, `record_route_up`/
    `record_reconnect`, a cancellable shutdown `watch::Receiver<bool>`) for
    the eight input kinds whose `run_*` entry point fuses dial+drive into one
    call rather than exposing a separate `SourceConnector::connect()` step.
  - New `crate::source::report_driver_progress`, called by every
    `run_rtsp`/`run_rtp_udp`/`run_ts_udp`/`run_ts_http`/`srt::drive_socket`/
    `run_hls_pull`/`run_dash_pull`/`run_smooth_pull` from inside its own drive
    loop: flips the route to `Live` the moment its `IngestDriver` establishes,
    and publishes each newly-announced program's driver-minted `Trunk` into
    the route's registry (`RouteHandle::publish_program`). All eight `run_*`/
    `drive_socket` entry points gained a `route_handle: &Arc<RouteHandle>`
    parameter for this (source-breaking for direct callers of those `pub`
    functions).
  - `origin::serve_with_registry`'s per-route ingest wiring moved into a new
    `spawn_ingest` helper, one arm per `InputSpec` variant, so it is
    individually testable without a real HTTP server.
- **Egress now resolves every route through the registry, uniformly** —
  migrated the five `RouteHandle::trunk()` call sites
  (`output::llhls::media_playlist`, `output::dash::manifest`,
  `output::ll_dash::manifest`, `origin::resource::dynamic_file`/`fetch_part`)
  onto a new shared `crate::http::resolve_route_trunk`, which resolves
  `RouteHandle::SPTS_PROGRAM_ID` (the single-program-route default; MPTS
  resolution is task 6) and maps the three-way
  `RouteHandle::ProgramResolution`: `Found` resolves and serves;
  `NotYetAnnounced` (connected, but no program has appeared yet) is a `503`
  "not ready", **not** a `404`; `NotFound` is a genuine `404`. The now-unused
  `RouteHandle::trunk()` accessor was deleted (the owned `Trunk` **field**
  stays — task 5 removes it).
  - So RTMP/`Custom` (the old `SourceConnector`-fed path) keep serving through
    this same migration with no fallback branch in egress:
    `origin::supervisor::supervise` now calls a new, `pub`
    `RouteHandle::publish_owned_trunk()` right after reaching `Live`,
    publishing its own owned `Trunk` into the registry under
    `SPTS_PROGRAM_ID`. `pub` (not `pub(crate)`) because this crate's own
    `tests/*.rs`/examples that drive `crate::pipeline::run_pipeline` directly
    (bypassing `supervise`) call it explicitly to stay resolvable.

### Added (issue #805 task 2b/6 — close the segmenter gap)
- **The eight driver-backed inputs now actually produce segments/parts, not
  just samples.** Task 2 wired ingest (each publishes its driver-minted
  `Trunk` into `RouteHandle`'s registry) and made egress resolve through that
  registry, but nothing turned the raw samples the driver publishes into
  segments/parts — a driver-backed route's LL-HLS/DASH playlists came back
  empty. New `crate::source::segment::ProgramSegmenter` +
  `drive_program_segmenters` close it: one `ProgramSegmenter` per announced
  `ProgramId`, subscribing a `SampleCursor` to that program's driver-minted
  `Trunk`, feeding a `transmux::ll_hls::LlHlsSegmenter`, and publishing the
  resulting parts/segments back into **the same `Trunk`** via its own
  `Trunk::segment_writer()` — never a second `Trunk`, never copying samples
  between trunks (the decision recorded in
  `docs/superpowers/specs/2026-07-26-media-plane-architecture.md` §8).
  Segmenting is per-program, so an MPTS route (several programs on one
  `IngestDriver`) segments each independently; only `SPTS_PROGRAM_ID`'s init
  bytes are wired to `RouteHandle`'s single-slot LL-HLS/DASH accessors today
  (MPTS egress resolution is task 6). All eight `run_*`/`drive_socket` entry
  points call `drive_program_segmenters` right alongside
  `report_driver_progress`, and again after `driver.finish()` where the loop
  shape made that easy (`ts_http`/`srt`/`hls_pull`/`dash_pull`/`smooth_pull`/
  `rtsp`), so a cleanly-ending session flushes its trailing partial segment
  instead of dropping it.
  - Killed the two remaining `MOVIE_TIMESCALE = 90_000` magic-number
    hardcodes (`source::ts_program`'s and `source::hls_pull`'s test fixtures)
    and `pipeline::run_pipeline`'s own copy, in favour of
    `transmux::VIDEO_CLOCK_RATE` — matching `source::smooth_pull`'s existing
    convention.
- **`RouteHandle` rebinds its `ll_hls`/`dash` to a driver-minted `Trunk`.**
  `LlHlsOrigin`/`DashState` are bound to one `Trunk` at construction, and
  `RouteHandle::new` builds them from its own placeholder `Trunk` before any
  program is known. `ll_hls`/`dash` are now `RwLock<Arc<..>>`, and
  `publish_program` — for `SPTS_PROGRAM_ID` only — rebuilds them over
  whichever `Trunk` was just published, but **only** if it is a genuinely
  different `Arc` from the one they are currently bound to (`Arc::ptr_eq`
  guard): a same-`Arc` republish (the legacy RTMP/`Custom` path always
  publishes this handle's own `trunk`, already what `ll_hls`/`dash` were
  built from) is a strict no-op, so it never discards init bytes/segments/
  parts a caller already wrote before publishing. New `active_trunk` field
  tracks which `Trunk` is authoritative for `latest_progress()`'s abuse-bound
  check. Without this, `ProgramSegmenter` publishing into the driver's own
  `Trunk` (as decided above) would never be visible to `route.ll_hls()`,
  which stayed bound to the route's own never-written placeholder forever.

### Added (issue #805 task 3/6 — the dispatch-path regression net)
- **Closed the hole that let eight of nine `InputSpec` variants dispatch to a
  no-op stub for a long time while build/clippy/doc and thousands of tests
  all stayed green** (see `docs/superpowers/specs/2026-07-26-media-plane-architecture.md`
  §8's own account): no test in the suite entered through
  `serve_with_registry`/`spawn_ingest` itself — every source was well-tested
  in isolation (`RtspDialer`/`RtspIngestSession` directly, a hand-built
  `RouteHandle`), but the dispatch that routes to them was tested by nothing.
  - **Layer 1 (exhaustive, cheap):** new
    `origin::tests::every_input_spec_variant_dispatches_to_real_ingest_not_a_stub`
    points every non-`Custom` `InputSpec` variant at a deliberately dead/
    unreachable endpoint (a refused TCP connect, a quiet UDP port, an SRT
    caller dialing nobody, or — for `Rtmp` — a listen port the test has
    already stolen) and asserts `RouteHandle::health` transitions
    `Connecting` -> `Reconnecting`; a stubbed arm would never touch
    `route_handle` at all, so it would still read `Connecting` at the hang
    guard. Exhaustive over the enum via a **compile-time** net: a second,
    independent exhaustive `match` over `InputSpec` (no `_ =>` arm) fails to
    compile the moment a new variant is added without also updating this
    test — stronger than any runtime assertion, and only possible because
    the test lives in-crate (`InputSpec` is `#[non_exhaustive]`, so an
    external `multimux/tests/*.rs` match would be forced to carry a
    wildcard arm that silently swallows a new variant).
  - **Layer 2 (deep, representative):** new `multimux/tests/dispatch_ingest.rs`
    drives real fixture bytes (`fixtures/ts/h264_aac.ts`, a real ffmpeg
    capture — never synthesised bytes) through `serve_with_registry` for
    `InputSpec::TsUdp` (a real UDP socket) and `InputSpec::TsHttp` (a small
    loopback HTTP server), and asserts a real HTTP `GET` of the resulting
    LL-HLS media playlist carries an actual `#EXTINF:` line (not merely the
    `#EXT-X-PART-INF`/`#EXT-X-MAP` headers a zero-segment route still emits)
    plus non-empty init/segment bytes.
  - **`pipeline::run_pipeline` coverage:** the same file's
    `custom_dispatch_drives_run_pipeline_and_serves_real_media` drives
    `run_pipeline` through the exact `InputSpec::Custom` ->
    `SchemeRegistry` -> `InputCtx` -> factory path a real embedding
    application uses, catching a regression of `run_pipeline`'s
    `publish_owned_trunk()` call (see the "Fixed" entry above) the same way
    a real deployment would notice it — every request hanging, not erroring.
  - Every new test is mutation-verified: the exact production stub/removed
    call was restored, the specific assertion/panic confirmed, then
    reverted — see each test's own `MUTATION VERIFIED` doc comment.

### Added (issue #805 task 4/6 — RTMP onto `media_plane::ingress::Listener`)
- **RTMP is off the old `SourceConnector`/`supervise` path** — the last of
  the nine input kinds to move onto `media_plane::ingress`, closing the
  "eight ported, one held back" gap tasks 2/2b/3 deliberately left open (see
  `docs/superpowers/specs/2026-07-26-media-plane-architecture.md` §8's
  sequencing note: RTMP was kept on the working old path until every other
  kind, and the registry reconciliation it depends on, was proven).
  - New `media_plane::ingress::ListenDriver::driver`/`driver_mut`/
    `reap_if_terminal` (in `media-plane`, additive): RTMP's `Listener::Session`
    is fed already-parsed-and-replied-to `rtmp_runtime::server::ServerEvent`s
    (`Stage::In<'a> = &'a [ServerEvent]`, not `&'a [u8]` — see
    `source::rtmp`'s module doc for why `AsyncRtmpServer`/`RtmpConnection`
    make that the honest shape), so `ListenDriver::feed`'s `&[u8]`-pinned
    convenience wrapper doesn't fit. These three accessors let a driving loop
    reassemble the same feed -> observe -> reap sequence for any `Stage::In`
    shape.
  - `source::rtmp::RtmpRoute` (replaces `RtmpSource`) implements
    `media_plane::ingress::Listener`: `AsyncRtmpServer::accept()` (blocking-
    async, no `try_accept`) is bridged into `Listener::poll_accept`'s
    non-blocking contract by an accept-pump task, spawned once alongside the
    bind-once listen socket, that loops `accept().await` and sends each
    `RtmpConnection` into a bounded `mpsc` channel; `poll_accept` drains it
    with `try_recv()`.
  - New `source::rtmp::run_rtmp`: a `ListenDriver`-backed loop that admits and
    drives up to `max_sessions` publishers **concurrently** (`FuturesUnordered`
    over one read task per admitted session), fixing a real, previously-only-
    mitigated defect — `supervise` awaited `RtmpSource::connect()`
    *sequentially* against the bind-once listener, so a publisher that
    completed the handshake and then went idle wedged the entire route, never
    accepting another publisher (#738 T11b review, Critical). One stalled
    publisher no longer blocks another (see `second_publisher_is_served_while_first_is_stalled_at_handshake`).
  - Preserved exactly: bind-once/reuse-forever (via `tokio::sync::OnceCell`,
    shared across every `run_rtmp` attempt), `Established` gating on the
    first `DemuxEvent::Sample` rather than the first `TrackAdded` (FLV has no
    `TracksResolved`; leans on `transmux::flv_stream`'s Annex E ordering
    assumption, exactly as `SessionEvent::Established`'s own doc prescribes
    for RTMP), the first sample never being dropped (buffered, then
    re-emitted immediately after the `NewProgram`/`Established` pair), and
    `IngestTimeouts` still bounding every read.
  - RTMP publishes under `SPTS_PROGRAM_ID` (`ProgramId(0)`) like every other
    single-program driver-backed source; MPTS is task 6, out of scope here.
  - Why RTMP *can* implement `Listener` where SRT's listener mode explicitly
    cannot (see `source::srt`'s "Why listener mode is not a `Listener` yet"):
    `AsyncRtmpServer::accept` takes `&self` (shareable via `Arc`, no `Mutex`
    needed) and each accepted connection owns its own `TcpStream` — SRT's
    blockers (a `&mut self` accept, one shared `UdpSocket` across the
    listener and every connection) are specific to `srt-runtime`'s current
    API, not a general objection to a push source using `Listener`.
  - `crate::pipeline`'s `SampleSource for RtmpSession` impl and
    `crate::origin::supervisor`'s `SourceConnector for RtmpSource` impl are
    deleted (RTMP no longer implements either). `SourceConnector`/`supervise`/
    `run_pipeline` themselves are unchanged — `InputSpec::Custom` still uses
    them (task 5 removes them, once `Custom` is the only remaining user).

### Changed (BREAKING, in progress — plan step 5b)
- **Ported the three outputs (LL-HLS, DASH, LL-DASH) and the shared
  init/segment/part resource route onto `media_plane::egress::ServedEgress`
  behind one axum adapter**, and **deleted `crate::store` (`MediaStore`,
  `HealthState`)** — the module was a re-export of `ll_hls_runtime::server`
  types Step 4 replaced with the sans-IO `LlHlsOrigin`/`Trunk` design, and
  multimux has not compiled since. This unblocks the whole workspace: it has
  not built since Step 4 deleted `MediaStore`.
  - New `crate::route::RouteHandle` replaces `MediaStore` as the shared
    per-stream state: a `media_plane::Trunk`, the `LlHlsOrigin` over it
    (serves every output's init/segment/part bytes and LL-HLS's own
    playlist), a small `Trunk`-drained `DashState` (track specs + created-at
    + closed-segment window — the only things no `Trunk` ring holds), and a
    new `crate::route::HealthState` (route up/down; distinct from
    `media_plane::ingress::HealthState`, which is generic over one ingest
    session's own connector error type and cannot give one route's
    homogeneous live/down status). Same public method surface as the deleted
    `MediaStore` (`set_init`/`init_bytes`/`set_track_specs`/`track_specs`/
    `add_part`/`add_segment`/`window_segments`/`health`/`set_health`) so
    `crate::pipeline::run_pipeline`/`crate::origin::supervisor::supervise`
    needed only a type-rename, not a rewrite.
  - New `crate::http` module: the **one** axum adapter every route goes
    through — `resolve_blocking` (the caller-driven blocking-reload wait
    loop `ll_hls_runtime::server`'s own module doc sketches, generalised to
    any `ServedEgress`) and `into_response` (`EgressResponse` -> HTTP
    response, `Await`/`NotFound`/`BadRequest` mapped once, not per output).
    `crate::output::dash`/`crate::output::ll_dash` now implement
    `ServedEgress` too (`Request = ()`, `Body = String`) purely so their
    manifest routes go through the same adapter as LL-HLS, even though
    neither ever answers `Await`.
  - `crate::origin::resource`'s shared `/:file` route now resolves through
    `LlHlsOrigin::resolve` (`LlHlsRequest::Resource`) instead of the deleted
    `MediaStore::resolve_resource`; the issue #721 chunked-transfer
    in-progress-segment path is unchanged in shape, re-fetching parts via
    the same adapter.
  - **Fix #776**: `render_mpd`/`render_ll_dash_mpd` took `specs.remove(0)`
    unconditionally, so a track set whose first elementary stream is an
    opaque `CodecConfig::Data`/`Subtitle` track (teletext, DSM-CC, SCTE-35 —
    routine in a real DVB multiplex) made `DashPackager`/`LlDashPackager`
    reject the `Media` and the whole DASH/LL-DASH route return a
    **permanent 503**. New `crate::output::dash::select_representable_track`
    selects the first track (preferring a video-shaped codec, then any
    other) that actually trial-packages successfully through the real
    `DashPackager` — reusing its codec-support decision rather than
    re-deriving it — so a representable track behind an opaque one is no
    longer starved. Only a track set with genuinely no representable track
    is still a 503.
  - The two RFC 8216bis behaviours that shipped as multimux 0.2.1 (a
    preload-hinted part blocks until produced rather than 404ing) and 0.2.2
    (a just-closed segment's final part still serves) now fall out of the
    `Trunk`'s live-part log for free (segment close deliberately never
    evicts parts — see `media-plane`'s own module doc) — both are asserted
    directly in `crate::origin::resource`'s own tests, not merely assumed to
    still hold.
  - Fixed two pre-existing, unrelated defects the first successful
    `cargo test --workspace`/`cargo clippy --workspace --all-targets` since
    Step 4 surfaced (not caused by this port): `ll-hls-runtime`'s own
    `LlHlsOrigin` test helpers and two of its examples
    (`client_stepping`/`origin_playlist`) called `Trunk::writer()` (the
    samples+events writer) instead of `Trunk::segment_writer()` for
    segment/part publishing — a stale call from before Step 4's
    `SegmentWriter` split that never compiled since; and multimux's
    `AuthSpec::to_credentials` had gone dead (its only call site was the
    per-route ingest wiring Step 5a rounds 2/3 replaced with a
    `tracing::error!` stub for every non-`rtmp` input), now `#[allow(dead_code)]`
    with its reason recorded rather than deleted, since the (tested) logic
    is still exactly what that wiring will need once it lands.
  - **Not fixed, reported**: `multimux/tests/rtsp_ingest.rs` has not
    compiled since Step 5a round 2 ported `crate::source::rtsp` off
    `RtspSource`/`SourceConnector` onto `run_rtsp`/`IngestDriver` — the test
    file was never updated and still imports the deleted `RtspSource` (and
    references a `Sample::flags` field the media-plane step 2c PTS/DTS
    refactor also removed independently). Out of this step's scope (RTSP
    ingest wiring is a later step's job, not the output port); every other
    target in the workspace builds and passes.

### Changed (BREAKING, in progress — plan step 5a, round 3)
- **Ported `hls_pull`, `dash_pull` and `smooth_pull` onto the plane's ingress
  traits**, on the back of `media-plane`'s round-3 `IngestSession` change
  (relaxed `Stage::In` + associated `Request` — see that crate's CHANGELOG
  for the trait diff and the reasoning). Round 2 deliberately did **not**
  port these three because contorting them into the then-current trait would
  have produced a session whose `Stage::feed` is never called; the trait now
  expresses what they actually do, so the port is honest rather than a
  workaround.
  - `HlsPullSource`/`HlsPullSession` → `HlsPullRoute`/`HlsPullDialer`/
    `HlsIngestSession` + `run_hls_pull`. **Now wraps the sans-IO
    `ll_hls_runtime::client::LlHlsClient` directly, not `TokioClient`.**
    `TokioClient` owns its own `reqwest` fetch loop internally, so there was
    nothing for `feed`/`poll_transmit` to drive; `LlHlsClient` is the sans-IO
    core `TokioClient` itself wraps. This module is now the *other* adapter
    over the same engine — all LL-HLS logic (reload scheduling, part/segment
    dedup, fMP4 and issue-#760 classic-TS demux) still lives entirely in
    `ll-hls-runtime`. `Request = ll_hls_runtime::client::Action`;
    `In<'a> = (HlsFetchId, &'a [u8])`, where `HlsFetchId::{Playlist,
    Resource(ResourceId)}` is this module's own correlation identity.
  - `DashPullSource`/`DashPullSession` → `DashPullRoute`/`DashPullDialer`/
    `DashIngestSession` + `run_dash_pull`. `Request = DashAction`;
    `In<'a> = (DashResourceId, &'a [u8])`.
  - `SmoothPullSource`/`SmoothPullSession` → `SmoothPullRoute`/
    `SmoothPullDialer`/`SmoothIngestSession` + `run_smooth_pull`.
    `Request = SmoothAction`; `In<'a> = (SmoothResourceId, &'a [u8])`.
  - **`dash_pull`'s in-read-path sleep is gone.** `maybe_refresh_mpd` buried
    a wall-clock `Instant::elapsed` + `tokio::time::sleep` inside what was
    nominally a "compute the next samples" step — a sans-IO session that
    sleeps internally is not sans-IO. The live-MPD refresh now goes through
    `Stage::next_deadline`/`on_deadline` (an absolute `Timestamp` on the
    driver's clock, exactly like `HandshakePolicy::establish_by`), and
    `run_dash_pull`'s own loop is the only place a clock is read or a sleep
    awaited. `smooth_pull`'s identical `maybe_refresh_manifest` sleep got the
    same treatment.
  - **`dash_pull`'s three pieces of per-Representation state, judged
    individually** (round-2 flagged them as possible `Trunk` duplication;
    all three are kept, with reasons recorded in the module doc):
    - `RepState::init_bytes` — **kept.** Genuinely per-source parsing state:
      the `Trunk` stores decoded `Sample`s, never raw container bytes, so
      there is nothing to duplicate. Re-concatenating the cached init onto
      every `moof`+`mdat` media segment is a structural requirement of DASH's
      own wire format (`Fmp4Demux::unpackage` needs the `moov` in the same
      buffer), not a cache of plane state.
    - `RepState::plan` — **kept.** Fetch *scheduling* state (what to request
      next), a concept the `Trunk` does not have at all — it only ever sees
      samples after they arrive.
    - `RepState::last_number` — **kept.** The high-water mark that stops a
      live-MPD refresh re-enqueueing an already-planned segment number;
      again a fact about *pending fetches*, recorded nowhere else in the
      pipeline.
  - **In-flight fetches are bounded.** New `source::MAX_INFLIGHT_FETCHES`
    (8): a pull session can hand back many `poll_transmit` requests in one
    drain (an LL-HLS playlist reload revealing a dozen available parts at
    once; a manifest refresh extending several Representations' plans
    simultaneously) with nothing in the session capping how many the driver
    launches concurrently. Each `run_*_pull` loop gates every `JoinSet::spawn`
    on that cap and queues the rest — this project has already shipped five
    unbounded-allocation vectors in remote-input-driven code, and an uncapped
    fan-out of open sockets per route is the same class of bug.
    `dash_pull`/`smooth_pull` additionally keep at most one fetch per
    Representation/StreamIndex outstanding (`in_flight`), preserving the
    pre-port per-round pacing.
  - `origin::serve_with_registry`'s `HlsPull`/`DashPull`/`SmoothPull` arms
    join the existing step-5a stub arm (an explicit `tracing::error!`)
    alongside `Rtsp`/`Rtp`/`TsUdp`/`TsHttp`/`Srt`, and their
    `SourceConnector`/`SampleSource` impls are removed. `rtmp` is now the
    only source still on the pre-5a `run_pipeline` path, which is therefore
    still load-bearing for exactly one input kind.
- New `MultimuxError::LlHls` variant wrapping `ll_hls_runtime::client::Error`
  (a malformed playlist, a demux failure, or a resource fed for an id the
  client never requested).

### Changed (BREAKING, in progress — plan step 5a, round 2)
- **Ported `ts_http` and `srt` onto the plane's ingress traits**, and
  **extracted the shared `source::ts_program::TsIngestSession`** — one copy
  of the `StreamingTsDemux` → `SessionEvent` translation (including the B5
  mid-stream `NewProgram` handling), now shared verbatim by `ts_udp`,
  `ts_http` and `srt`. Those three previously carried three near-identical
  ~60-line drain loops that had already drifted.
  - `TsHttpSource`/`TsHttpSession` → `TsHttpRoute`/`TsHttpDialer` +
    `open_stream`/`recv_and_feed`/`run_ts_http`.
  - `SrtSource`/`SrtSession` → `SrtRoute`/`SrtDialer` +
    `connect_caller`/`accept_listener`/`drive_socket`/`run_srt_caller`/
    `run_srt_listener_once`.
  - `ts_http` is the first ported source that produces **both**
    `HealthState::Ended` (a cleanly-finished HTTP body) and
    `HealthState::Failed` (a read stall) — the EOF≠error distinction step 3c
    made producible is now actually produced, and mutation-checked.
  - All 5 of `ts_http`'s Basic/Digest/Bearer/override/wrong-credential auth
    tests are preserved, retargeted at the new API.

### Findings from this round (design-level, not defects)
- **The segmenter gap is CLOSED** by `Trunk::segment_writer()`. Proven, not
  asserted: `source::ts_program`'s
  `a_segmenter_can_hold_a_segment_writer_while_ingest_holds_the_sample_writer`
  drives real muxed TS → `TsIngestSession` → `IngestDriver` (holding the
  `TrunkWriter`) → `SampleCursor` → a real `LlHlsSegmenter` → a
  `SegmentWriter` taken from the **same** `Trunk`, and asserts the segments
  land in `Trunk::last_closed_segment`/`segment_len`. It also asserts
  `trunk.writer().is_none()` so the test cannot silently degrade into "a
  `Trunk` nobody else was writing to". `MOVIE_TIMESCALE` is now a parameter
  of the segmenter component rather than a hardcoded `run_pipeline`
  constant, which is what makes it per-route-configurable at all; **which**
  component owns the segmenter is step 5b's call, since egress consumes
  segments.
- **The pull sources DO need a plane change** — this refutes round 1's
  answer ("a concrete per-source method suffices"). `ll-hls-runtime`
  *already* ships the request-addressing type 3c predicted: `LlHlsClient` is
  a sans-IO engine with `poll() -> Option<Action>`, `on_playlist(&[u8])`,
  `on_resource(ResourceId, &[u8])`, `on_error(Option<ResourceId>)`.
  The blocker is not the *request* side, which `poll_transmit` could be
  widened to carry — it is the **response** side: `Stage::feed(&[u8])` is a
  single, uncorrelated input, while a pull source has N in-flight requests
  whose responses must be routed back **by identity** (`ResourceId`) and
  arrive out of order. There is no honest way to express "these bytes are
  the response to `Part{msn:5,part:2}`" through `feed(&[u8], now)`.
  - **Minimum shape** (recorded, not implemented — it is a `media-plane`
    change with its own blast radius): relax `IngestSession`'s pin of
    `Stage::In` from `&'a [u8]` to the implementor's choice, and add an
    associated request type:
    ```rust
    pub trait IngestSession: for<'a> Stage<Out = SessionEvent> + Send {
        type Request: Send;
        fn poll_transmit(&mut self) -> Option<Self::Request>;
    }
    ```
    Stream sources keep `In<'a> = &'a [u8]`, `Request = Bytes` — no
    behaviour change. A pull source sets `In<'a> = (ResourceId, &'a [u8])`,
    `Request = Action`. `IngestDriver::feed` becomes
    `feed(&mut self, input: S::In<'_>, now)`, which is still fully generic.
    Associated types cannot have defaults on stable, so every implementor
    gains one line (`type Request = Bytes;`).
  - `hls_pull`/`dash_pull`/`smooth_pull` are therefore **deliberately not
    ported**. Contorting them into the current trait would mean a session
    whose `Stage::feed` is never called (all real input arriving through
    out-of-band `on_resource` calls made by the driver), i.e. a type that
    lies about the contract it implements.
  - Separately, `dash_pull` holds three pieces of state a segment store
    would duplicate (`RepState::init_bytes`, re-concatenated onto every
    segment; `plan`; `last_number`) and buries a wall-clock
    `Instant::elapsed` + `tokio::time::sleep` inside its read path
    (`maybe_refresh_mpd`) — a second, independent obstacle to a sans-IO
    port, which wants `next_deadline`/`on_deadline` instead.
- **`rtmp` and `srt`-listener: scoped estimate, not a half-port.**
  - **RTMP is genuinely cheap and worth doing.** `rtmp_runtime::server::ServerSession`
    is *already* exactly the right sans-IO shape:
    `handle_data(&[u8]) -> Result<(Vec<u8>, Vec<ServerEvent>)>` — bytes in,
    (reply bytes, events) out, buffering partial handshakes/chunks
    internally. That maps onto `Stage::feed` + `poll` + `poll_transmit` with
    no new machinery, and `rtmp_runtime::io` is a ~246-line adapter (half
    tests) that would mostly disappear. `AsyncRtmpServer::accept()` is
    `&self` (no `Mutex` needed) and a *pure* TCP accept exchanging zero
    protocol bytes. **Estimate: the session half is ~1 day** (close to a
    transcription of `RtmpConnection::next_events`). **The `Listener` half
    needs one small upstream addition** — a non-blocking
    `AsyncRtmpServer::poll_accept()` (a `TcpListener::poll_accept` wrapper,
    a few lines in `rtmp-runtime`), after which `Listener{max_sessions}` +
    `ListenDriver` fit with no further redesign. Total ≈ 1.5–2 days.
  - **SRT-listener is substantially harder and should be sequenced after a
    `srt-runtime` change.** `SrtListener::accept` is a blocking `.await`
    only (no `poll_accept`/`try_accept`) and takes `&mut self`; more
    fundamentally the listener and *every* accepted connection share one
    `UdpSocket` (`drain_completed` hands each new connection an
    `Arc::clone`), so "accept another while N are live" is a demultiplexing
    responsibility **inside `srt-runtime`**, not something `multimux` can
    arrange. `srt-runtime` does ship a full sans-IO core
    (`CallerHandshake`/`ListenerHandshake`/`arq`/`tsbpd`/`livecc`) but hides
    it behind a private `Driver` task; `SrtSocket` is only a pair of `mpsc`
    channels, so there is **no public "feed a datagram in, get a payload
    out" connection type**. **Estimate: ~3–5 days in `srt-runtime`**
    (expose a sans-IO connection + a pollable listener owning the shared
    socket demux), then ~1 day in `multimux`. Until then `srt`-listener
    keeps today's accept-one-serially semantics via
    `run_srt_listener_once`, which is documented rather than disguised.

### Changed (BREAKING, in progress — plan step 5a)
- **Ported `rtsp`, `rtp_udp`, and `ts_udp` onto `media_plane::ingress`'s
  `Dialer`/`IngestSession`/`IngestDriver`** (plan step 5, "port the 9 ingest
  sources" — `docs/superpowers/plans/2026-07-26-media-plane-implementation.md`):
  - `RtspSource`/`RtspSession` → `RtspRoute`/`RtspDialer`/`RtspIngestSession`
    + `run_rtsp`. `RtspDialer::dial` performs **no I/O** — it wraps
    `rtsp_runtime::client::ClientSession` (already sans-IO) directly, so the
    whole DESCRIBE→SETUP(×N)→PLAY handshake completes through the ordinary
    `poll_transmit`/`feed` pump, confirming `media_plane::ingress`'s central
    design bet for a protocol with a pre-existing sans-IO engine. `rtsps://`
    (TLS) is not yet wired into `run_rtsp`'s driver loop (scope cut, not a
    design gap — see the module doc).
  - `TsUdpSource`/`TsUdpSession` → `TsUdpRoute`/`TsUdpDialer`/`TsUdpIngestSession`
    + `run_ts_udp`. Fixes issue #774's silent-drop of a `DemuxEvent::TrackAdded`
    declared after the initial PMT resolution: it now mints a **new**
    `ProgramId` (media-plane finding B5) instead of being logged and
    dropped.
  - `RtpUdpSource`/`RtpUdpSession` → `RtpUdpRoute`/`RtpUdpDialer`/`RtpUdpIngestSession`
    + `run_rtp_udp`.
  - All three publish raw samples straight into a `media_plane::Trunk` via
    `IngestDriver`, replacing their own hand-rolled demux-drain loops.
  - **Not yet wired into `origin::serve_with_registry`/`origin::supervisor::supervise`**:
    that loop is built on `MediaStore`/`HealthState`, which plan step 4
    deleted from `ll-hls-runtime` (the crate does not currently build — see
    the 4 `ll_hls_runtime::server::{HealthState,MediaStore,PlaylistOutcome,
    ResourceOutcome,media_playlist_m3u8}` import errors, all pre-existing
    and unrelated to this change) — rewiring these three routes needs step
    5b's `Trunk`-backed replacement, not just a source rename; the affected
    `InputSpec` match arms are stubbed with a clear "not yet wired" log line
    rather than left silently referencing removed types.
  - **Not ported** (superseded by round 2 above, which added `ts_http` and
    `srt`): `rtmp`, `hls_pull`, `dash_pull`, `smooth_pull` remain on the
    pre-5a `SampleSource`/`run_pipeline`/`SourceConnector` path, which stays
    in place (`crate::pipeline`/`crate::origin::supervisor`) for exactly
    those four. See "Findings from this round" for why each is deferred.
  - `crate::pipeline::SampleSource`/`run_pipeline` and
    `crate::origin::supervisor::SourceConnector` are **not** deleted this
    pass (still load-bearing for the six not-yet-ported sources); only the
    three ported sources' `impl`s were removed from them.

### Fixed
- **Cleared this crate's share of the latest-stable clippy canary** (issue
  #770 — the non-blocking `clippy (latest stable)` CI job, which had been
  failing on `main` unnoticed across many merges). Both changes are
  behaviour-preserving; no `#[allow]` was added.
  - `source::rtsp::RtspClient` (a private enum) now boxes **both** its
    `Plain` and `Tls` variants (`clippy::large_enum_variant`). The unboxed
    TLS variant carried rustls connection state at ~1472 bytes against the
    plain client's ~408, so every `RtspClient` — and the `RtspSession`
    embedding it — was sized for TLS even on a plain `rtsp://` connect.
    Boxing only the larger variant merely flips the lint onto the other one,
    so both are boxed and the enum is now pointer-sized. The single
    allocation happens once per connect, never on the per-packet
    `recv_interleaved` path.
  - `source::sdp::parse_sdp_tracks` derives its 1-based `track_id` from the
    media-order iterator instead of a hand-rolled counter
    (`clippy::explicit_counter_loop`). The interleaved `channel` keeps its
    own explicit `saturating_add(CHANNEL_STEP)` stepping — it advances by 2,
    not 1, and the saturating behaviour at the `u8` ceiling is deliberate.

## [0.4.0] - 2026-07-26

### Added
- **RTMP push ingest input `InputSpec::Rtmp`** (issue #738, via
  `rtmp-runtime`'s sans-IO ingest server + `transmux::StreamingFlvDemux`):
  a route can now accept an inbound RTMP publisher (`ffmpeg`/OBS-class
  encoders) instead of only pulling from a source — `RtmpSource` binds its
  `listen` address once and reuses it across reconnects, accepts a
  publisher, and drives its FLV byte stream through the same
  segmenter/`MediaStore` pipeline every other input uses. Optional `app`/
  `stream_key` gate which publishers are accepted.
- **`HlsPullSource` now ingests classic MPEG-TS-segment HLS** (issue #760,
  via `ll-hls-runtime` 0.1.x's new `LlHlsClient` TS routing): pulling a
  legacy/IPTV origin whose Media Playlist carries no `EXT-X-MAP` (whole
  `.ts` segments, no init resource) now works end to end — `connect()`
  recovers real `TrackSpec`s from the client's synthesized `Output::Init`
  and `next_samples()` yields every real access unit, with no TS-specific
  code needed in this crate at all.
- **DASH-pull ingest input `InputSpec::DashPull`** (issue #758, via
  `transmux`'s hand-rolled MPD parser, `transmux::dash_parse`): a route can
  now pull a remote MPEG-DASH presentation — fetch + parse the MPD, resolve
  each selected Representation's `SegmentTemplate`/`SegmentTimeline`
  init+media segment URLs, and demux the fetched fMP4/CMAF bytes via
  `transmux::Fmp4Demux` (each media segment concatenated onto its
  Representation's cached init bytes, matching `ll-hls-runtime`'s own
  CMAF-part demux pattern), remapping each Representation's local track_id
  to a session-wide unique id. Supports `$Number$`/`$Time$` addressing, fMP4,
  and both static and dynamic (live, MPD-refresh) presentations;
  `SegmentList`/`SegmentBase` addressing is deferred. Every network step is
  bounded by `IngestTimeouts`, so a stalled/unreachable DASH origin cannot
  wedge the route.
- **Smooth-pull ingest input `InputSpec::SmoothPull`** (issue #759, via
  `transmux`'s hand-rolled MS-SSTR client-Manifest parser,
  `transmux::smooth_parse`): a route can now pull a remote Microsoft Smooth
  Streaming presentation — fetch + parse the client Manifest, resolve each
  `StreamIndex`'s fragment-URL template, and demux the fetched fragments via
  `transmux::Fmp4Demux`. Smooth carries no bootstrapping init segment, so
  `SmoothPullSource` synthesizes one per stream from
  `QualityLevel@CodecPrivateData` (`track_spec_from_quality_level` +
  `build_init_segment`), discovering and matching each stream's wire
  `track_id` from its first fragment's `tfhd` (no `moov` to read one from,
  unlike DASH) and remapping it to a session-wide unique id. Supports
  static and dynamic (live, manifest-refresh) presentations. Every network
  step is bounded by `IngestTimeouts`, every expected track is resolved
  before the route starts, and a PlayReady/PIFF sample-encrypted source
  (`<Protection>` manifest element, or CENC/PIFF sample-encryption boxes in
  a fragment) fails with a clear typed `MultimuxError::Encrypted` instead of
  silently demuxing garbage — decrypting Smooth-protected content is out of
  scope.
- **SRT ingest input `InputSpec::Srt`** (issue #739, via `srt-runtime`'s
  real-socket `SrtListener`/`SrtSocket` adapter): a route can now ingest an
  SRT-carried MPEG-2 Transport Stream in either listener mode (binds once
  and accepts inbound Callers, reused across reconnects — like
  `InputSpec::Rtmp`'s push pattern) or caller mode (dials out fresh on every
  reconnect). The track set comes from the stream's own in-band PMT via
  `transmux::StreamingTsDemux`, exactly like `InputSpec::TsUdp`. Encrypted
  SRT is out of scope (no passphrase field).

## [0.3.1] - 2026-07-21

### Changed
- **True chunked-transfer LL-DASH** (issue #721): `LlDashOutput`'s
  `manifest-ll.mpd` now renders a real chunked-CMAF MPD via
  `transmux::LlDashPackager` — a whole-segment `SegmentTemplate` (the same
  `seg-{track}-{seq}.m4s` addressing `manifest.mpd` uses) with a genuinely
  non-zero `availabilityTimeOffset`/`availabilityTimeComplete="false"` —
  replacing the previous discrete-parts-signalling fallback (which
  re-addressed `part-*.m4s` files directly and could only claim an honest
  `availabilityTimeOffset="0"`). The shared origin resource route now serves
  a not-yet-closed segment over **HTTP chunked transfer-encoding**,
  streaming the store's live parts as they land and completing once the
  segment closes; a closed segment is served exactly as before (whole
  bytes, `Content-Length`). Because whole closed segments stay in the
  store's window, `manifest-ll.mpd` now also advertises a real
  `timeShiftBufferDepth`. Validated against a real headless dash.js
  low-latency player (`multimux/tests/lldash_dashjs.rs`, vendored
  `dash.all.min.js` 5.2.0 under `multimux/tests/assets/`): real playback
  advances past 1.8s with measured live latency below the 1s segment
  target, proving genuine chunked (not whole-segment) availability.

## [0.3.0] - 2026-07-21

### Added
- **External scheme plugin registry** (issue #663): a third-party crate can
  now add a new input, output, or output-auth scheme to the multimux origin
  **without editing multimux**, wired purely via config JSON. Built-ins
  (RTSP/RTP/TS-UDP/TS-HTTP/HLS-pull inputs; LL-HLS/DASH/LL-DASH outputs;
  Basic/Digest/Bearer/Forwarded output-auth) are unchanged — the typed,
  validated fast path. Extension is additive:
  - New `Custom { type_tag, params }` variants on `config::InputSpec` (JSON
    `{ "type": "custom", "type_tag": "...", "params": { ... } }`),
    `output::OutputKind` (JSON `{ "custom": { "type_tag": "...", "params":
    { ... } } }` — not internally tagged like the other two, since the other
    `OutputKind` variants are plain strings), and `config::OutputAuthSpec`
    (JSON `{ "scheme": "custom", "type_tag": "...", "params": { ... } }`).
    `params` is an opaque `serde_json::Value`, always structurally valid at
    `Config::validate` time — the registered factory validates it, at
    route-build time. Every `Custom` variant's hand-written `Debug` shows
    `type_tag` but always redacts `params` as `"<params>"` (it may carry an
    external scheme's credentials).
  - A new `registry::SchemeRegistry` — built by the embedding application,
    never by multimux itself — mapping each `type_tag` to a factory closure
    that builds the real thing from the opaque `params`: `register_input`/
    `register_output`/`register_auth` (and their `input`/`output`/`auth`
    lookups). `InputFactory` closures construct their own concrete
    `SourceConnector` and spawn `supervise` themselves (returning its
    `JoinHandle`) rather than returning a connector — `SourceConnector` is
    not object-safe, so this is how a factory erases the connector type;
    `OutputFactory`/`AuthFactory` return `Arc<dyn output::Output>`/
    `broadcast_auth::Verifier` directly (both already concrete/object-safe).
  - `origin::serve_with_registry(config, registry)` — `origin::serve(config)`
    is now `serve_with_registry(config, SchemeRegistry::new())`. An
    unregistered `Custom` `type_tag` fails route setup with the new
    `MultimuxError::UnknownScheme { kind, tag }` (`kind` is `"input"`,
    `"output"`, or `"auth"`) rather than panicking or silently no-opping.
  - New re-exports at the crate root for external factory authors:
    `SchemeRegistry`, `InputCtx`/`OutputCtx`/`AuthCtx`,
    `InputFactory`/`OutputFactory`/`AuthFactory`, `serve`/
    `serve_with_registry`, `supervise`/`SourceConnector`/`Backoff`,
    `Source`, `MediaStore`, `Output`, and the `broadcast_auth` crate itself
    (so a registered `AuthFactory` can build a `Verifier` without an
    external crate needing its own direct dependency on `broadcast-auth`).
  - New example `examples/custom_scheme.rs`: registers a custom input
    scheme with zero multimux edits.

### Changed (breaking)
- **`output::OutputKind` no longer derives `Copy`/`PartialEq`/`Eq`/`Hash`**
  (only `Debug`/`Clone`/`Deserialize`/`Serialize` remain): its new `Custom`
  variant carries a `serde_json::Value`, which is `Clone` but not `Copy`.
  Compare `OutputKind` values via `.name()` or `matches!` instead of `==`.
  `OutputKind::name()`'s return type changed from `&'static str` to `&str`
  (`Custom` labels itself by its own `type_tag`, borrowed from `self`).

### Added
- **`OutputAuthSpec::Forwarded` — reverse-proxy forwarded-auth output-auth
  scheme** (issue #663 extensibility wave part 1, built on
  `broadcast_auth::Verifier::forwarded`): configures the shared output-auth
  gate to trust a fronting reverse proxy that has already authenticated the
  caller, rather than checking a Basic/Digest/Bearer credential itself.
  JSON: `{ "scheme": "forwarded", "user_header": "X-Forwarded-User",
  "forwarded_for_header": "X-Forwarded-For" }` — both fields optional,
  defaulting to `X-Forwarded-User`/`Some("X-Forwarded-For")`; set
  `forwarded_for_header: null` to disable reading it. A request is allowed
  iff `user_header` is present and non-empty; `forwarded_for_header`, if
  set, is read for tracing/observability only — no trust decision is made
  from it. **Safe ONLY behind a trusted reverse proxy that strips any
  client-supplied copies of both headers before forwarding** — see
  `OutputAuthSpec::Forwarded`'s doc comment. `output_auth_gate` now builds a
  `broadcast_auth::RequestContext` carrying every request header (not just
  `Authorization`) plus the transport peer address (via
  `into_make_service_with_connect_info`, wired in `serve`), so any
  `Verifier` scheme — this one included — can see beyond `Authorization`.
- **`InputSpec`/`AuthSpec`/`OutputAuthSpec`/`output::OutputKind` are now
  `#[non_exhaustive]`** (issue #663 extensibility wave part 1): a future
  ingest transport, client-auth scheme, output-auth scheme, or delivery
  protocol can be added later without it being a breaking change for
  external matches on these types.

### Changed (breaking)
- **`OutputAuthSpec::to_credentials` replaced by
  `OutputAuthSpec::build_verifier(realm)`** (`pub(crate)`, so only affects
  this crate's own `serve`): returns the configured
  `broadcast_auth::Verifier` directly rather than a `Credentials` value —
  needed because `Forwarded` has no `Credentials` mapping at all (no
  username/password/token, no challenge/response round-trip).

### Added
- **Shared output auth** (issue #663 "shared output auth",
  `docs/history/specs/2026-07-18-multimux-hub-design.md`): one
  Basic/Digest/Bearer credential can now gate **every** media output route
  (`/{stream}/…` — manifests and init/segment/part bytes alike, across every
  configured route, e.g. 40 cameras under `/camN/index.m3u8`) via a new
  `Config::output_auth` (`config::OutputAuthSpec`, JSON tagged on `scheme`:
  `{ "scheme": "basic"|"digest"|"bearer", ... }`). Independent of, and
  unrelated to, each route's own ingest auth (`config::AuthSpec`/URL
  userinfo) — one output credential guards the whole origin regardless of how
  differently each camera authenticates upstream. Built on the new
  `broadcast_auth::Verifier` (the server-side challenge+verify half,
  promoted out of `testutil`'s test-only mock — see that crate's changelog).
  Missing/wrong credentials get `401` + `WWW-Authenticate` (Basic/Digest
  challenge, or the bare `Bearer` token for Bearer); `output_auth: None` (the
  default) leaves every route open, unchanged from pre-#663 behaviour.
  **Ops endpoints (`/healthz`/`/readyz`/`/metrics`) are never gated** — load
  balancer probes and metrics scraping stay open regardless of
  `output_auth`. CORS/`Cache-Control` headers still apply to a `401`
  response from this gate (needed for a cross-origin browser client to see
  the status/challenge at all, not just a successful response).
- **Configurable `playlist_name`** (issue #663 "configurable
  `playlist_name`"): a new `Config::playlist_name` (default `"media.m3u8"`)
  names the LL-HLS media playlist filename served at
  `/{stream}/{playlist_name}`; `master.m3u8`'s `#EXT-X-STREAM-INF` reference
  follows suit (`output::llhls::LlHlsOutput::new`). Validated non-empty,
  `.m3u8`-suffixed, slash-free, and not `"master.m3u8"` (which would collide
  with the fixed master-playlist route). `master.m3u8`'s own name is not
  configurable; DASH's `manifest.mpd` is unaffected. Breaking (internal):
  `LlHlsOutput` is no longer a unit struct — use `LlHlsOutput::default()` (or
  `OutputKind::build()`) for the pre-existing `/media.m3u8` behaviour, or
  `LlHlsOutput::new(name)`/`OutputKind::build_with_playlist_name(name)` for a
  configured name; `output::llhls::{master_playlist, media_playlist}` are
  narrowed from `pub` to `pub(crate)` (their `State` type changed shape, and
  nothing outside this crate called them directly). Depends on
  `ll_hls_runtime::server::master_playlist_m3u8` now taking the media
  playlist's filename as an argument (see that crate's changelog).
- **RTSP config-auth (`with_auth`) Digest coverage against a real server**
  (the gap flagged in the client-auth story): a new loopback test drives
  `source::rtsp::RtspSource` with config-supplied (not URL-userinfo) Digest
  credentials against a mock server verified by the real
  `broadcast_auth::Verifier`, proving the `with_auth` -> `ClientSession`
  wiring end-to-end (success and wrong-password cases), mirroring
  `rtsp-runtime/tests/io_loopback.rs::digest_auth_over_loopback`.
- **Config-supplied + Bearer credentials, finishing client-side
  multi-scheme auth** (issue #663 — completes the P3c "Shared auth layer"
  story): `InputSpec::Rtsp`/`TsHttp`/`HlsPull` each gained an optional
  `auth` field (`config::AuthSpec` — either `{ username, password }` or
  `{ bearer_token }`), config-parseable via `--config <FILE>`. A Bearer
  token has no URL-userinfo form, so this is the *only* way to supply one;
  when both a config `auth` and URL userinfo are present, config wins
  (`source::http_auth::resolve_credentials`, now used by `RtspSource`,
  `TsHttpSource`, and `HlsPullSource` alike, each via a new
  `with_auth(Option<Credentials>)` builder mirroring `with_timeouts`).
  `AuthSpec`'s `Debug` redacts both `password` and `bearer_token`;
  `Config::validate` rejects an empty `username`/`bearer_token` (an empty
  `password` is accepted — some devices genuinely use one). Every
  pre-existing config still parses unchanged (`#[serde(default)]`).
  - **Digest/Basic/Bearer now proven end-to-end**, not just unit-tested in
    isolation: a new test-only mock auth server (`testutil`, gated
    `#[cfg(test)]`) gates a real axum router behind any of the three
    schemes — Digest verification is a real, independent RFC 7616 §3.4.1
    computation (not a literal-string match), so a client with the wrong
    password genuinely gets rejected. `source::ts_http` and
    `source::hls_pull` each gained Basic/Digest/Bearer/wrong-credentials
    tests driving the real `TsHttpSource`/`HlsPullSource` against it, plus a
    `config_auth_overrides_wrong_url_userinfo` precedence test.
  - No change needed to answer Digest's re-challenge-on-every-request
    concern: `ll_hls_runtime::client::tokio_client::TokioClient` already
    caches its Digest `Authenticator` across requests (from P3c), and
    `TsHttpSource`'s streaming GET only ever makes one request per
    `connect()`, so there was nothing further to cache there.
- **DASH output alongside LL-HLS, from the same shared CMAF segments**
  (issue #663 P4 — `docs/history/specs/2026-07-18-multimux-hub-design.md`,
  "DASH output"): one ingested stream can now serve LL-HLS *and* MPEG-DASH
  simultaneously, both reading the exact same `MediaStore`-produced
  init/segment bytes (ingest-once, many-outputs — no per-output re-mux).
  - **The multi-output nest collision fix (the load-bearing refactor)**: two
    `Output`s each mounting their own `/:file` catch-all under the same
    `/{stream}` nest previously panicked axum. Fixed by splitting
    responsibilities: the `Output` trait's `router` method is now
    `manifest_routes` — each output contributes *only* its manifest
    route(s) (`master.m3u8`+`media.m3u8` for LL-HLS, `manifest.mpd` for
    DASH) — while the init/segment/part byte serving (`init-*.mp4`/
    `seg-*.m4s`/`part-*.m4s`, protocol-neutral since both outputs are
    fMP4/CMAF) moves to a new shared `origin::resource` route, mounted
    **once per stream** by `origin::router` (merging every output's
    manifest routes with the one shared resource route, then `nest`ing the
    merged router once — instead of nesting per-output). LL-HLS's URLs and
    behaviour (routes, blocking reload, `Cache-Control`/CORS policy) are
    unchanged; the shared `Cache-Control`/CORS middleware (generalized to
    treat `.mpd` the same as `.m3u8`) now lives at the origin level so it
    covers the shared resource route too.
  - `output::dash::DashOutput`: renders a live (`type="dynamic"`) MPD via
    `transmux::dash::DashPackager`, `$Number$`-addressed `SegmentTemplate`
    (not `$Time$`/`SegmentTimeline` — the store's `seg-{track}-{seq}.m4s`
    filenames are sequence-numbered, not time-addressed, so `$Number$` is
    the only mode whose URIs the shared resource route actually resolves),
    with `minimumUpdatePeriod`/`timeShiftBufferDepth`/
    `availabilityStartTime` derived from the store's target duration/window/
    construction time. Single-rendition model matching LL-HLS's own
    `DEFAULT_TRACK_ID` convention: the `Representation`'s `@id` is forced to
    `DEFAULT_TRACK_ID` regardless of the source's own track numbering, so
    `$RepresentationID$` substitution produces the same `init-1.mp4`/
    `seg-1-<N>.m4s` filenames LL-HLS already references. **True chunked-CMAF
    LL-DASH (`transmux::LlDashPackager`/`LlSegmenter`) is not implemented**
    — the store's `part-*.m4s` files are LL-HLS-shaped, not CMAF byte-range
    chunks; P4.2 below ships a signalled-MPD LL-DASH output addressing those
    existing parts instead, with true chunked transfer tracked as P4.3.
  - `ll_hls_runtime::server::MediaStore` gained the accessors a DASH
    renderer needs beyond LL-HLS's own bytes+timing: `set_track_specs`/
    `track_specs` (recorded once by `pipeline::run_pipeline` so DASH can
    build a real RFC 6381 `codecs` string), `window_segments` (a
    protocol-neutral snapshot of the closed-segment window), `created_at`
    (the live presentation's `availabilityStartTime` anchor); the previously
    crate-private `target_duration_secs`/`part_target_ms` accessors are now
    `pub` for the same cross-`Output` reason.
  - Config: `config::Route::outputs: Vec<output::OutputKind>` selects which
    protocol(s) to serve a route as (`"llhls"`/`"dash"`, per-route rather
    than a single global default — different routes may reasonably want
    different output sets), defaulting to LL-HLS only so every existing
    config is unaffected. `Config::validate` rejects an empty `outputs`
    list. `multimux-cli` gained `--outputs llhls,dash` (and the `--dash`
    shorthand for "both") on the single-route quick start.
- **LL-DASH output (low-latency DASH signalling)** (issue #663 P4.2 —
  `docs/history/specs/2026-07-18-multimux-hub-design.md`, "LL-DASH"): a
  new `output::ll_dash::LlDashOutput`/`OutputKind::LlDash` (`"ll_dash"`)
  renders `manifest-ll.mpd`, an LL-DASH-**signalled** MPD carrying
  `availabilityTimeOffset`, `<ServiceDescription><Latency target="…"/></ServiceDescription>`
  (ISO/IEC 23009-1 §5.13.2), and a `minimumUpdatePeriod` tuned to the part
  target — served at its own path (not a mode flag on `manifest.mpd`) so a
  route can enable `dash` (DVR) and `ll_dash` (live edge) together.
  - **Scope decision: discrete-parts signalling, not true chunked-transfer
    LL-DASH.** As flagged by P4's own follow-up note, the store's
    `part-*.m4s` files are LL-HLS-shaped (a whole extra fMP4 `moof`+`mdat`
    per part), not CMAF byte-range chunks within one in-progress segment —
    wiring `transmux::LlDashPackager`/`LlSegmenter` for *true* chunked
    delivery needs a second, chunk-shaped segmenter output, a larger lift
    than this story's scope. Instead, `LlDashOutput` re-addresses the
    **existing** parts: its `SegmentTemplate` uses `$Number$` addressing
    with `@duration` = the real part target (not the whole-segment target),
    `startNumber="0"`, and a media template that bakes the in-progress
    segment's sequence number in as literal text (refreshed on every
    fetch — the MPD is always `type="dynamic"`, never cached) around the
    real `$RepresentationID$`/`$Number$` tokens, so a real client's
    substitution produces exactly the `part-{track}-{seq}.{idx}.m4s`
    filenames the shared resource route already serves for `ll_hls`. This
    covers **only the live edge** (no `timeShiftBufferDepth` — an absent
    value is spec-honest "unknown", not a fabricated DVR window this
    origin cannot serve); pair with `dash`'s `manifest.mpd` for seek-back.
    `availabilityTimeOffset` is honestly `"0"`: a part is produced
    atomically (never partially available), so the low-latency win here
    comes from the small nominal segment(=part) duration, not partial
    delivery — reusing `transmux::LlDashPackager`'s `segment − chunk`
    formula would misrepresent that, so this module hand-rolls its own
    small `<ServiceDescription>`/`availabilityTimeOffset` XML injection
    instead. True chunked-transfer CMAF remains tracked as **P4.3**.
  - `ll_hls_runtime::server::MediaStore::latest_progress` (the in-progress
    segment's sequence number + live part count) is now `pub` (was
    `pub(crate)`) for the same cross-`Output` reason as `window_segments`/
    `track_specs` before it.
  - Config: `outputs: ["llhls", "dash", "ll_dash"]` is now accepted;
    `Config::validate`/serde behave the same as any other `OutputKind`
    (unknown tokens rejected, empty `outputs` rejected).
- **Generalized input model + UDP-family ingest** (issue #663 P3a —
  `docs/history/specs/2026-07-18-multimux-hub-design.md`, "Input
  adapters"): a route's ingest transport is now a tagged `config::InputSpec`
  (`Rtsp { url }` / `Rtp { addr, sdp, multicast_group }` / `TsUdp { addr,
  multicast_group }`, `#[serde(tag = "type", rename_all = "snake_case")]`),
  replacing the RTSP-only `Route::rtsp_url` field — a **breaking config
  change**: JSON routes now nest under `"input": { "type": "rtsp", "url":
  ... }` instead of a bare `"rtsp_url"` key. `origin::serve` dispatches each
  route to the matching `SourceConnector` with one `match` arm per
  `InputSpec` variant (kept monomorphized, not boxed, since each connector's
  `Source` associated type differs) — reconnect/backoff/health via
  `origin::supervisor::supervise` applies identically to every input kind.
  - `source::rtp_udp::RtpUdpSource` — raw RTP over UDP (uni/multicast, no
    RTSP control plane): binds a `tokio::net::UdpSocket` (+ optional
    multicast join via the new `source::udp::bind_udp` helper shared with
    `TsUdpSource`), parses the configured out-of-band SDP with the *same*
    `source::sdp::parse_sdp_tracks` RTSP already uses (no parallel SDP
    implementation), and depayloads with `transmux::RtpStreamDepacketiser`
    exactly as `source::rtsp::RtspSession` does. Since raw RTP/UDP has no
    RTSP interleaved-channel framing, incoming packets are routed to their
    track by RTP payload type (RFC 3550 §5.1) matched against each SDP
    media's declared payload type — `source::TrackInit` gained a
    `payload_type` field (populated identically for both the RTSP and raw-RTP
    ingest paths, since both share `parse_sdp_tracks`) and
    `source::sdp::load_sdp` loads an SDP body from either inline text or an
    `@path` file reference (re-read on every reconnect).
  - `source::ts_udp::TsUdpSource` — MPEG-2 Transport Stream over UDP
    (uni/multicast): binds the same shared UDP transport, then feeds
    datagrams to `transmux::StreamingTsDemux` (the same streaming demux core
    every other TS consumer in this workspace drives) until the in-band PMT
    resolves every declared track (bounded by a 10 s connect timeout) — the
    TS-over-UDP analogue of RTSP's DESCRIBE step — before the pipeline builds
    its segmenter.
  - No new codec/container parsing in multimux: both sources are transport
    (socket bind + multicast join) plus wiring over transmux's existing
    `RtpStreamDepacketiser`/`StreamingTsDemux`.
  - `Config::validate` now validates every route's `InputSpec` fields (RTSP
    scheme, UDP address parseability, multicast-group IP validity, RTP SDP
    non-empty/parseable) in addition to the existing duplicate-name/timing
    checks.
- **HTTP-based ingest: TS-over-HTTP + HLS-pull** (issue #663 P3c / #717 —
  `docs/history/specs/2026-07-18-multimux-hub-design.md`, "Input
  adapters" / "Shared auth layer"): two new `InputSpec` variants,
  `TsHttp { url }` and `HlsPull { url }`, both `http(s)://` URLs that may
  carry `user:pass@` userinfo (redacted in `Debug`, validated for scheme by
  `Config::validate`).
  - `source::ts_http::TsHttpSource` — MPEG-2 Transport Stream over a
    streaming HTTP GET (chunked/progressive `reqwest`, `stream` feature):
    reads response chunks into `transmux::StreamingTsDemux` until the
    in-band PMT resolves every declared track (mirrors `TsUdpSource`'s own
    connect-time PMT wait, bounded the same 10 s). Unlike UDP, the HTTP body
    stream *does* end — `next_samples` returns `Ok(None)` on end-of-stream,
    so `origin::supervisor::supervise` reconnects exactly as for any other
    source's EOF.
  - `source::hls_pull::HlsPullSource` — wraps
    `ll_hls_runtime::client::tokio_client::TokioClient` (the sans-IO LL-HLS
    playback client engine, driven over real HTTP) as a `SourceConnector`/
    `SampleSource`: `connect()` drives the client until its first
    `Output::Init`, recovering the pulled stream's `TrackSpec`s by feeding
    those init bytes through `transmux::Fmp4Demux` once (the *same* demuxer
    the client itself already uses internally — no hand-rolled `moov`
    parse); `next_samples()` relays `Output::Samples` straight through. No
    re-demuxing: the client's own `Fmp4Demux`-based decode is reused
    verbatim.
  - `source::http_auth` — shared auth glue for both HTTP sources: reqwest
    answers Basic/Bearer natively, but not Digest (RFC 7616), so
    `authenticated_get` sends once and, on a `401`, answers the
    `WWW-Authenticate` challenge via the new `broadcast-auth` crate (issue
    #663 P3b) before resending — the same shared `Credentials`/
    `Authenticator` model `rtsp-runtime` already uses. Credentials come from
    the ingest URL's userinfo (mirrors `source::rtsp`'s own handling,
    generalized to any URL).
  - `ll-hls-runtime`'s `client::tokio_client::TokioClient` was itself
    upgraded in lockstep to authenticate via `broadcast-auth` (Basic/Digest/
    Bearer, replacing its previous ad hoc Basic/Bearer-only `Auth` enum) —
    see `ll-hls-runtime`'s own changelog — so `HlsPullSource` gets Digest
    support for free rather than multimux re-implementing the challenge/
    response for the pull path.
  - No new codec/container parsing in multimux: `ts_http` is transport
    (streaming GET) plus `StreamingTsDemux`; `hls_pull` is a thin wrapper
    over `ll-hls-runtime`'s existing client engine + `Fmp4Demux`.

### Security
- **HTTP resource limits on the origin listener** (issue #663 P5, audit-
  concurrency #3): a new `origin::HttpLimits` (`request_timeout`,
  `max_concurrent_requests`, `max_request_body_bytes`) is applied to every
  route via `tower_http::timeout::TimeoutLayer` (default 10 s — comfortably
  above the 5 s LL-HLS blocking-reload cap, so an ordinary long-poll request
  is unaffected), `tower::limit::ConcurrencyLimitLayer` (default 4096), and
  `tower_http::limit::RequestBodyLimitLayer` (default 16 KiB — no legitimate
  request here carries a body). Configurable via the new
  `Config::request_timeout_secs`/`max_concurrent_requests`/
  `max_request_body_bytes`; `Config::validate` rejects a
  `request_timeout_secs` at or below the 5 s blocking-reload cap (it would
  cut off a legitimate blocking reload before the LL-HLS engine's own
  timeout ever gets to resolve or fall back). Defaults preserve every
  existing config/deployment's behaviour.
- **Configurable ingest connect/read timeouts** (issue #663 P5, audit-ingest
  #3): a new `source::IngestTimeouts { connect, read }` (default 10 s
  connect / 30 s read) is now threaded through every ingest source
  (`RtspSource`/`TsUdpSource`/`RtpUdpSource`/`TsHttpSource`/`HlsPullSource`,
  each via a `with_timeouts` builder), bounding both the initial
  connect/handshake step and every subsequent read so a source that never
  responds — or stops responding — surfaces a recoverable error for
  `origin::supervisor::supervise` to reconnect on, rather than hanging a
  route's ingest task forever. Configurable via the new
  `Config::ingest_connect_timeout_secs`/`ingest_read_timeout_secs` (applied
  uniformly to every route); `Config::validate` rejects a non-positive
  value. Defaults preserve every existing config's behaviour.
- **UDP ingest read-timeout** (issue #663 P5.2, audit-ingest #3):
  `source::rtp_udp::RtpUdpSource`/`source::ts_udp::TsUdpSource`'s
  `next_samples()` previously called `UdpSocket::recv` with no timeout — a
  source that stopped sending (dropped multicast feed, wedged encoder) left
  the read pending forever, so `origin::supervisor::supervise` never saw an
  error to reconnect on. Both sessions' per-datagram `recv` is now wrapped in
  `tokio::time::timeout(self.read_timeout, …)`; on expiry `next_samples()`
  returns the same recoverable `MultimuxError::Connect` the supervisor
  already reconnects on for every other read error. `RtpUdpSource` gained
  the `timeouts: IngestTimeouts` field + `with_timeouts` builder it was
  previously missing (mirroring `TsUdpSource`/`RtspSource`); no config or
  behaviour change for a healthy source (default read timeout unchanged at
  30 s).
  - **Deferred (documented, not implemented this pass)**: RTCP Sender
    Report -> wall-clock A/V sync (issue #663 P5.2, audit-ingest #9/#10) —
    `source::rtsp::route_channel` (the interleaved RTCP channel) and
    `source::rtp_udp::RtpUdpSource::connect` (the RTCP companion UDP port)
    each still discard/never bind RTCP; both carry a
    `// TODO(P5.3): RTCP SR wallclock A/V sync` at the exact drop point.
    Judged too large a lift to land safely alongside the bounded-buffer and
    read-timeout hardening above (it would mean redesigning
    `transmux::rtp_stream`'s per-track timing/rebase model, not just this
    crate) — raw per-track RTP-timestamp rebasing is unchanged.

### Changed
- **LL-HLS origin engine moved to `ll-hls-runtime::server`** (issue
  #663/#717 Stage 2 —
  `docs/history/specs/2026-07-18-multimux-hub-design.md`, "ll-hls-runtime
  — client + server in one crate"): `multimux` is now a thin tokio+axum
  adapter over the sans-IO engine, mirroring how it already wraps
  `rtsp-runtime` on the input side. Behaviour-preserving — every existing
  test still passes, same served bytes/URLs/timing:
  - `store::MediaStore`/`store::HealthState` are now re-exports of
    `ll_hls_runtime::server::{MediaStore, HealthState}` (the rolling window,
    the part-404-boundary fix, and health tracking moved there verbatim);
    `crate::store::...` call sites are unaffected.
  - `output::llhls` no longer renders playlists or decides blocking-reload/
    part-availability outcomes itself — it calls
    `MediaStore::resolve_playlist`/`resolve_resource` and drives the actual
    bounded `.await` (the one thing the sans-IO engine can't do): on
    `WouldBlock`, it registers `MediaStore::listen()` before re-resolving (no
    missed-wakeup race), then awaits the listener under its own
    `tokio::time::timeout` (still the 5 s `BLOCKING_RELOAD_TIMEOUT`). The
    reentrant-lock deadlock fix in playlist rendering is preserved (now in
    `ll_hls_runtime::server::media_playlist_m3u8`).
  - New dependency: `ll-hls-runtime` (path + version, `std` feature).

### Added
- **Supervised route lifecycle** (issue #663, P0.2+P0.3+P0.4): each route's
  ingest task is now driven by `origin::supervisor::supervise`, which
  reconnects with capped exponential backoff (`origin::supervisor::Backoff`,
  default 500ms min / 30s max / factor 2.0) on connect failure, pipeline
  error, *or* source end-of-stream, instead of the old one-shot task that
  died for good on the first failure (leaving the HTTP origin serving a
  frozen last playlist as `200 OK` forever). The connect step is abstracted
  behind `origin::supervisor::SourceConnector` (implemented for
  `source::rtsp::RtspSource`) so reconnect is testable without a real RTSP
  server. A route never gives up permanently by default — sources like
  cameras come back.
- **Store health** (`store::MediaStore::{health, set_health}` /
  `store::HealthState`): each route's `MediaStore` now tracks
  `Connecting`/`Live`/`Reconnecting`/`Failed`, set by the supervisor at each
  connect/pipeline transition; a state change bumps the store's existing
  progress watch so a blocked reader (e.g. an LL-HLS long-poll reload) wakes
  on a health transition too, not just new media.
- **Graceful shutdown**: `origin::serve` now installs a shutdown signal
  (Ctrl-C, plus `SIGTERM` on unix) that both drains in-flight HTTP requests
  via `axum::serve(..).with_graceful_shutdown(..)` and breaks every route's
  supervise loop; `serve` joins each supervisor task (aborting one that
  doesn't return within a short grace period) before returning `Ok(())`,
  rather than leaving ingest tasks running detached past shutdown.
- **Structured errors + secret redaction + tracing** (issue #663, P1a):
  - `error::MultimuxError` replaces the stringly `Config(String)`/
    `Source(String)` variants with field-carrying `thiserror` variants
    (`ConfigRead`/`ConfigParse`/`ConfigInvalid`/`Connect`/`Protocol`/`Sdp`/
    `Auth`/`Depay`, plus the existing `Transmux`/`Io`), so callers can match
    on failure *kind* instead of parsing a string, following the
    `rtsp-runtime` convention.
  - **Secret redaction**: an RTSP source URL's `user:pass@` userinfo can no
    longer leak into an error message, `Debug` output, or a log line.
    `config::Route` and `source::rtsp::RtspSource` now have manual `Debug`
    impls that redact `rtsp_url`/`url` to `***@host`; every connect-time
    error path (bad URL parse, connect/TLS/SNI failure, userinfo-stripping
    failure) redacts or uses the already userinfo-stripped URL rather than
    the raw credentialed one.
  - `tracing` throughout: `origin::supervisor::supervise` is
    `#[tracing::instrument]`ed per route (connect/live `info!`, disconnect/
    reconnect `warn!` with backoff delay + attempt count, health
    transitions logged) and `origin::serve` logs startup/shutdown/aborted
    supervisor tasks, replacing the ingest supervisor's `eprintln!`s. The
    library only emits events — `multimux-cli` owns subscriber init
    (`tracing-subscriber` `fmt` + `EnvFilter`, `RUST_LOG`-overridable,
    default `info`); the CLI's own top-level fatal-error report stays a
    plain `eprintln!` so it's never swallowed by a log filter.
- **Prometheus metrics + health/readiness endpoints** (issue #663, P1c):
  - New `prometheus` module: installs a single process-wide
    `metrics-exporter-prometheus` recorder (idempotent — safe to call from
    every `AppState::new`, including many tests sharing one process) and
    renders its snapshot for `GET /metrics`.
  - Metrics recorded throughout the crate via the `metrics` facade:
    `multimux_route_up` (gauge, `route`; mirrors `HealthState` — 1.0 while
    `Live`), `multimux_source_reconnects_total` (counter, `route`; bumped by
    `origin::supervisor::supervise` on each `Reconnecting` transition),
    `multimux_segments_produced_total`/`multimux_parts_produced_total`
    (counters, `route`; bumped in `pipeline::run_pipeline`, which now takes a
    `route: &str` parameter for this label),
    `multimux_active_blocking_requests` (gauge; inc/dec around
    `output::llhls`'s blocking `wait_for_progress`/`wait_for_part` waits via
    an RAII guard), and `multimux_http_requests_total`/
    `multimux_http_request_duration_seconds`/`multimux_bytes_served_total`
    (labels `route`, `path`, and `status` for the requests counter; recorded
    by a new `origin::router` global middleware layer for every request,
    root endpoints included). Cardinality is bounded on purpose: `route` is a
    configured stream name or `"unknown"`, `path` is one of a small fixed set
    of kinds (`playlist`/`segment`/`part`/`init`/`metrics`/`health`/`other`).
  - `GET /healthz` (liveness, always 200) and `GET /readyz` (readiness: 200
    once at least one configured route is `Live`, 503 otherwise) mounted at
    the origin root alongside `/metrics`, above the per-stream `/{stream}/`
    nests.
  - `origin::AppState` gained a `metrics_handle` field and an `AppState::new`
    constructor (replacing the old bare struct literal at every call site).

### Fixed
- **LL-HLS spec-conformance** (issue #663, P2 — RFC 8216bis):
  - `#EXT-X-TARGETDURATION` is now `round(max(configured target, max actual
    segment duration ever seen))`, not `ceil(configured target)`. The
    segmenter cuts on the next keyframe *after* the configured target, so a
    real segment routinely runs longer than the configured value — advertising
    the configured target alone under-declared TARGETDURATION and violated RFC
    8216bis §4.4.3.1 (a MUST: every Media Segment's rounded EXTINF ≤
    TARGETDURATION). `store::MediaStore` now tracks a lifetime
    `max_segment_duration` (never reset on window eviction) that the LL-HLS
    renderer folds into the tag.
  - Blocking-reload `_HLS_msn` semantics (§6.2.5.2): a bare `_HLS_msn` (no
    `_HLS_part`) now waits until segment `msn` is a fully-present **closed**
    Media Segment, rather than resolving as soon as the segment merely *opens*
    with one live part (the old `unwrap_or(0)` conflated it with
    `_HLS_part=0`). `_HLS_msn`+`_HLS_part` keeps the existing part-count
    semantics.
  - `_HLS_msn`/`_HLS_part` abuse bounds (§6.2.5.2): `_HLS_part` without
    `_HLS_msn`, or an `_HLS_msn` more than a small bound beyond the current
    live edge, is now rejected promptly with `400 Bad Request` instead of
    always blocking to the 5 s timeout and returning `200`.
  - `Cache-Control` + permissive CORS on every origin response: immutable
    `max-age=31536000, immutable` on init/segment/part byte ranges, `no-cache`
    on playlists, and `Access-Control-Allow-Origin: *` (+ methods/headers, with
    an `OPTIONS` preflight handler) on everything — browser LL-HLS players
    (hls.js) are commonly on a different origin than the API.
  - **`GET /media.m3u8` deadlocked on every request** (found by
    `ll-hls-client`'s issue #717 slice 5 acceptance test, the first thing in
    the workspace to ever drive this endpoint over a real HTTP round trip
    rather than calling `output::llhls::media_playlist_m3u8` directly):
    `media_playlist_m3u8` called `store::MediaStore::with_segments_and_parts`
    (which locks `MediaStore`'s internal `std::sync::Mutex`) and, from
    *inside* that closure, called `store.max_segment_duration()` — which
    locks the same, non-reentrant mutex again. Every request to `/media.m3u8`
    (blocking or not, empty store or not) self-deadlocked the handling task
    forever. `target_duration_secs()`/`max_segment_duration()` are now read
    *before* taking the `with_segments_and_parts` lock.

## [0.2.2] - 2026-07-18

### Fixed
- **LL-HLS preload-hint parts no longer 404 at every segment boundary.** The
  segmenter emits a segment's *final* part and closes the segment in the same
  step; `add_segment` then evicted that segment's parts from `live_parts`
  immediately — so the final part (exactly the one the `#EXT-X-PRELOAD-HINT`
  points at) existed for only microseconds, and the in-flight blocking part
  request that raced the close still 404'd. 0.2.1 made not-yet-produced parts
  *block*; this makes the just-produced final part *survive*: `add_segment` now
  moves a closed segment's parts into a bounded `recent_parts` buffer that
  `part_bytes` also checks, so the hinted final part is served (HTTP 200) after
  its segment closes instead of 404ing. Eliminates the per-segment 404 spam +
  the boundary latency bump. Bounded oldest-first like `live_parts`; closed
  parts are still not rendered in the playlist (the whole segment is).

### Fixed
- **LL-HLS preload-hint parts no longer 404.** A request for a Partial Segment
  the media playlist promised via `#EXT-X-PRELOAD-HINT` but that the origin had
  not produced yet returned `404` immediately, instead of holding the request
  open until the part became available (RFC 8216bis §6.2.2 / §6.3.1 blocking
  Partial-Segment delivery). Every low-latency client (hls.js, Safari native)
  therefore hammered the hinted part with 404s until it happened to exist,
  spamming errors and forcing a fall back to full-segment loads — defeating the
  low-latency path. The part byte handler now blocks (reusing the same progress
  watch as the blocking playlist reload) until the part is produced, or returns
  `404` *promptly* once its segment closes without it (a real segment boundary)
  or the blocking timeout elapses. Observed against a live on-camera stream.

### Breaking
- The bundled `multimux` **binary** (the RTSP→LL-HLS CLI) moved to a new
  dedicated crate, **`multimux-cli`**. `multimux` is now a **library only**
  (its `serve`/`config`/`origin`/`pipeline`/`source`/`store` API is unchanged).
  `cargo install multimux-cli` provides the `multimux` binary as before. The
  `cli` cargo feature (and the `clap` dependency) were removed from `multimux`.

## [0.1.0] - 2026-07-15
### Added
First release (issue #663): a live RTSP → LL-HLS just-in-time repackaging HTTP
origin — a thin client + server wrap around `rtsp-runtime` (RTSP pull) and
`transmux` (RTP depayload + LL-HLS CMAF segmentation).

- **Config** (`config::Config`/`Route`): CLI-first, with an optional JSON
  config file for multiple routes; `bind`, `target_duration_secs`,
  `part_target_ms`, `window_segments`, and `routes: [{ name, rtsp_url }]`;
  `Config::validate()` rejects empty route sets, duplicate stream names, and
  nonsensical timing/window values.
- **RTSP ingest** (`source::rtsp::RtspSource`/`RtspSession`): DESCRIBE → SETUP
  (interleaved TCP, one media per SETUP) → PLAY over
  `rtsp_runtime::io::AsyncRtspClient`; SDP → per-track `CodecConfig` via
  `transmux`'s SDP-fmtp helpers; interleaved RTP routed per channel into
  `transmux::RtpStreamDepacketizer`, yielding timed `Sample`s.
- **Per-route pipeline** (`pipeline::run_pipeline`): drives a `SampleSource`
  (real `RtspSession` or, for tests/examples, `MockSource`) through a
  `transmux::ll_hls::LlHlsSegmenter`, publishing every init segment, ready
  part, and ready segment into a `StreamStore`; flushes the buffered tail at
  end-of-stream.
- **`StreamStore`** (`store::StreamStore`): per-stream in-RAM rolling window
  (init segment + a bounded `VecDeque` of closed segments + the in-progress
  segment's live parts), oldest segment evicted on roll; a
  `tokio::sync::watch` bumped on every new part/segment drives blocking
  playlist reload; renders the LL-HLS media playlist per RFC 8216bis
  (`#EXT-X-PART-INF`/`#EXT-X-SERVER-CONTROL`/`#EXT-X-PART`/
  `#EXT-X-PRELOAD-HINT`), never advertising an `#EXTINF`/URI for an
  unclosed segment (§4.4.4.9).
- **HTTP origin** (`origin::{router, serve}`, axum): `master.m3u8`,
  `media.m3u8` (blocking reload on `_HLS_msn`/`_HLS_part`, RFC 8216bis
  §6.2.5.2, bounded so a stalled source can't hang a request forever), and a
  catch-all serving the dynamic `init-*.mp4`/`seg-*.m4s`/`part-*.m4s`
  filenames the playlist emits. `origin::serve(config)` wires one
  `StreamStore` + one spawned RTSP pipeline task per configured route, then
  binds and serves — a single bad/unreachable source logs to stderr and ends
  only that route's task, never the server.
- **CLI binary** (`multimux`, `cli` feature, on by default): `--config <FILE>`
  or the single-route quick start `--rtsp <URL> --name <NAME>`, plus
  `--bind`/`--target-duration`/`--part-ms`/`--window`, per
  `docs/CLI-STANDARD.md`.
- **Examples**: `serve_mock` (synthetic stream, no RTSP/network needed) and
  `serve_rtsp` (serves one real RTSP URL given on the command line).

### v1 scope
LL-HLS only (DASH/LL-DASH is v1.1); RTSP pull only (no SRT/TS/file ingest); no
per-viewer sessions/SSAI/manifest rewrites; no DVR/VOD/disk spill (RAM-only
rolling window); no TLS/auth (front it with a reverse proxy); no trick-play.
