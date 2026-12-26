# broadcast-client

Generic sans-IO client session for live and on-demand media: auth, redirects, reconnect/retry and
buffering decisions over a TS-over-HTTP source (its `tshttp` module), an HLS source (`hls-runtime`), a
DASH source (`dash-runtime`), a Smooth Streaming source (`smooth-runtime`), an RTMP play source
(`rtmp-runtime`), an RTSP source (`rtsp-runtime`), an SRT caller source (`srt-runtime`) and UDP/RTP TS
sources. The host performs only transport I/O (HTTP requests, a TCP connection for RTSP, a datagram
socket for UDP and RTP); time is a caller-supplied monotonic `Instant`.

The [crate-root guide](https://docs.rs/broadcast-client) has the quickstart host loop, the `How do I...`
task index with an example for each task, the module map and the feature flags. This README is the
reference for the host contract and the per-source behaviour.

## What it does / what it does not

Does: one sans-IO `Session` over every source kind (TS-over-HTTP, HLS, DASH, Smooth Streaming, RTMP, RTSP, UDP/RTP, SRT), with auth, redirects, cookies, retry and backoff, buffering and join decisions. Bytes go in, `Action`s come out, and time is the caller's monotonic `now`.

Every limit and timing is the caller's: `Config`, `TsHttpConfig`, `UdpConfig`, `SrtCallerConfig` and `DashConfig` take plain `*Limits`/`*Timings`/`*Bounds` literals (`SessionLimits`, `SessionTimings`, `TsHttpBounds`, `TsHttpTimings`, `UdpReorderLimits`, `SrtTimings`, `DashBounds`, `DashTimings`) and none has a `Default`. `Config::for_profile(profile, source)` builds every group from a `broadcast_core::Profile` preset; where this document quotes a "default" number below, it is the `Server` preset's value, not one the crate chooses.

Does not: open sockets, run a TLS stack, spawn threads or read a clock. The host executes each `Action` and reports the result back (see the Host contract below).

## Standards supported

The client defers each protocol to the crate that implements it. The per-source sections below state the behaviour each source has under this client.

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| MPEG-2 transport stream over HTTP (`tshttp` module, the former `tshttp-runtime`) | Pull session with reconnect and backoff, start and stall timers, 404 and 410 events | client | See the sections below |
| IETF RFC 8216 and RFC 8216bis, HLS (`hls-runtime`) | TS and fMP4 segments, VOD and live, variant and audio rendition choice, encrypted HLS | client | See [Encrypted HLS](#encrypted-hls) |
| ISO/IEC 23009-1, DASH (`dash-runtime`; edition not recorded here) | Static and dynamic MPDs, see the table under [DASH](#dash) | client | See the table under [DASH](#dash) |
| MS-SSTR, Smooth Streaming (`smooth-runtime`) | Pull of live and VOD presentations | client | Protected content (refused) |
| IETF RFC 2326 (`rtsp-runtime`) and RFC 3550 (`rtp-packet`) | RTSP pull, aligned across tracks by RTCP | client | RTSP 2.0 (RFC 7826) is a separate feature, `rtsp2` |
| Adobe RTMP 1.0 (`rtmp-runtime`) | RTMP play | client | See `rtmp-runtime` |
| IETF draft-sharabayko-srt (`srt-runtime`) | SRT caller with passphrase encryption | client | Listener and Rendezvous roles |
| IETF RFC 3550, RFC 3551 payload type 33 (`rtp-packet`) | UDP and RTP sources with an RTP reorder buffer | client | Other RTP payload types |

## What is implemented

The sections below describe, in order: source selection, UDP and RTP, SRT, RTSP, buffer events, timeline jumps, encrypted HLS, the host contract, the clock and `Retry-After` handling, DASH, client certificates, and cookies and custom headers.

## Sources

`Config::kind` selects the source; `SourceKind::Auto` picks UDP for a `udp://` URL, RTP for an `rtp://` URL, RTSP for an `rtsp://` or `rtsps://` URL,
HLS for a `.m3u8`/`.m3u` URL path, DASH for a `.mpd` URL path, Smooth Streaming for a path whose last segment is `Manifest`, RTMP for an `rtmp://` or `rtmps://` URL, SRT for an `srt://` URL (all ASCII case-insensitive) and
TS-over-HTTP otherwise. An explicit kind wins over the extension (`SourceKind::Dash` plays an MPD served
from any path; DASH is HTTP-only, so `rtsp://` with `SourceKind::Dash` is `Error::UnsupportedScheme`).

TS-over-HTTP announces its tracks once: the first media of a connection is held until every elementary stream
the PAT/PMT declares and that has sent a packet has resolved (plus a 0.5 s settle for a stream that has not sent
yet), or 4 MiB of input, 1 s of media or 1 s of wall clock (whichever is first) has passed, then released behind ONE `Event::Tracks` with the whole resolved set, so a host can build its
pipeline from the first `Tracks`. A stream that resolves later is announced by a further `Event::Tracks` with the
merged set. Samples keep their order; `Status::Live` is delivered with the release.

## UDP and RTP

`udp://239.1.1.1:5000` plays MPEG-TS from plain UDP datagrams and `rtp://239.1.1.1:5000` from RTP (RFC 3551 payload type 33), unicast
or multicast; the host must be an IP literal (IPv6 in brackets) and the port is required. A `udp://@group:port` form (an empty user name)
is accepted. The host executes `Action::UdpBind { conn, addr, options }`: it binds `addr` (with `socket2`: `set_reuse_address`,
`set_recv_buffer_size`, `bind`, then `join_multicast_v4`/`join_ssm_v4` or the v6 forms as
`options.join` describes), and reports the bind with `Session::on_connected(conn)` (or a failure with
`on_closed(conn, Some(error), now)`). Every datagram it then receives goes to `Session::on_data(conn, datagram, now)`, one call
per datagram. `UdpConfig::new(options, reorder)` takes the caller's `broadcast_net::net::UdpOptions` (interface, source-specific multicast source (RFC 4607), `SO_RCVBUF`) and the
RTP reorder window (`reorder_packets`, `reorder_bytes`, `reorder_wait`) and the rule for a second SSRC on the port (`source`); `Config::udp` carries that value, plus an optional SDP document.

`UdpConfig::sdp` switches an `rtp://` source to an SDP-described H.264/AAC session: streams are chosen by media section (the `m=` port) and payload type within it, ambiguous sections are refused as `Error::InvalidConfig(ConfigField::UdpSdp)` and undeclared packets are reported as damage rather than dropped silently; RTP reorder does not apply there.

A plain UDP datagram must be a whole number of 188-byte packets that each start with the sync byte; anything else is dropped and counted.
RTP packets are put back in sequence order inside the window; a packet that does not arrive within `reorder_wait` (or a jump beyond the
window) is counted lost, duplicates and late packets are dropped, a backward jump beyond the window restarts the sequence
space with `Event::Discontinuity`, and a new SSRC does the same once it has proved itself (`UdpConfig::source`, a `rtp_packet::SourceLimits`: each other SSRC is held on its own probation, so a stray costs the followed source nothing and a restart is followed after `probation` packets; every packet of a source that is not followed is counted in `DatagramStats::late` and in a `Damage` naming how many). The wait, in packets of the sender, is `silence`: 128 packets are 5.1 s at 25 packets a second and 128 s at one a second, so a low-rate stream sets `silence` from its rate; it applies only when a source that was left comes back, a plain restart waits for its probation alone (`rtp_packet::SourceLimits` states the costs). `Session::datagram_stats()` reads the counters. Silence is handled exactly as for TS-over-HTTP
(`Config::ts_http`): start timeout, `Starved`, `Status::Stalled`, rebind (a new `UdpBind` or `UdpConnect` after `Close`) and backoff.

## SRT

`srt://host:port` connects to an SRT listener as the caller and plays its MPEG-TS (live mode). The host executes
`Action::UdpConnect { conn, host, port, options }` (with `socket2`: resolve the name, bind an ephemeral port, `connect`
to the peer), reports it with `Session::on_connected(conn)`, writes every `Action::Send { conn, bytes }` as one datagram and feeds
every received datagram to `Session::on_data(conn, datagram, now)`. The session drives `srt-runtime`'s handshake, ARQ receiver
(NAK, ACK) and TSBPD scheduler.

`SrtCallerConfig::new(timings, udp)` takes the caller's `SrtTimings` (`latency`, `stream_id`, `broadcast_net::timeouts::Timeouts`
with `handshake` and `read_idle`, the protocol `cadence`, `mtu`, `max_flow_window_size`, handshake retry bounds, SRT `arq` bounds and the required `drift_window`) and the required `UdpOptions`. An optional
`SrtEncryption::new(passphrase, SrtKeyLength)` and the required `entropy_seed`: 32 bytes from the host's CSPRNG
(`SrtEntropySeed::new`), supplied by the host; the session reads no randomness; it derives each connection's socket id, initial sequence number, salt and
stream key from the seed and an attempt counter, so a reconnect never reuses them. An `srt://` session without a seed fails to open
with `Error::InvalidConfig { field: "srt.entropy_seed" }`. The passphrase and seed are redacted in `Debug` and wiped on drop.

A refused handshake is a non-fatal `ErrorKind::SrtRejected { reason }` (`bad-secret` for a wrong passphrase) followed by the usual
backoff; a handshake that does not finish is `ErrorKind::SrtHandshakeTimeout`. `Session::datagram_stats()` counts lost, late,
duplicate, malformed and undecryptable packets. A silent peer (`timeouts.read_idle`) or a peer SHUTDOWN ends the link and a played
stream reconnects at once with fresh identifiers and an `Event::Discontinuity`; `close()` sends one SHUTDOWN datagram and then
`Close`. Not supported: rendezvous, listener mode, in-band key refresh.

## RTSP

Sources for SAT>IP tuners and IP cameras. RTP/RTCP travel interleaved over the RTSP TCP connection
(`RTP/AVP/TCP;interleaved`); UDP RTP is not supported. The host executes `Action::TcpConnect { conn,
host, port, tls }` (ports default to 554 for `rtsp`, 322 for `rtsps`; for `rtsps` the host performs
TLS and certificate validation, the session only sees plaintext) and reports the outcome with
`Session::on_connected(conn)` or `Session::on_closed(conn, Some(error), now)`. It then writes the
bytes of every `Action::Send { conn, bytes }` and feeds what it reads to `Session::on_data`.

The handshake is DESCRIBE, one SETUP per SDP media (H.264 and H.265 video, AAC audio; interleaved
channels 0-1, 2-3, ...), then PLAY. Track ids are the 1-based order of the played media. A relative
`a=control` resolves against the DESCRIBE `Content-Base` (else `Content-Location`, else the request URL
with a trailing `/`); an absolute control for another scheme, host or port skips that section, as does any
media the client cannot play (PCMU audio, application data); each skipped section is reported once
per DESCRIBE as a non-fatal `ErrorKind::TrackDropped` (`track_id` is the 1-based position of the `m=` line, not
the id of an announced track; the same media is not reported again on a reconnect to the same SDP, a different
SDP reports its own drops). An SDP
with nothing playable left fails: when a skipped section names an unsupported codec by `a=rtpmap` (PCMU,
...) the failure is ONE fatal `ErrorKind::UnsupportedCodec { fourcc }` (the `rtpmap` encoding name) and
the session goes silent instead of reconnecting; an H.265 section with decoding order numbers
(`sprop-max-don-diff` greater than 0) or a `tx-mode` other than `SRST` (RFC 7798) is not read and ends the same way with
`ErrorKind::UnsupportedRtpMode { track_id, mode }` (non-fatal, after its `TrackDropped`, when other sections play); a section that names no codec, or a played codec with an
unusable `a=fmtp` (an H.264 or H.265 section with no `a=fmtp` at all is playable: the parameter sets arrive in-band, RFC 6184 and RFC 7798, and
the track is announced when they do), or an SDP that does not parse, is an ordinary failed attempt (backoff and retry). At most
16 sections are played; a SETUP reply that repeats or overlaps an earlier track's
interleaved channels, or carries no `Transport`, fails the connection. `Event::Tracks` is
emitted before the first sample of every connection, `Event::Sample { join: None }` per access
unit, `Status::Establishing` on connect and `Status::Live` at the first sample. An `OPTIONS`
keepalive is sent at half the server's `Session` `timeout` (at most 3600 s, so always strictly before the
server expires the session; 30 s when none, or `timeout=0`, is declared); a non-success reply to it is ignored. `Event::Discontinuity` is emitted only
before the first sample of a connection that follows one that produced media (never for a connection
that failed or was redirected before playing); the end of a connection that had played reports
`Status::Reconnecting { attempt: 0 }` first. A session-level `a=control` is the URL of PLAY, the
keepalive and TEARDOWN. `close()` sends `TEARDOWN` before `Close`.
RTCP sender reports are forwarded to the depayloader; no receiver reports are sent. Sequence gaps
drop the damaged access unit and the stream continues (`Session::rtp_loss_count`); a malformed RTP
frame costs only itself (`Session::rtp_malformed_count`).

A `301`/`302`/`303`/`307`/`308` answer to a request is followed to its `rtsp://` or `rtsps://`
`Location` (never from `rtsps` to `rtsp`, at most `Config::max_redirects`; anything else, or a
missing `Location`, fails the attempt): the session asks for a `TcpConnect` to the new host and
port. Credentials follow only a redirect to the same scheme, host and port; to another authority
they are dropped, and a 401/407 there fails the attempt. A later reconnect starts from the
original URL. Digest `uri=` is the RTSP request URI in absolute form; for HTTP(S) requests it is
the origin-form request target (path and query), as RFC 7616 section 3.4 requires.

Credentials work as for HTTP (`Session::set_credentials`, Basic/Digest/Bearer through
`rtsp-runtime`): a 401/407 without credentials reports `Event::AuthRequired` and
`Status::WaitingForCredentials` and the session goes quiet on the open connection until
credentials arrive, which re-send the challenged request. Rejected credentials report
`Event::AuthRejected`. A 403 reports `Event::Forbidden`; a 404 on DESCRIBE reports
`Status::NotFound`. Reconnect and stall behaviour is exactly the TS-over-HTTP policy and uses the
same `Config::ts_http` values (`start_timeout`, `stall_notice`, `stall_reconnect`,
`backoff`). No `Event::Buffer` is produced for RTSP; `Config::extra_headers`
and cookies do not apply. Credentials in the URL's userinfo (`rtsp://user:pw@host/...`, also for
`http(s)://`) are percent-decoded into the initial credentials and stripped from request URIs; a
later `set_credentials` replaces them.

