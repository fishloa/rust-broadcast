# multimux 0.25.0

_Released 2026-12-30._

For everyone who runs or embeds multimux. This release changes how the program is installed, refuses configurations with unknown keys, makes SRT passphrases encrypt, and fixes a token leak in logs. It adds playback of DASH routes with sound, an `rtsp` input that picks RTSP 1.0 or 2.0 by itself, one retry schedule for HLS, DASH and Smooth pulls, H.265 over RTP, push output metrics, and many input and output fixes.

## Security

**Rotate tokens that appeared in a `ts_http` URL the log showed.** Up to now multimux logged the whole URL of a failing `ts_http` source, query and path included, in the log and in the `source_error` of a route. A token or credential in that URL was written as it stood. The reason is now given without credentials: scheme, host, port and the cause. The same scrub covers keys, passphrases and redirect targets. If a token stood in a `ts_http` URL, rotate it now (#5291, #5276).

Other security fixes in this release:

- A configuration key multimux does not know is refused in every object of the configuration, not only at the top level and in `dvr` (#5243). Inside a route, its input, its outputs and everything below them, such a key was ignored without a word: a `passphrase` on an `srt` input or `srt_push` output was dropped and the stream travelled in clear. It is now refused, the message names the key and its place and never prints a value. Also refused: `username`/`password` together with `bearer_token` in one `auth`, and a key beside a plug-in's `params`.
- An SRT `passphrase` now encrypts (#5248). It was accepted and ignored, so the stream travelled in clear. Both ends must have the same passphrase, or the connection is refused. `pbkeylen` (16, 24 or 32) selects AES-128, AES-192 or AES-256.
- The admin API no longer returns the secrets of a route's outputs (#5248): push URLs, stream keys, logins, query tokens, auth and plug-in `params` appear as placeholders, and a route sent back with a placeholder is refused rather than run without its secret.
- A configuration error never prints a value of the wrong type (`"password": 12345`); the key is named with the type it must have (#5243).
- The error for a `private_key_pem_file` that cannot be parsed no longer contains the key (#5254).
- `admin.allowed_roots` confines the `client_certificate` files of `dashif_push` and `dashif_cmaf_push` too, and is checked before anything of a route is touched (#5254).
- An error for a bad `listen` or `remote` address no longer repeats a query or userinfo that may hold a passphrase (#5248).
- An `rtsp_push` to an `rtsps://` target and an `rtmp_push` to an `rtmps://` target now really run over TLS (#5227, #5248); the certificate is verified against the system trust store or `ca_certificate_pem_file`, with no fallback to plain TCP.
- WebRTC: a peer could abort the process with 780 KB of small DTLS fragments; DTLS handshake messages above 16 KiB and more than 64 SSRCs per session are refused (`webrtc-runtime` 0.12.2, #5226).

## What changes for operators

- **Install with `cargo install multimux`.** The `multimux-cli` crate is removed and gets no new versions. If `multimux-cli` is installed, run `cargo uninstall multimux-cli` first, because cargo does not replace a program of another package. The program now includes TLS, WHIP and WHEP by default; `--no-default-features` builds one without them.
- **A configuration with a dead key no longer loads.** Check a file before the upgrade, or keep the old binary at hand. The message names the key and its place.
- **An SRT passphrase now encrypts.** The other end needs the same passphrase. A listener with a passphrase refuses a caller that does not encrypt; a caller or push with one sends nothing to a peer without it.
- **A `ts_udp` or `rtp` input now uses the configured `ingest_connect_timeout_secs` and `ingest_read_timeout_secs`.** Their start timeout was a fixed 15 s and is now the configured one, 10 s by default.
- **An RTMP publisher paused longer than `ingest_read_timeout_secs` with its connection still open is dropped** and has to reconnect (#5217). Only media bytes restart the timeout. A value above 30 s is honoured; it used to be cut at 30 s.
- **WHIP and WHEP answer `415`** to a `POST` that states a content type other than `application/sdp`; no `Content-Type` or `text/plain` is accepted (#5286).
- **An `rtmp_push` to `rtmps://` and an `rtsp_push` to `rtsps://` now require a valid certificate**; add `ca_certificate_pem_file` for a private CA. A build without the `tls` feature refuses such a target when the configuration is read.
- **Catch-up `vod/p{N}.m3u8` lists working addresses** (`../catchup/...`); before they were one level too shallow and always 404 (#5276).
- A configuration that needs a missing feature (`whip`, `whep`, `tls`) is refused naming the feature (#5274).
- `DispositionConfig` is serialized as `"report"` or `"fail"` (was `"Report"` or `"Fail"`); both old forms are still accepted when reading (#5243).
- **An `rtsp` input chooses its RTSP version by itself.** The new key `rtsp_version` takes `"auto"` (the default), `"1.0"` or `"2.0"`; any other value is refused naming the key and `routes[i].input.rtsp_version`. `"auto"` asks the server with an unauthenticated RTSP 2.0 `OPTIONS` and plays 2.0 when it answers in 2.0, 1.0 on the same connection when it answers in 1.x or 505, and 1.0 on one more connection when the probe goes unanswered. A server that closes on the probe costs one probe and one more connection once, not at every reconnect. A party on the path can force 1.0 (see `multimux/docs/INPUTS.md`); use `"2.0"` or `rtsps://` where that matters. Set `"1.0"` to send RTSP 1.0 only and probe nothing. The version chosen, the reason and a downgrade are logged once per connection at info (no URL, credentials or path) and reported in the route status as `rtsp_version` (`version`, `reason`, `downgrade`; `null` for other inputs and before the first choice). RTSP push stays 1.0 only (RFC 7826 has no ANNOUNCE or RECORD).
- **HLS, DASH and Smooth pulls share one retry schedule**: 0.5, 1, 2, 4 and 8 s, then every 10 s. DASH and Smooth used to wait 2 s before the first retry, and HLS up to 30 s before a later one, so a pull goes on sooner after an outage. How long a missing segment is asked for before it is given up stays as it was: about 15 s for DASH, about a minute for HLS and Smooth.
- **`max_http_body_bytes` also bounds the MPD of a DASH pull and `max_inflight_fetches` also applies to a Smooth pull**; both were ignored there. The Smooth default is unchanged (4 segments).
- **The reason shown for a lost connection** of a pull input is the one `broadcast-client` states (`Event::ConnectionLost`). What an operator reads is unchanged.
- **An `rtsp` input with `rtsp_version: "auto"` plays against a server that does not answer the 2.0 probe** (mediamtx closes the connection): the one more connection in 1.0 costs no failed attempt, and a probe the server resets no longer ends the later 1.0 connection with `Connection reset by peer`. A slow connect (over the probe's 2 s) no longer plays a 2.0 server in 1.0 (#5383).
- **An input gets its UDP port back after a stall.** A `ts_udp`, `rtp` or `srt` input whose connection ended while it asked for a new one at once (no media within `ingest_connect_timeout_secs` although datagrams arrived, or a stall) failed with `udp bind ...: Address already in use`, and the route lost that attempt and its first picture each time (#5384). A closed connection now releases its socket before the next one is bound.
- **Sources with pictures many seconds apart play.** A `ts_udp`, `rtp`, `srt` or `ts_http` input whose pictures are further apart than the start timeout was restarted at every start timeout and gave one picture per cycle (#5388); it now plays.
- **LL-HLS parts follow Apple's rule** (#5355): each part that is not the last of its segment and does not start on a key frame lasts 85 % to 100 % of the part target. Files and channels with reordered pictures that Apple's player refused before now play at the default `part_target_ms` of 500. With a much smaller target, a stream whose single pictures last long can still miss the band.
- **DASH routes play with sound in browsers**: a `dash` or `ll_dash` route now serves each track as its own `AdaptationSet`; browsers play the audio with the video (#5276).
- **A WHIP publisher is asked for keyframes** when video arrives without one, after a lost picture, and when none arrived for `target_duration_secs` (#5332). A browser sends one by itself only every few thousand frames, so a viewer of such a route could wait minutes for the first picture (149 s measured); the wait is now about one segment at most. A WHEP viewer starts at a keyframe, and its own requests do not reach the publisher.
- A refused SRT caller input logs the peer's reason (`REJ_BADSECRET`, `REJ_UNSECURE`) (#5248).
- **Metrics and admin changes**: every push output shows its state (`multimux_push_output_state`) and counters; damage reports are logged with a limit (`damage_log_interval_secs`, default 10 s); a route's `source_error` and `multimux_source_failures_total` name why a source failed. Operators who scrape metrics should update dashboards. See the CHANGELOG for the full list.

## What is new

- **The `multimux` program in the library crate** (feature `cli`, #5274), which replaces `multimux-cli`. It ends quietly when its output pipe closes (#5277); `--rtmp-push rtmps://...` runs over TLS (#5248).
- **SRT encryption** (#5248): `passphrase` and `pbkeylen` on `srt` and `srt_push`, with key refresh, tested both ways against `srt-live-transmit`. `SrtEncryptionSpec`, `SrtRoute::with_encryption`, `SrtTransportConfig::with_encryption`.
- **Private CA and client certificates**: `ca_certificate_pem_file` and `client_certificate` on `rtsp`, `rtsp_push` and `rtmp_push` (#5254, #5248).
- **H.265 over RTP and RTSP/SDP** (RFC 7798) now plays (#5248); SDP sections in an unsupported mode are refused by name.
- **Push output state and counters** (#5236): `multimux_push_output_state{route,kind,output,state}`, `multimux_push_output_units_sent_total` and related counters, and `RouteStatus::push_outputs` (`PushOutputReport`).
- **Source failure reporting** (#5276): `source_error` in the route status and `multimux_source_failures_total{route,cause}`.
- **`signalling_establish_timeout_secs`** (default 15 s): how long a WHIP or WHEP session may take from its `201` to a completed DTLS handshake (#5184).
- **`origin::MIN_WRITE_BYTES_PER_SEC`**: the slowest client the origin keeps writing to (#5186).
- **`WhepRoute::with_reconnect`**: a WHEP output whose port cannot be bound is retried like every other listener (#5254).

## Fixed

- **Sound and picture are in step from the first second and stay so** (#5339, in `media-plane`). A broadcast whose sound runs behind its picture, as most do, was served out of step by that much for as long as the route ran: 0.5 to 1.2 s on real recordings, in fMP4 and TS-HLS. In fMP4 the sound from before the first picture is not served; in TS-HLS it comes before the picture.
- **The first TLS connection to a server outside the configured roots no longer blocks other work** (HTTP pulls and pushes, `rtsps://` inputs, #5370): the operating system's certificate check ran on a thread of the runtime, and one admin request waited 5.6 s behind it on macOS. The same certificates are accepted and refused.
- **A WHEP answer refused by a limit** (`413` body too large, `408` timeout, `503` over the concurrency cap) carries the `Access-Control-*` headers, as the WHIP one does, so a cross-origin browser player can read it.
- **Encrypted connections use rustls 0.23.49**, still with *ring* (#5317). rustls prefers P-384 for the key exchange since 0.23.48, so the first connection to a server that takes only X25519 or P-256 costs one more round trip.
- **The audio, subtitle and I-frame playlists count the time a request waited for the route** against their blocking-reload wait, as the media playlist does (a request held for most of the wait was answered after nearly twice the bound) (#5347).
- **A WebRTC session no longer ends on the first datagram that fails handling before the DTLS handshake** (WHIP publisher or WHEP viewer): an unauthenticated stray is logged and skipped, and the establish timeout ends a session that never handshakes (WHIP already did; WHEP ended at once).
- **A `DELETE` or a trickle that lands just as a WebRTC session goes to wait is no longer lost**; a `DELETE` ends the session at once.
- **DASH `emsg` timing**: the boxes of a segment carry the event's time on the served timeline, not the source PTS (#5314).
- **Audio and video come back together after a source gave nothing of one for a while** (#5260). After five lost video chunks of an HLS pull the audio was 22 s late for the rest of the route. The two are together again about 2 s after the gap; gaps under 0.4 s are left as they were.
- **A session a reconnect replaced is freed** (#5246). Before, every old session stayed in memory in a chain: about 8 MB for each reconnect of a 4 Mbit/s stream.
- **One damaged DVR archive no longer stops the origin from starting** (#5225), and one damaged programme archive no longer stops the recording of the whole multi-programme route (#5254). The route is served live and not recorded until the archive can be read.
- **`dashif_push` and `dashif_cmaf_push` no longer stop for good after one 401 or 403** (#5223).
- **The RTMP push reads its connection** (#5227): it answers pings and the acknowledgement window, and a server error ends the connection at once.
- **An `rtsp_push` whose server sends frames but no answer ends at the read timeout** (#5227).
- **Slow HTTP clients no longer hold connection slots for ever** (#5186): `idle_write_timeout_secs` is measured in bytes at the socket, not body frames.
- **Catch-up** (#5192): an old segment of a long archive no longer parses the whole archive; `/catchup.m3u8?window_secs=N` is streamed one period at a time.
- **Smooth, RTP, WHIP, WHEP and DASH-IF ingest fixes**: a Smooth pull plays again after fragments fail; an RTP input plays past the start timeout; WHEP sends media to the selected ICE pair; WHIP and WHEP end a session at once when the peer closes DTLS. See the CHANGELOG for each.
- **Damage reports are logged with a limit** (#5173): one line per interval instead of one warning per report; `multimux_source_damage_total` still counts every report.
- **A patched looped Matroska file no longer fails at the end of every pass** (#5191).

## Inside

- WHIP and WHEP run on one session driver, `webrtc_runtime::session_driver::run_session`, in place of two hand-written loops.
- The UDP RTP and RTSP push transports share one RTP-over-TS sender, `transmux::rtp::TsRtpSender`.
- `webrtc_session` no longer has its own control queue, ICE-apply and Content-Type helpers; `ParsedOffer` and `ParsedWhepOffer` are the runtime's `offer::ParsedOffer`, and the WHEP answer's H.264 `a=fmtp` comes from `rtp_packet::payload::h264::fmtp_compact`. The placeholder `avcC` of WHIP is `transmux::pending_avc_config`, the file reader's range-read test is `media_plane::file_stream::StreamContainer::reads_by_range`, and the WebRTC datagram bound is one `source::MAX_UDP_DATAGRAM`.

## Documentation

The two long README files are now nine short pages under `docs/`, one subject each, also on docs.rs as `multimux::pages`. A test reads every JSON block of the pages and of the guide as a configuration.

## API changes

- **Default features** are now `cli`, `tls`, `whip` and `whep` (were `tls`). A crate that embeds the library that wants the old behaviour takes `default-features = false, features = ["tls"]`.
- `InputSpec::Rtsp`, `OutputKind::RtspPush` and `OutputKind::RtmpPush` gain a `tls: TlsClientSpec` field; `InputSpec::Srt` and `OutputKind::SrtPush` gain an `encryption: SrtEncryptionSpec` field. In JSON the keys are optional. `tls: TlsClientSpec::default()` and `encryption: SrtEncryptionSpec::default()` keep the old behaviour.

  ```rust
  // before
  let spec = InputSpec::Rtsp { url, .. };
  // after
  let spec = InputSpec::Rtsp { url, tls: TlsClientSpec::default(), .. };
  ```

- Builds against `broadcast-client` 0.11, which removes `TsHttpConfig::damage_policy` and `Config::max_unauthenticated_replays` and gives `Session::on_connected` the time; a route's `damage_policy` reaches the client through `Config::damage_policy` as before.
- `RtmpPushError::Server`, `PushTransport::service`, `RouteStatus::push_outputs`, `PushOutputReport`, `RouteHandle::recording_error` are new.

## Through an outage

Two things change for routes with an outage in the source: an LL-HLS route publishes it as time without media, and a `dash` or `ll_dash` route states the real lengths of its segments.

**LL-HLS over a loss of the video, of the sound or of both** (#5267, #5310): playback goes on with what the source still delivers, and with both when they are back. Every part stays within `PART-TARGET` and every segment within `TARGETDURATION`. Before, a loss of the video made one part and one segment as long as the loss, at which AVPlayer stopped. For RTSP, RTP, MPEG-TS over UDP or HTTP, RTMP, SRT and WHIP inputs the parts go on without the video after three part targets of silence; for pulled inputs and files they come when the video is back. A custom input that feeds a route itself says how it delivers with `RouteHandle::with_live_multiplex(true)`; left off (the default), parts wait for the video, which is right for an input that fetches each track in pieces of its own.

**DASH segment times** (#5385): the MPD of a `dash` or `ll_dash` route states every segment as it is, in a `SegmentTimeline` addressed by `$Number$`: `S@t` where the track's samples start (the earliest presentation time), `S@d` how long they last, `startNumber` the oldest segment of the Period, a hole in the next `S@t`. It used to give every segment the target duration, so a stream with a key frame every 5 s and a 2 s target had HLS segments of 5 s and MPD segments of 2 s, and dash.js and Shaka Player stalled or asked for segments that did not exist.

- Until a Period has a closed segment the MPD states none of it (it used to name segments by `@duration` that might not exist); the MPD request is held, then answered 503 with `Retry-After`. A track without a sample in the Period has no `AdaptationSet` there.
- After an outage of the source a Period starts where its media does, later by the time for which nothing came. While only the picture or only the sound is lost, the list of every track goes on without a break, and a segment that holds nothing of the track asked for is answered with a fragment that says so; it had neither `moof` nor `mdat`.
- The `ll_dash` MPD lists the segment being cut, last, as long as it already holds (at least the target). It states a `suggestedPresentationDelay` of the length stated for that segment plus the `availabilityTimeOffset`; a player that takes the end of the list as its live edge (Shaka) plays 2 to 4.7 s behind, where it was 1.5 s.
- `timeShiftBufferDepth` covers the listed segments, until the window has filled once at least its capacity in target durations. `dash` states `minimumUpdatePeriod="PT0S"`, so a player asks for a new MPD about once a second and has to fetch it again to learn of new segments.
- A route replaced by a reload or reconnect continues from the real end of the last segment, not from the number of segments times the target, so the Periods of the old and the new run no longer overlap.
- `dashif_push` uploads nothing for a segment without bytes (time the source did not deliver); it was an empty `segment-N.m4s`. The next segment carries the timeline break.
- `publishTime` is when the MPD is rendered.

What to do: every `dash` and `ll_dash` MPD changes in form, so a player has to fetch `manifest.mpd` again to learn of new segments. A page served by the host must let the player start playback itself (`initialize(video, url, true)` or `<video autoplay muted>`), or call `play()` only after the player's `STREAM_INITIALIZED` event; a page that calls `video.play()` right after `initialize()` plays one segment and then nothing (#5399).

## Known issues

- A pulled HLS input that loses a video segment can give one output segment many seconds of sound (#5400), and the segments after it none.
- A broadcast stream without IDR pictures may not start in Apple's player over `llhls`. `ts_hls` plays the one we tested; see [Outputs](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md#llhls).

## Upgrading

1. If `multimux-cli` is installed, run `cargo uninstall multimux-cli`, then `cargo install multimux`.
2. Check that your configuration file loads with the new binary: unknown keys are now refused.
3. Rotate any token that stood in a `ts_http` URL.
4. Give both ends of every encrypted SRT stream the same `passphrase`.
5. For `rtsps://` or `rtmps://` pushes, make sure the certificate verifies or add `ca_certificate_pem_file`.
6. Operators of `rtsp` inputs: a server now first sees an RTSP 2.0 `OPTIONS`; set `"rtsp_version": "1.0"` on an input that must not be probed.
7. Embedders: move to `metrics` 0.25 if you install your own recorder, and set `default-features` explicitly.

---

Published from tag `multimux-v0.25.0`.
