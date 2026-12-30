# broadcast-client 0.11.0

_Released 2026-12-30._

For every program that embeds the client: two API changes (see below), an RTSP source that picks its version itself (RTSP 2.0 when the server answers in 2.0, 1.0 otherwise, both built in; `Config::for_profile` asks, `Config::new` stays on 1.0), a new `Event::ConnectionLost` that says why a connection ended, H.265 over RTSP and RTP, compression-safe HTTP pulls, and a large set of playback fixes: HLS playlists that rename faster than they arrive, DASH timelines without `@startNumber`, RTMP stalls hidden by pings, bursty low bit rate streams, UDP RTP sources with several SSRCs, and RTSP 2.0 keepalive while the host pauses reading.

## Breaking changes

- **`Event` no longer implements `PartialEq`.** The hand-written implementation compared most fields by printing them and had to be kept in step with every new variant and field. Compare with `matches!` on the variants you expect, or compare the `Debug` text.

  ```rust
  // before
  assert_eq!(events[0], Event::Discontinuity);
  // after
  assert!(matches!(events[0], Event::Discontinuity));
  ```

  `Status`, `ErrorKind`, `BufferEvent` and the other payload types of an event keep their equality.

- **`TsHttpConfig::damage_policy` and `TsHttpConfig::with_damage_policy` are removed** (#5170). In 0.10.3 that field governed the TS demuxer's reports in the TS-over-HTTP, UDP, RTP and SRT sources, of RTSP junk and of RTMP, while `Config::damage_policy` governed the other sources; `Config::damage_policy` now governs every report of every source.

  ```rust
  // before
  config.ts_http = config.ts_http.with_damage_policy(policy);
  // after
  config = config.with_damage_policy(policy);
  ```

  A caller that set only the `TsHttpConfig` policy and not `Config::damage_policy` gets the default policy on those sources.

## Behaviour changes

- **The RTSP version is chosen by the client.** `Config::for_profile` sets `RtspVersionPolicy::Rtsp2Preferred` with `Rtsp2Settings::preset(profile)`. An RTSP pull asks the server with an unauthenticated RTSP 2.0 `OPTIONS` and plays 2.0 when the server answers in 2.0, 1.0 on the same connection when it answers in 1.x or 505, and 1.0 on one more connection when the probe gets no answer (closed, silent or unreadable). `Config::new` still sets `Rtsp1Only`, and `Rtsp2Only` stays the caller's choice. Change the policy with `Config::with_rtsp_version`. `Event::RtspVersion` reports the version chosen, the reason and whether it is a downgrade; `Event::RtspNotice` reports end of stream, media property and scale changes, a `REDIRECT` (never followed) and a server `TEARDOWN`. New errors: `ErrorKind::{RtspVersionUnavailable, RtspCredentialsWithheld, RtspRedirected}`.
- **A server that ignores the 2.0 probe costs it once.** `Rtsp2Settings::probe_timeout` (`with_probe_timeout`, 2 s in every profile, never longer than `start_timeout`; zero is `Error::InvalidConfig(ConfigField::RtspProbeTimeout)`) bounds how long the probe waits before the pull goes on in 1.0 on a new connection. A 1.0 connection that followed an unanswered probe makes its server a 1.0 server for the rest of the session once it has produced a sample (`RtspVersionReason::Remembered`), so every reconnect sends 1.0 at once. A connection that fails before a sample forgets it; an answer in 1.x or 505 is remembered at once.

  ```rust
  // stay on RTSP 1.0 with a configuration from for_profile
  let config = Config::for_profile(profile).with_rtsp_version(RtspVersionPolicy::Rtsp1Only);
  ```

- **HTTP pulls refuse encoded bodies.** Every HTTP pull (HLS, DASH, Smooth, TS over HTTP) sends `Accept-Encoding: identity` and refuses a 2xx answer whose body is really in another coding; a refused answer is closed and retried as a transport fault, not parsed (#5228). `ErrorKind::ContentEncoding { encoding }` names the coding. A host whose HTTP client decodes automatically is unaffected.
- **A very sparse RTMP stream is now cut.** A gap between frames longer than `stall_reconnect` is a stall like any other (a heartbeat every 35 s against the 30 s default); raise `stall_reconnect` for such a stream (#5213).
- **Strict damage policies see more.** RTSP lost and incomplete access units, sequence gaps and unplayable media sections are reported as `Damage`; under a strict policy a loss now ends the RTSP line. Set `DamagePolicy::with_kind(DamageKind::MediaUnitDropped, Disposition::Report)` to keep a lossy line playing.
- **The Smooth pull has what HLS and DASH had** (#5343). A response over `SmoothTuning::manifest`'s `max_bytes` or `max_fragment_bytes` is refused at its head or as soon as the limit is passed (`ErrorKind::BodyTooLarge { field }` once, then retried). A refused 429 or 503 reports `Event::ServerRefused` with its wait. A stalled body resumes with a range request. A 401 in answer to a request that carried credentials (a wrong password) reports `Event::AuthRejected` and waits for new credentials instead of sending the same ones again.
- **A byte limit on read-ahead now counts HLS, DASH and Smooth segment bytes as they arrive** and as each sample plays, not all at the first sample after them.
- **RTP over UDP with an SDP** reports `Status::Live` with its first sample, `Status::Stalled` and reconnects when it stops, and `Starved` when packets give no samples (#5181).
- **SDPs**: an RTSP DESCRIBE or UDP SDP over `Config::rtsp_limits.max_sdp_bytes` is refused with the fatal `ErrorKind::SdpTooLarge { limit, size }` (#5195). A skipped unsupported section is reported as one `TrackDropped` damage with its count instead of one per section (#5183).
- **An H.265 section with `sprop-max-don-diff` greater than 0 or `tx-mode` other than `SRST`** is refused with `ErrorKind::UnsupportedRtpMode` (fatal when nothing else plays).
- **`Session::close` keeps what the host was owed** (#5172): queued events are returned in order, a fatal error last and once.
- **`Action::WakeAt`**: the documentation now states that a host keeps every announced wake until its time (#5176); the `dash_static` and `redirect_retry` examples do so.
- **User information in a URL a server names** (redirects, `Content-Base`, HLS URIs, DASH `BaseURL`) never reaches a request, an `Action` or an event (#5164). Credentials in the URL the caller opens still work.

## What is new

- **`Event::ConnectionLost { cause: LossCause }`**, sent before the `Status::Reconnecting` of every lost connection of the RTSP, RTMP, TS-over-HTTP, UDP, RTP and SRT sources (#5338). `LossCause` (`#[non_exhaustive]`, with `name()` and `Display`) says what the source knew where it ended the connection: `Transport` (the host reported an error), `NoMedia` (ended or timed out before any media), `Stalled`, `Truncated` (a finite transfer ended short), `Refused` (a status) or `Ended`. `Status::Reconnecting` is unchanged. The retries of a single HLS, DASH or Smooth request are not a lost connection and report nothing.
- **RTSP version choice** as above (`rtsp_version`); the policy types are in `broadcast_client::rtsp_version`.
- **H.265 over RTP and RTSP** (RFC 7798) plays, with parameter sets from the SDP or in band.
- **`UdpConfig::source` and `UdpReorderLimits::source`/`with_source`** (`rtp_packet::SourceLimits`): what the source does when a UDP RTP port carries several SSRCs (#5153).
- **`ErrorKind::SdpTooLarge`**, **`ConfigField::UdpSdp`**, **`ErrorKind::UnsupportedRtpMode`**, **`Error::UnsupportedRtpMode`**, **`ErrorKind::ContentEncoding`**.
- **RTSP 1.0 and RTMP sources** run on the shared engines; behaviour towards the host is unchanged (#5315).
- RTP reception and SDP media sections (MPEG-TS over RTP, RTP with an out-of-band SDP), the HLS session, and the response handling of the HLS, DASH and Smooth pulls now come from `rtp-packet`, `transmux`, `hls-runtime` and one shared handler (#5338, #5343); RTSP version choice runs in `rtsp-runtime`'s `AutoClient`. What a host sees is unchanged.
- Documentation moved to `docs/` (`SOURCES.md`, `HOST.md`, `CONTROL.md`, `MUTATION-TABLES.md`), visible on docs.rs as `pages`.

## Fixed

- An RTSP 1.0 camera that sends a request (`OPTIONS`, `GET_PARAMETER`) gets an answer (#5286).
- RTSP keepalive: a reply no longer counts as session activity (#5140).
- HLS: playback no longer starves when an origin renames segments faster than they arrive; an unusable delta is followed by the full playlist at once; alternating edges, an origin restart, delta answers of HTML, and a segment that leaves the window while in flight are all handled (#5222, #5254).
- TS: one audio timestamp off by 1 s or more no longer pauses playback (#5254).
- DASH: a live `SegmentTimeline` without `@startNumber` plays on; live playback goes on with one discontinuity when a packager's media time goes back (#5252, #5258).
- A live Smooth session plays again after its fragments failed for longer than the server's window (#5221).
- RTMP: pings no longer hide a stalled publisher (#5213).
- Low bit rate streams that arrive in bursts start and keep playing; an audio-only stream reports where its first sample starts; an audio PES far ahead no longer hides starvation; the buffer target falls again after PCRs stop (#5245, #5215).
- RTP over UDP with an SDP is no longer given up at every start timeout (#5181); a UDP RTP port with several SSRCs no longer stalls (#5153); an SDP with very many media sections no longer costs memory in its size times its sections (#5183).
- An `srt://` stream whose sender closes cleanly plays to its end (#5187, in `srt-runtime`).
- A Smooth request that stops partway is reported stalled (#5176); wakes that fell between polls are not forgotten (#5140).
- A byte limit on read-ahead no longer leaves a reader paused for ever (#5167).
- `Config::with_damage_policy` governs every source; RTSP reports lost and incomplete access units, sequence gaps and unplayable sections (#5163).
- Video access units dropped while parameter sets have not arrived, and RTP access units that could not be delivered, are reported as `Damage` (#5141).
- An RTP source with an SDP that states no parameter sets no longer announces an empty `avcC` for the whole session.
- RTSP 2.0: a session whose host does not read for a long time is no longer dropped for unanswered requests (#5136).

<!-- TODO(inputs): broadcast-client simplification (#5389) and RTSP/UDP inputs (#5391): headline and behaviour change, once the branches are merged -->

## Upgrading

- Replace equality checks on `Event` with `matches!` (or compare `Debug`).
- Move a `TsHttpConfig` damage policy to `Config::damage_policy`.
- A configuration from `Config::for_profile` now probes RTSP 2.0 first and falls back to 1.0; `Config::new` and `with_rtsp_version(RtspVersionPolicy::Rtsp1Only)` keep 1.0 only.
- `Event` and `LossCause` are `#[non_exhaustive]`; handle `Event::ConnectionLost` or keep a wildcard arm.
- Raise `stall_reconnect` for very sparse RTMP sources.
- A strict `damage_policy` may now end a lossy RTSP line; see above.

---

Published from tag `broadcast-client-v0.11.0`.