### RTSP 2.0 (feature `rtsp2`, off by default)

With the cargo feature `rtsp2` an RTSP source can play in RTSP 2.0 (RFC 7826), under a version policy
the caller sets in `Config::rtsp_version` (`Config::with_rtsp_version`). Without the feature the API, the
dependencies and the bytes sent are those of RTSP 1.0.

| `RtspVersionPolicy` | Behaviour |
|---|---|
| `Rtsp1Only` (what a `Config` that says nothing has) | RTSP 1.0, no probe, the bytes of the build without the feature |
| `Rtsp2Preferred(Rtsp2Settings)` | an `OPTIONS` in 2.0 without credentials first; 2.0 plays when answered in 2.0, 1.0 plays on the same connection when answered in 1.x or 505, and on one new connection when the server closes, is silent or cannot be read |
| `Rtsp2Only(Rtsp2Settings)` | the same probe; a 1.x answer or 505 ends the pull with a fatal `ErrorKind::RtspVersionUnavailable`, no answer ends it with the same error, not fatal, so the reconnect rules retry |

`Event::RtspVersion(RtspVersionChosen)` names the version, why (`RtspVersionReason`) and whether it is a
downgrade; a session with 1.0 only never emits it. A downgrade is something an attacker on the path can
cause (answering first in 1.0, or dropping the probe), after which Basic credentials cross a plain
connection in the clear; use `rtsps://` where credentials matter and `Rtsp2Only` where 1.0 must not be
played. Credentials are not sent before the version is known, and in 2.0 Basic is sent over TLS only
(`ErrorKind::RtspCredentialsWithheld` otherwise). What a server
answered is remembered for that server (scheme, host and port) for the lifetime of the `Session`, until a
connection to it fails before its first sample. No answer is not remembered: the next reconnect probes
again, which costs one more connection each time with a server that closes on a 2.0 request, as mediamtx
does. The rule is written in `rtsp_version`.

