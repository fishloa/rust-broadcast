# multimux 0.25.0

_Released 2026-12-29._

For everyone who runs or embeds multimux. This release changes how the program is installed, refuses configurations with unknown keys, makes SRT passphrases encrypt, and fixes a token leak in logs. It adds playback of DASH routes with sound, H.265 over RTP, push output metrics, and many input and output fixes.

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

- Builds against `broadcast-client` 0.11, which removes `TsHttpConfig::damage_policy`; a route's `damage_policy` reaches the client through `Config::damage_policy` as before.
- `RtmpPushError::Server`, `PushTransport::service`, `RouteStatus::push_outputs`, `PushOutputReport`, `RouteHandle::recording_error` are new.

## Known issues

- After a source clock jump, sound and picture can stay apart where a track had late or missing media (#5298, #5310). Both issues exist in earlier versions.
- A gap in the video is published as one LL-HLS part longer than PART-TARGET (#5267). This exists in earlier versions.

## Upgrading

1. If `multimux-cli` is installed, run `cargo uninstall multimux-cli`, then `cargo install multimux`.
2. Check that your configuration file loads with the new binary: unknown keys are now refused.
3. Rotate any token that stood in a `ts_http` URL.
4. Give both ends of every encrypted SRT stream the same `passphrase`.
5. For `rtsps://` or `rtmps://` pushes, make sure the certificate verifies or add `ca_certificate_pem_file`.
6. Embedders: move to `metrics` 0.25 if you install your own recorder, and set `default-features` explicitly.

---

Published from tag `multimux-v0.25.0`.