```rust,ignore
use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
use broadcast_client::{Config, SourceKind};
use broadcast_core::Profile;

let settings = Rtsp2Settings::preset(Profile::Device);
let config = Config::for_profile(Profile::Device, SourceKind::Rtsp)
    .with_rtsp_version(RtspVersionPolicy::Rtsp2Preferred(settings));
```

2.0 plays through the same `Action`s and the same sample path as 1.0 (track selection, depacketisation,
A/V alignment, stall and reconnect rules): DESCRIBE, SETUP with interleaved TCP, PLAY, keep-alive,
Digest, and TEARDOWN on close. A server's `PLAY_NOTIFY` is reported as `Event::RtspNotice` (end of stream
also reconnects); a `REDIRECT` is reported with its `Location` (credentials removed) and never followed, and
the pull ends with `ErrorKind::RtspRedirected`, also when the connection ends before the redirection is due; a `TEARDOWN` by the server reconnects. As in 1.0 there is
no UDP transport.

HLS (BC-3a): a single media playlist, or a master playlist with the variant chosen by
`Config::variant_policy` (`Event::Variants` reports the choice, `Session::select_variant` switches
and emits `Event::Discontinuity`). TS and fMP4 segments, VOD (`Status::Ended` once) and live
(blocking reload). Every request gets the origin-scoped auth layer and its own redirect budget.
Failed requests retry with the `Config::backoff` schedule the caller supplied and report `Status::Reconnecting`; a 404/410 playlist also reports
`Status::NotFound`; a timer or backoff entry below `TsHttpConfig::min_span` is refused at `Session::open`. A `429` or `503` with a `Retry-After` stretches the wait to at least that long on TS-over-HTTP, HLS and DASH (clamped to `TsHttpConfig::max_retry_after`; the HTTP-date form is counted as described under "Clock" below, TS-over-HTTP counts it from the response `Date` only), and each refused attempt reports one `Event::ServerRefused { status, retry_after, reason }`; `reason` is the response body only for `text/plain` (UTF-8 or no charset), control characters stripped, trimmed, at most `TsHttpConfig::max_refused_reason_bytes` bytes, never for 401/407, never a header value. A refused connection is closed at the response unless its `text/plain` body can become the reason; then it is closed as soon as that body is complete (`Content-Length` reached or `on_closed`) or the configured reason cap is captured. A segment's retries are counted per segment: its failures walk the schedule and the count resets only when that segment is delivered as media. A `200` whose body is not media for its container (an HTML error page, random bytes, an empty body, a fragment without its `mdat`) is a failed fetch, never a consumed segment. After `Config::max_segment_failures` (8) consecutive failures of one segment (`0`: the first is final; `u32::MAX`: retry forever) a VOD playlist ends with one fatal `ErrorKind::SegmentFetchFailed { status }`, and a live one skips the segment: one non-fatal `SegmentFetchFailed`, then `Event::Discontinuity`, and playback continues with the next segment. A playlist reload is retried until `Config::hls_bounds.max_playlist_failures` consecutive failures end the session with `ErrorKind::PlaylistFetchFailed` (`RetryLimit::Forever` retries for as long as the session runs). Init fetches time out after `request_timeout`. At most
`Config::max_inflight_segments` (4) segment/part requests are outstanding at once, however long the
playlist; after `Status::Ended` of an HLS session `reconnect()`, `select_variant()` and
`select_audio_rendition()` do nothing. Bodies are bounded (`max_manifest_bytes`, `max_segment_bytes`) and requests
time out (`request_timeout`, `segment_timeout`), and a media request that goes silent for `segment_inactivity_timeout` (10 s: no response head and no body byte; playlists exempt) is closed, reported as `Status::RequestStalled { resume }` and requested again on the retry schedule, as a `Range` request with `If-Range` for the missing bytes when its first response carried a strong validator and `Accept-Ranges: bytes` (the prefix is kept and a `206` that continues it is appended; a `200` replaces it), else as a whole request. A byte-ranged segment must come back as
`206` with a matching `Content-Range`, or as a `200` the range is sliced out of; anything else fails. Video samples carry a `join` decision (`JoinPoint` at the first random-access point, `Drop(_)` before it, `Keep` after; audio is `None`), so a mid-GOP join starts at an IDR and the host skips `Drop` samples exactly as for TS-over-HTTP. A TS-segment elementary stream that cannot be carried (SCTE-35, ID3 or private data, a subtitle without a sample entry) is reported once per track as a non-fatal `Event::Error { kind: ErrorKind::TrackDropped { track_id, stream_type, fourcc }, fatal: false }`; a stream with no playable track reports those and ends. The same holds for an fMP4 init: a track the demuxer cannot model is reported once per track id (an encrypted `encv`/`enca` sample entry as `ErrorKind::UnsupportedEncryption { method: "encv" }` — CENC/CBCS is never decrypted, whatever the playlist tags say — any other as `TrackDropped { fourcc: Some(..) }`), and a stream whose every track is skipped ends with a FATAL error of that kind, not `Ended`. A progressive MP4 served as HLS media is fatal `ErrorKind::UnsupportedContainer { reason: "non_fragmented_mp4" }`; a fragment whose sample data lies outside its own segment (absolute `tfhd` base-data-offset; CMAF uses default-base-is-moof) is lost and reported once as non-fatal `UnsupportedContainer { reason: "damaged_fragment" }`; a playlist or segment over `max_manifest_bytes`/`max_segment_bytes` reports `ErrorKind::BodyTooLarge { field }` once per field. Every segment is decoded with the init of its own `EXT-X-MAP` run (RFC 8216 §4.4.4.5), so an init change mid-playlist announces a new `Event::Tracks` after the `Event::Discontinuity`. Separate audio renditions are played by a second adapter
(`Config::auto_select_audio`, `Config::preferred_audio_language`, `Session::select_audio_rendition`);
audio track ids are offset by `AUDIO_TRACK_ID_OFFSET` (1000; a main-playlist track at or above it is
dropped and reported once as `ErrorKind::TrackIdReserved`), `Event::Tracks` carries the merged set
and `Event::AudioRendition` reports the active rendition. Subtitle renditions are not implemented: a `SUBTITLES` rendition is listed in `Event::Variants` (`renditions`) but never fetched, and no event reports it; fetching and rendering it is the host's job.

## Damage reports

Every source publishes what its reader skipped as
`events::Event::Damage(broadcast_core::damage::Damage)`, in order with the
samples around it, and `Config::damage_policy` is one policy for every source:
`Fail` on a severity ends the session at the report with one fatal
`ErrorKind::DamageRefused` after the report itself. The session applies it in one
place, whichever engine made the report.

Reported: everything a source's engine reports (see each crate's own list), the
RTP reorder buffer's and TS demuxer's losses on the UDP path, SRT's dropped runs,
what the RTP depacketiser lost (RTSP, and RTP with an SDP), what the FLV demuxer
skipped in an RTMP stream, a media section that cannot be played or whose `SETUP`
the server refused (the other sections still play), a malformed RTCP datagram and an arrival-time A/V alignment (once per
connection), and the HLS fetch failure that made a segment being given up on.

A strict policy sees more on an RTSP line than before. Losses on an RTSP source (each run of
lost packets and each access unit lost, `DamageKind::MediaUnitDropped`, `Severity::Degraded`) and a
media section it cannot play (`DamageKind::TrackDropped`) were counted only; they are now
reports. A caller whose policy fails on `Degraded` therefore ends an RTSP session that played on
before at the first loss, with `ErrorKind::DamageRefused`. Keep such a line playing with
`DamagePolicy::with_kind(DamageKind::MediaUnitDropped, Disposition::Report)`; the default policy
changes nothing.

## Read-ahead backpressure

A live source arrives at the rate it plays; a recording over HTTP arrives at network speed. Every
pull source honours one optional, caller-set read-ahead limit (`ReadAhead`, a required argument of
`tshttp::Config::new` with no default): `ReadAhead::Unlimited`, the host's explicit choice, paces nothing, and
`ReadAhead::time`, `ReadAhead::bytes` or `ReadAhead::time_and_bytes` bound how far delivered media
may run ahead of the position reported with `Session::on_playback_position`.

- **TS-over-HTTP** stops host reads: `Action::PauseRead { conn }` is emitted once either bound is
  reached and `Action::ResumeRead { conn }` once both fall under half of it (TCP flow control then
  holds the server). `Session::read_paused(conn)` answers the same question.
- **RTSP over interleaved TCP** does the same for its one connection, and a deliberate pause is not
  a stall: the stall notice, no-data starvation and stall reconnect do not run while reading is
  paused.
- **HLS, DASH, Smooth** stop scheduling the next segment or fragment request while the gate is
  closed, and a request already in flight completes; nothing is emitted for a connection, so
  `Session::read_paused` stays `false`. A DASH session with a limit configured issues one media
  request per representation at a time, because the runtime otherwise offers a static
  presentation's whole segment list at once.

The measure and its hysteresis live in one place (`read_ahead.rs`) for every source: media time is
the latest delivered presentation end minus the playback position, and bytes are the media the player
has not passed yet, segments still arriving included. Playlists, answers and other bytes that are no
media do not count. Unplayed media stays under the byte limit plus the requests or the access unit in
flight, and a reader whose player has nothing left to play is never held: report the position of the
frame on screen, the session asks for a wake (`Action::WakeAt`) if that was the last one. Only audio
and video are measured, so a stream of data tracks alone is not paced. A limit with no bound, or a zero bound, is
`Error::InvalidConfig(ConfigField::ReadAhead)`. UDP, RTP, SRT and RTMP are not paced: a slow host
drops datagrams at the socket and `srt-runtime` bounds what it holds.

## Buffer events

`Event::Buffer(Start|Pause|Resume)` has two engines. Live TS-over-HTTP is driven by
`buffering-runtime` (`Config::buffer`). HLS (live and VOD) and finite TS (a response with
`Content-Length`, `Event::Finite`) use a deterministic playout gate (BC-5, `Config::playout`,
`PlayoutConfig`): `Start { at }` once every rendered track has buffered `start lead` past the
origin (the first sample of the first rendered video track, else audio; the minimum of the
tracks' media ends decides), at the end of the stream if it ends first; `Pause` when the playback
position reported with `Session::on_playback_position` reaches `pause_lead` (default 0) of the
buffered media and the stream has not ended; `Resume` once the lead past the held position reaches
the resume lead, or at once when the stream ends while paused. A position the host reported before
`Start` is discarded at `Start`: report the position again only after applying `Start.at`. `BufferEvent::Pause` carries `reason: PauseReason` (`NoData`, `DataArriving`, `Discontinuity`, `Reprime`): live TS-over-HTTP maps `buffering-runtime::Reason` (a silent source gives `NoData`, a lead that exhausts while chunks still arrive gives `DataArriving`, a baseline reset gives `Discontinuity`, a voluntary re-prime gives `Reprime`); playout pauses report `DataArriving`. `Session::buffer_stats()` returns `BufferStats` (`stalls`, `reprimes`, `discontinuities`, `longest_freeze`) for the live TS-over-HTTP controller.

A `Discontinuity`, `rejoin()`,
variant switch or `reconnect()` resets the gate and `Start` fires again from the new timeline. Leads: `vod_start_lead` 1 s, live HLS
`min(3 x EXT-X-TARGETDURATION, live_start_lead)` with `live_start_lead` 6 s,
`resume_lead` defaults to the start lead and is never less than `pause_lead` plus 1 us (a
smaller value would pause and resume on every update). A `set_rendered_tracks` made before the gate
engages (finite TS) is applied when it does. Separate audio renditions join the minimum.

Offline replay: set `Config::record_buffer_inputs` and drain `Session::drain_buffer_inputs()` (bounded by `max_recorded_buffer_inputs`, drops counted by `dropped_buffer_inputs()`); with `buffer_input_log_config()` and `buffer_input_log_seed()` the inputs form a `buffering_runtime::input_log::InputLog` whose text replays through `InputLog::replay`.

## Timeline jumps

A new timeline that no TS discontinuity flag announces (origin restart, a recorder looping a file, a
channel swap behind one URL) is detected by the session itself (`Config::timeline_jump`,
`TimelineJumpConfig`, on by default; `None` disables it). Per video track, between consecutive kept
samples (`join` not `Drop`), a step below `-backward` (1 s) or above the session-clock time
between the two deliveries plus `forward_slack` (5 s) starts a new timeline; inside one burst the
elapsed time is zero. Audio is watched the same way only for the first rendered audio track of a
stream without video. Before the first sample of the new timeline the session emits
`Event::Discontinuity`, re-arms the join, hints `PcrDiscontinuity` (live TS), and resets the playout
gate, so `Start`/`Resume` follows from the new timeline's media. B-frame reordering stays far inside
the backward threshold. Applies to TS-over-HTTP, HLS (main and audio rendition) and RTSP.

After a detected jump every other track delivers nothing until its first sample lies within
`forward_slack` of the new timeline's first sample (trailing samples of the old timeline queued
behind the late video sample are dropped, counted by `Session::stale_samples_dropped()`). A PCR
discontinuity that coincides with a jump hints and re-arms once. A reconnect, a `Discontinuity`
from a new connection or a jump re-arms the live join and the buffering controller (the reconnected
stream waits for an IDR and `Start`/`Resume` follow from the new timeline). Buffer positions
are the time stamps converted to 27 MHz; a timeline whose first kept sample has a negative time stamp
(a jump whose unrolled timestamps go below zero) is measured from that sample, so `0` is the first
kept sample and positions never clamp to a flat zero.

## Encrypted HLS

`METHOD=AES-128` playlists are decrypted inside the session: the key request is a normal request
(origin-scoped credentials, cookies and `extra_headers`, own redirect budget, `hls_key_timeout`,
`max_key_bytes`, shared retry/backoff) and the key is cached for the session. `Event::Error { kind,
fatal }` reports why playback cannot proceed: `ErrorKind::UnsupportedEncryption` (SAMPLE-AES,
FairPlay/Widevine key formats, ...) is fatal immediately; `KeyFetchFailed`, `BadKey` and
`DecryptFailed` are reported once while the session retries and become fatal after
`Config::max_key_failures` consecutive failures. A failed `EXT-X-MAP` initialization-section fetch (any
status, a transport error, a timeout) is retried the same way, VOD and live alike, and reported as
`ErrorKind::InitFetchFailed { status }`, and an init that arrives but holds no `moov` box as
`ErrorKind::InitDecodeFailed`: once while retrying, fatal after `max_key_failures` consecutive failures
with no decoded samples in between. A fatal error closes all connections and the session
goes silent. 401/403 on a key request stay `AuthRequired`/`AuthRejected`/`Forbidden`.

## Host contract

- Drive the session with `poll(now)` until it returns `None` and drain `next_event()` after EVERY callback
  (`on_response`, `on_data`, `on_closed`, `on_connected`, `on_playback_position`, `set_credentials`,
  `reconnect`): actions and events are produced inside the callbacks, not only by `poll`.
- `on_response(conn, status, headers, now)` takes the host clock at which the response head
  arrived, so a redirect or 401 replay after a long blocking reload gets a fresh deadline and cookie
  `Max-Age` counts from the response.
- Live TS decides `Event::Buffer` inside `on_playback_position(position: Option<Clock27>, now)`: a host that never calls it
  gets no `Start` at all, and calling it less often than every display tick only delays `Start` (a
  captured stream missing a declared audio started at 5.3 s with ticks only after the data, 1.6 s with
  a tick per chunk); call it every display tick (`pos` is `None` before `Start`). `Start.at_27mhz` / `Resume.at_27mhz` are the 27 MHz position the
  player must set (the sample-time domain of the samples); a demuxer-level discontinuity (PCR
  discontinuity flag, re-anchor) is invisible to the host except through these events, so `Resume.at`
  can jump.
- Live TS rendered set: until `set_rendered_tracks` is called the buffer controller judges the default
  set, the lowest `TrackId` of each kind among the announced tracks (`Session::default_rendered_tracks()`
  returns `(video, audio)`; it moves when a lower id is announced later, not by announce order). The session
  runs ahead of the player, so `set_rendered_tracks` may name a track that already emitted samples: the
  controller is seeded from the progress the session kept for it (media end from the join point, audio
  past the join PTS), so a late declaration neither pauses nor blinds the controller. A track that never
  emitted is waited for as before. `rejoin()` and a timeline discontinuity discard that progress. The
  HLS/finite playout gate uses the same default rule. The default treats every video codec as video
  (AVC, HEVC, VVC, AV1, VP9, VP8, MPEG-2) and gives each video sample a join decision: the NAL-aware
  `LiveJoin` for AVC/HEVC/VVC, and for the others the first sync sample is the join point (`JoinPoint`,
  earlier samples `Drop`, leading pictures before the join point in presentation order `Drop`).
- Live TS declaration semantics (`set_rendered_tracks`): an id no `Event::Tracks` has announced is ignored,
  remembered, applied when a later announcement names it, and reported once per declaration as a non-fatal
  `ErrorKind::UnknownRenderedTrack { track_id }` (nothing is reported before the first announcement; a
  declaration made earlier simply waits for it). A non-empty declaration none of whose ids is announced
  renders the default set meanwhile (a typo never freezes `Start`); an empty declaration renders nothing. A
  declared track that vanishes (PMT drop, reconnect to another stream) and comes back under a new id (the
  demuxer never reuses an id) is replaced by the lowest announced track of its kind (video or audio) that the
  host did not declare itself, so an explicit video+audio declaration keeps playing across a PMT flip; if the
  original id returns it wins again. HLS and RTSP sessions pass the declaration through unchanged (the HLS
  playout gate waits for a declared separate audio rendition until it is announced).
- Every new TS-over-HTTP connection announces its own track set: `Event::Tracks` is the full set, so a track the
  new connection does not carry is absent from the first `Tracks` after the reconnect (and from
  `default_rendered_tracks()`), never a union with the old connection's.
- Output is independent of how the host chunks the bytes: the `Sample` sequence (track, pts, dts, join, data) and
  the position of every `Discontinuity` among the samples are identical for every read size at a given
  arrival-clock policy. What depends on arrival time, by nature, is: `Buffer` events, `Status`/`Starved`, the
  grouping and timing of `Tracks`/`DisplayChanged` (the hold releases at the first read boundary at which its
  condition holds), and timers (a connection with no sample within `start_timeout` reconnects at a
  read-quantised byte offset).
- `Action::HttpRequest::byte_range` is `Option<broadcast_core::range::ByteRange>` (first and last inclusive); the host renders the `Range` field with `broadcast_net::range::range_header` and sends the headers as given. A response to an empty range is refused with `HeadVerdict::Refused`, whatever its status.
- `Action::WakeAt(t)` means "poll at or after `t`"; the session drops one that is not after the `now` of
  the poll that would return it.
- HLS: the final (post-redirect) URL of a playlist response is the base of its relative segment, key
  and map URIs (RFC 3986 section 5.1.3); credentials stay scoped to the session origin.

- `Session::close()` is terminal: queued actions other than `Close` are dropped, every live connection gets
  exactly one `Close` (RTSP first queues a `Send` carrying `TEARDOWN` when a session was set up), then `poll` returns the `Close`s and `next_event` the events already owed, in order, and both then return
  nothing. A response, data or close callback for a connection the session already closed is ignored.
- `Action::WakeAt(t)`: poll again at or after `t`. A host that polls only at `WakeAt` times sees every timer
  (start timeout, stall notices, stall reconnect, backoff, keepalive, HLS retries) of all three sources.
- `Session::set_credentials` returns `Err(Error::InvalidCredentials)` for a token, user name or password with
  control characters and keeps the previous credentials. A `stale=true` Digest re-challenge is replayed once
  per request; a second one is `Event::AuthRejected`.
- `Config::max_queued_events` (default 100 000) bounds the whole event queue of a host that does not drain
  `Session::next_event`: transient `Status`/`Starved` events coalesce to the latest, then the oldest `Sample`s
  are dropped (counted by `Session::dropped_events()`), each burst leaving one `Event::Discontinuity`;
  tracks, errors, buffer events and terminal statuses are never dropped. `Config::max_queued_bytes` (default
  256 MiB) is the same bound on the queued `Sample` payload bytes, so a few very large samples cannot outgrow the
  event count.
- Redirects are followed only to `http`/`https` targets and never from `https` to `http`. A 401/407 from an
  origin other than the session origin is a connect failure (backoff), never a credential prompt.
- Live TS-over-HTTP holds the first media of each connection behind ONE `Event::Tracks`. The hold ends when
  every declared stream has resolved, or when every declared stream that has carried a payload packet has
  resolved and 0.5 s (media time or session clock) have passed since the last one did: a declared stream that
  sends nothing is never waited for. Backstops: `Config::tracks_hold` (`TracksHold::Bounded` with a 1 s wall and a 1 s media bound),
  `tracks_hold_max_input_bytes` (4 MiB), `tracks_hold_quiet_input_bytes`
  (512 KiB); a stream that sends but does not resolve (scrambled, sparse data) costs up to the wall limit.
  A host with a tighter first-frame budget lowers the `max_wall` of `TracksHold::Bounded`, or sets
  `TracksHold::Off` to disable the hold and take tracks as each stream resolves.
  After the first media, `Start` also waits for a PMT-declared audio/video stream that has no track yet, at most
  `Config::start_pending_track_wait` (default 1.5 s; `0` starts on the tracks announced so far, which can
  flap `Start` then `Pause` when audio arrives late; `u64::MAX` waits until the first `Start`) and
  `Config::start_pending_track_hard_cap` (default 4 s; `0` adds no cap, so only
  `start_pending_track_wait` applies): the effective wait while a PMT-declared audio stream is still
  unresolved is the larger of the two, so a late-resolving audio track no longer makes `Start` fire on
  video alone. While the first `Start` is held the session emits `Status::AwaitingTracks` once, and when the
  wait expires with audio still unresolved it emits a one-shot, non-fatal
  `ErrorKind::PendingTrackUnresolved { kind: StreamKind::Audio }`. With a start lead
  below the default 1.8 s (zenith-tv: 0.5 s) and a first-frame budget to protect, 0.5 s to 1 s covers the measured
  audio resolution gaps (0.16 s to 0.48 s of media) at a bounded cost; `0` gives the earliest `Start`.
  `Session::open` returns `Error::InvalidConfig` when the quiet limit is `0` or exceeds the input limit.
  It also rejects every other value that silently disables output: `max_queued_events`, `max_queued_bytes`, `max_manifest_bytes`,
  `max_segment_bytes`, `max_key_bytes`, `request_timeout`, `segment_timeout`,
  `segment_inactivity_timeout`, `hls_key_timeout`, `timeline_jump.backward` and `timeline_jump.forward_slack` of zero, an invalid
  `dash` field (see the clock section), and a
  `buffer` that `buffering_runtime::ControllerConfig::validate` rejects. `ts_http` values are validated, never repaired: `TsHttpConfig::new` is fallible and a sub-`min_span` timer is refused; `max_key_failures: 0` is refused instead of behaving as `1`, `max_segment_failures: 0` makes the first segment failure final, and a
  playout lead that the stream cannot reach (`u64::MAX`) keeps the gate closed.
  The hold never changes the sample sequence (track, pts, dts, sync flag, join decision, bytes): it is
  identical to the disabled hold. Host contract: the held samples are delivered as one burst behind the
  `Tracks`, up to the hold long; `Buffer::Start` follows within a few hundred ms. A host must accept that
  burst without lateness-based dropping and without a decoder input queue smaller than the hold (1 s of
  media by default). Before the early release, a captured rai-gulp run with a 3 s hold released 401
  samples in one burst before `Start` (229 with no hold); those samples match the no-hold run byte for byte,
  so a decode failure after such a burst is host-side.
- `Action` implements `Debug` without header values or `Send` payloads.
- `select_audio_rendition` after `Status::Ended` is accepted and ignored; so are `select_variant` and
  `reconnect` for HLS and DASH (a finite TS source restarts on `reconnect`). A DASH `reconnect` starts over
  from a fresh MPD request and announces `Event::Discontinuity` first; cookies and credentials are kept.
- `Event::AuthRequired::resource_metadata` is chosen by the server that sent the challenge: validate it
  (https, expected host, no private/loopback address) before fetching it.
- After a fatal `Event::Error` the session emits nothing further.

## Clock, `Retry-After` dates and the DASH knobs

The session never reads a clock. Besides the monotonic `now` every call takes, a host can give it
the UTC time once:

- `Session::set_wall_clock(unix: jiff::Timestamp, now: Instant)`: "at the monotonic instant `now` my UTC clock read
  `unix`" (POSIX time, no leap seconds). Read both clocks back to back. Call it any time and as often as you
  like (after `open` and before the first `poll`, every ten minutes, on a system clock-change notification,
  after a device wakes): the latest call replaces the previous anchor, an earlier `now` than a previous call
  is accepted, no value is rejected.
- What it changes today: an HLS `429`/`503` whose `Retry-After` is an HTTP-date (RFC 9110 5.6.7: IMF-fixdate,
  RFC 850 and asctime forms) waits until that date, counted from the anchor, clamped to 60 s like the
  delta-seconds form, and never shorter than the backoff step. With no anchor the date is counted from the
  response's own `Date` header (the server's clock cancels out); with neither the header is ignored as before.
  A date in the past waits nothing extra; garbage is ignored.
- DASH uses the anchor for dynamic MPDs only (segment availability and the live edge are defined on UTC); a
  static MPD and every other source need no clock. The anchor is the second rung of the clock ladder: a
  measured `UTCTiming` comes first (it is the packager's own time authority, sampled by the session through
  its own requests), then `set_wall_clock`, then the MPD response's `Date` header; with `DashClockPolicy::PreferHost`
  the host clock comes first and no `UTCTiming` request is made. A dynamic MPD with no source at all is the
  fatal `ErrorKind::ClockUnavailable`. Call `set_wall_clock` between `Session::open` (which performs no I/O)
  and the first `poll`; calling it later or again is fine and a step is detected and followed.
- `Event::ClockSynced { source: ClockSource, uncertainty_us }` is emitted by the DASH source when it first has
  a UTC clock and when the clock's source changes (not on a re-sync from the same source), before the first
  sample that depends on it. `ClockSource` is `UtcTiming`, `Host` or `MpdDate`; `uncertainty_us` is the
  half-width of the error bar.
- `Action::HttpRequest::method` is an `http::Method`, `GET` or `HEAD` (the DASH `http-head` clock method issues
  `HEAD` for a `UTCTiming` element): pass `method` through and do not assume GET. A `HEAD` response has no
  body; the session ignores its `Content-Length`.
- `Config::dash: DashConfig` holds the DASH-only knobs (`clock_policy`, `utc_timeout` 2 s, `utc_wait`
  5 s, `utc_max_rtt` 2 s, `utc_resync` `Some(600 s)`, `host_clock_uncertainty` 500 ms, `live_delay: Option<Duration>`,
  `availability_margin`, `early_retry` 250 ms, `early_retry_cap`, `early_grace` 1 s, `min_mpd_refresh` 1 s,
  `missing_tail_max`, `forced_resync_min_gap`, `http_ntp_resolution`, `live_delay`,
  `use_availability_time_offset`, `cross_origin_urls`), every span a `Duration`. `Session::open` rejects, as
  `Error::InvalidConfig { field: "dash.<name>" }`, a zero `utc_timeout`, `utc_wait`, `utc_max_rtt`,
  `utc_resync` (`Some(Duration::ZERO)`), `early_retry` or `min_mpd_refresh`, and a `utc_wait` shorter than
  `utc_timeout`; it does so for every source kind, because a config is a value, not a promise to play DASH.
  `utc_resync: None` never re-syncs on age; any `Duration` is accepted, zero excepted, and zero is accepted
  for `host_clock_uncertainty`, `availability_margin`, `early_grace` and `live_delay`.

## DASH

`SourceKind::Dash` plays an MPD through `dash-runtime`: static (VOD) and dynamic (live) presentations,
`SegmentTemplate` (`$Number$`, `$Time$`), `SegmentTimeline`, `SegmentList` and `SegmentBase` with a `sidx`
(on-demand profile), multiple Periods, fMP4/CMAF segments. The host makes the requests the session asks for
and answers them exactly as for HLS; what differs is below.

**Host contract.**
- `set_wall_clock` between `open` and the first `poll` (see the clock section): without it a dynamic MPD with
  neither `UTCTiming` nor a `Date` header is fatal. Static MPDs need nothing.
- Pass `Action::HttpRequest::method` through (`HEAD` occurs) and honour `byte_range` (`(offset, length)`):
  init segments, `sidx` indexes and on-demand subsegments are byte-range requests. A server that ignores `Range`
  and answers `200` with the whole file is handled (the range is cut out); a `206` must carry an exact
  `Content-Range`.
- The MPD refresh is conditional: the session sets `If-None-Match` / `If-Modified-Since` from the last
  `ETag` / `Last-Modified`, and a `304` is accepted. Report response headers verbatim, `Date`, `ETag`,
  `Last-Modified` and `Set-Cookie` included.
- Cookies, `Config::extra_headers` and credentials ride on every request to the session origin (the MPD's) and on
  no request to another origin: a `UTCTiming` server or a CDN `BaseURL` on another origin gets none. Redirects
  follow `max_redirects` per request; the final URL of an MPD redirect becomes the base of every relative
  reference (ISO/IEC 23009-1 A.11), a `Location` element in the MPD wins over it.
- Samples carry the container media timeline (`tfdt`), not a Period-rebased one. `Event::Discontinuity` marks a
  Period that does not continue the previous one (no `urn:mpeg:dash:period-continuity:2015` signal or a changed
  init), a skipped segment and a live join that fell behind.

**Shared knobs.** `max_redirects`, `extra_headers`, cookies, `variant_policy` (`max_bandwidth`, `max_height`,
`supported_codecs`), `preferred_audio_language`, `auto_select_audio`, `backoff`,
`max_segment_failures`, `max_inflight_segments`, `request_timeout` (MPD, init, index), `segment_timeout`, `segment_inactivity_timeout`,
`max_manifest_bytes` (MPD), `max_segment_bytes`, `max_key_failures` (consecutive init and MPD-parse failures), `DashBounds::address` and `DashBounds::utc_max_body_bytes`,
`playout`, `timeline_jump` and `max_queued_events` apply as for HLS. A `UTCTiming` request is bounded by
`dash.utc_timeout` and its body by `DashBounds::utc_max_body_bytes` (which the host supplies). `Config::hls_key_timeout` and `max_key_bytes` are HLS-only.

**What the host sees.** `Event::Variants` lists the Representations of the video AdaptationSets of the current
Period in MPD order (`VariantInfo::url` is the Representation's initialization URL) and, as `renditions`, the
audio AdaptationSets (`name` is the first `Label`, else `@lang`, else the first Representation's `@id`; `default`
is Role `main`; `url` is the init URL). It is emitted once per Period. `select_variant(i)` takes an index into
those variants, `select_audio_rendition(Some(i))` an index into those renditions (`None` stops audio; it starts
again with a later `Some`). A choice takes effect at the next segment boundary and is kept across Periods by
Representation properties (bandwidth, size, codecs) and by rendition name and language, else the Period's own
pick stands. Automatic audio selection follows `preferred_audio_language` (BCP 47 prefix, ASCII
case-insensitive, never a commentary or description role), then Role `main`, then the first set;
`auto_select_audio = false` plays video only until a rendition is chosen. Track ids are 1-based, video then
audio, session-global and stable across a Representation switch (`AUDIO_TRACK_ID_OFFSET` is HLS-only).
`Status`: `Establishing` at the first successful response, `Live` at the first sample, `NotFound` for a 404/410
of the first MPD, `Reconnecting` from every scheduled retry, `Ended` when every selected segment of a
presentation that ends was delivered. The playout gate runs in VOD mode for a static MPD and in live mode for a
dynamic one, with a start lead of `min(3 x maxSegmentDuration, playout.live_start_lead)`.

**Errors.** `MpdParse { reason }` (`xml`, `invalid_utf8`, `not_mpd`, `invalid`, `too_large`; non-fatal, once per
kind until samples arrive, fatal after `max_key_failures` consecutive bodies with no good MPD between),
`MpdInvalid { reason }` (no Period, no playable Representation, missing `availabilityStartTime`; fatal),
`UnsupportedAddressing { reason }` (an `MPD@type="list"` presentation is fatal, as `presentation_type_list`; a Representation that cannot be addressed
or leaves the MPD origin under `cross_origin_urls = false` is dropped, non-fatal, and fatal only when nothing is
left), `UnsupportedFeature { feature }` (`preselection`, `xlink`, `mpd_patch`, `event_stream`, `low_latency`,
`utc_timing_scheme`, `utc_cross_origin`; once per feature per session, never fatal), `LiveEdgeLost` (the session
fell outside the time-shift window and continued at the oldest segment still there, with a `Discontinuity`),
`ClockUnavailable` (fatal), plus the shared `UnsupportedEncryption`, `TrackDropped` (subtitles, TS and WebM
segments, trick modes, dependent Representations), `UnsupportedContainer` (`non_fragmented_mp4` is fatal),
`SegmentFetchFailed` (fatal for a static MPD at `max_segment_failures`, a skipped segment plus a `Discontinuity`
for a live one), `InitFetchFailed`, `InitDecodeFailed` and `BodyTooLarge`.

**Supported and not.**

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ISO/IEC 23009-1, static MPD | VOD play to `Ended` | client | Seeking |
| ISO/IEC 23009-1, dynamic MPD | Live edge, time-shift window, refresh (needs a clock, see above) | client | none known (not compared with the text) |
| ISO/IEC 23009-1, segment addressing | `SegmentTemplate` (`$Number$`, `$Time$`, `$Bandwidth$`, `$RepresentationID$`, widths), `SegmentTimeline`, `SegmentList`, `SegmentBase` with `sidx` | client | Hierarchical `sidx`, open-ended byte ranges, `data:` URLs, segment sequences, `MPD@type="list"` (typed errors) |
| ISO/IEC 23009-1, Periods | `period-continuity` is honoured; `period-connectivity` is treated as a discontinuity | client | none known (not compared with the text) |
| ISO/IEC 23009-1, `UTCTiming` | `direct`, `http-xsdate`, `http-iso`, `http-ntp`, `http-head` | client | `ntp` and `sntp` (skipped with `UnsupportedFeature`) |
| ISO/IEC 23009-1, `BaseURL` | Alternates and DVB `@priority` | client | `@weight` is not used |
| ISO/IEC 23009-1, Representations | Video and audio Representation switching, audio set switching (`select_variant`, `select_audio_rendition`) | client | Automatic ABR |
| ISO/IEC 23009-1, low latency | Played at segment granularity (`UnsupportedFeature { feature: "low_latency" }`) | client | Part-level low-latency play |
| ISO/IEC 23009-1, events and patches | `EventStream`, `InbandEventStream`, `Preselection`, MPD patch and xlink are reported and not used; xlink `resolve-to-zero` is honoured | client | Using them |
| ISO/IEC 23009-1, tracks | Video and audio in fragmented MP4 | client | Subtitles, WebM, MPEG-2 TS segments and trick modes are dropped (`TrackDropped`) |
| ISO/IEC 23001-7, CENC and CBCS | Encrypted streams are refused (`UnsupportedEncryption`) | client | Decryption |

**Verification.** `tests/it/dash_matrix.rs` injects 45 fault kinds (transport and status faults, `UTCTiming`,
MPD-refresh, Period-churn, `sidx`, `425`/`Retry-After`, container and host-clock faults) into eight presentation
shapes at each request class, once and permanently, and asserts the fault was applied; its exhaustiveness guard
fails when a fault or request class has no row. The `dash_session` fuzz target drives a whole `Session` over DASH.
`tests/e2e_livesim2.rs` plays 30 s of live DASH from DASH-IF livesim2 (pinned) over real HTTP in seven shapes
and asserts samples flow, no segment is requested before it exists (strictly so under an exact host clock),
and no segment is missing or repeated. It skips loudly when livesim2 is not installed and fails under
`REQUIRE_LIVESIM2=1` (the `dash-e2e` CI job). `tests/it/no_clock_guard.rs` bans clock reads in this crate and in
`dash-runtime`.

## Client certificates (mTLS)

`Config::client_identity` takes a `ClientIdentity`: `ClientIdentity::pem(cert_chain_pem, private_key_pem)`,
`ClientIdentity::der(chain, key)` or `ClientIdentity::handle(id)` (an opaque id the host resolves against its keychain, so the session
never holds key material). The session performs no TLS: every action the host executes over TLS, `Action::HttpRequest` for an `https`
URL and `Action::TcpConnect` with `tls: true` (RTSPS), carries `identity: Option<Arc<ClientIdentity>>`, and the host presents it when
the server asks for a client certificate (`pem_parts()`, `der_parts()` and `handle_id()` give the host the material). By default the
identity is offered only to the session URL's own origin (`ClientIdentityScope::SessionOrigin`), so a redirect to, or a manifest naming,
another host does not receive it; `ClientIdentityScope::AnyHttps` offers it everywhere. Malformed PEM or DER fails `Session::open` with
`Error::InvalidConfig { field: "client_identity" }`. The key is wiped on drop and redacted in every `Debug`.

## Cookies and custom headers

Responses of the session origin may set cookies (`Set-Cookie`, any status including 401 and 3xx);
the jar is host-only and scoped to the origin, honours `Path` (RFC 6265 path-match), `Secure` and
`Max-Age` (relative to the session clock) and ignores `Domain` and `Expires`. A `Secure` cookie from an `http` origin, a `__Secure-` cookie without
`Secure`, a `__Host-` cookie without `Secure` and `Path=/` (or with `Domain`) and a `Path` over 1024 bytes
are rejected. Cookies ride on every
request to the origin (TS-HTTP and HLS playlists, segments, reconnects) and never to another origin.
Seeded cookies obey the same rules (over 4096 bytes dropped; `__Secure-`/`__Host-` names only on an
`https` origin) and the `Cookie` header is capped at 16 KiB. Seed with `Config::initial_cookies`; persist with `Session::cookies()` (values are secrets, never in
`Debug`). `Config::extra_headers` are sent only to the origin and validated at `Session::open`
(`Error::InvalidHeader`; `Authorization`, `Cookie`, `Host`, `Content-Length`, `Transfer-Encoding`,
`Connection`, `Range` are `Error::ReservedHeader`).

## Quick start

The library supplies no default `Config`: the host builds one with
`Config::new(limits, timings, retry, engines, sources, buffer)` from caller-built
`SessionLimits`, `SessionTimings`, `RetryBounds`, `EngineBounds`, `SourceTuning` and
`buffering_runtime::ControllerConfig` values, or with
`Config::for_profile(profile, source)`, which builds each of them from its `Profile` preset.

```rust,ignore
use broadcast_client::Session;
use broadcast_core::stage::Instant;
use url::Url;

let now = Instant::from_micros(0);
let mut session =
    Session::open(Url::parse("http://example/live.ts").unwrap(), config, now).unwrap();
while let Some(action) = session.poll(now) {
    // The host performs the I/O `action` asks for and feeds the response back.
    let _ = action;
}
```

## HTTP range reads for remote MP4

`mp4_range::RangeReader` drives the `isobmff` reader over HTTP byte ranges
without an HTTP client of its own. It coalesces: a structure demand shorter
than the caller's `min_fetch` fetches that many bytes, and later demands
inside the window are answered from it, so a remote `moov` costs a bounded
number of requests however far into the file it sits. The caller performs
each `RangeAction::Fetch` request and reports the answer through `on_status`
and `on_range`; a server that ignores `Range` (`200`) or refuses it (`416`) is
the typed `RangeError::RangeNotSupported` / `RangeNotSatisfiable`.

```rust,no_run
use broadcast_client::mp4_range::{RangeAction, RangeReader};
use isobmff::{Limits, ReaderConfig};

let limits = Limits::for_profile(broadcast_core::Profile::Server)
    .with_max_depth(16)
    .with_max_moov_bytes(256 << 20)
    .with_max_samples_per_track(50_000_000)
    .with_max_sample_bytes(64 << 20)
    .with_max_fragment_bytes(64 << 20)
    .with_max_metadata_item_bytes(16 << 20)
    .with_max_items(1 << 20)
    .with_max_properties(1 << 20)
    .with_max_references(1 << 20)
    .with_max_fragment_samples(1 << 26)
    .with_max_item_ranges(1 << 20)
    .with_max_zero_width_trun_samples(1 << 20)
    .with_max_remembered_indexes(16)
    .with_max_carried_box_bytes(0)
    .with_max_resync_scan_bytes(64 << 20)
    .with_max_mdat_ranges_per_fragment(1 << 16)
    .with_max_top_level_boxes(1 << 20);
let mut reader = RangeReader::new(ReaderConfig::new(limits), 64 * 1024);
loop {
    match reader.poll().unwrap() {
        RangeAction::Fetch { offset, len } => {
            let _range = (offset, len); // the host performs the range GET here
        }
        RangeAction::Done => break,
        _ => {}
    }
}
```

This is a standalone helper: it is not (yet) a `Session` source kind, so a
host that wants a remote MP4 index drives `RangeReader` alongside its session.

## Feature flags

| Feature | Default | Effect |
|---|---|---|
| `serde` | no | `Serialize` on `TsHttpConfig`, `TracksHold`, `ReadAhead` and `ConfigError`, forwarded to `broadcast-common`, `broadcast-core`, `broadcast-net`, `transmux` and `buffering-runtime`. `TsHttpConfig` is serialize-only. |
| `rtsp2` | no | RTSP 2.0 (RFC 7826) for RTSP sources under `Config::rtsp_version`, through `rtsp-runtime`'s `rtsp2`. |
| `test-seams` | no | Hidden hooks for this crate's own test suites (renamed from `__test-seams`). Not public API. |

The crate is `std`-only and has no `std` feature.

## Design notes

The session design, the host contract and every decision behind it are in [`docs/broadcast-client/DESIGN.md`](https://github.com/fishloa/rust-broadcast/blob/main/docs/broadcast-client/DESIGN.md). The DASH path is covered by a table-driven fault matrix with an exhaustiveness guard and a livesim2 end-to-end test.

## Related crates

`hls-runtime`, `dash-runtime`, `rtsp-runtime`, `rtmp-runtime`, `srt-runtime`, `transmux`, `rtp-packet`, `broadcast-auth` and `buffering-runtime` (the policy and protocol engines this session drives).

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
