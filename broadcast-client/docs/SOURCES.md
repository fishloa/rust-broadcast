[broadcast-client: sources][sources] · [broadcast-client README][crate-readme] · [docs.rs](https://docs.rs/broadcast-client) · Other pages: [sources][sources] · [host contract][host] · [control and DASH][control] · [mutation tables][mutation_tables]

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
`options.join` describes), and reports the bind with `Session::on_connected(conn, now)` (or a failure with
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
to the peer), reports it with `Session::on_connected(conn, now)`, writes every `Action::Send { conn, bytes }` as one datagram and feeds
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
`Session::on_connected(conn, now)` or `Session::on_closed(conn, Some(error), now)`. It then writes the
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

### RTSP 2.0 (RTSP 2.0 preferred by default; `Config::rtsp_version`)

`Config::for_profile` chooses the RTSP version by itself: `Config::rtsp_version` is
`Rtsp2Preferred(Rtsp2Settings::preset(profile))`. An RTSP pull then plays RTSP 2.0 (RFC 7826) when the
server answers the version probe in 2.0, and RTSP 1.0 otherwise. `Config::new` still sets `Rtsp1Only`, and
the caller replaces the policy with `Config::with_rtsp_version`.

| `RtspVersionPolicy` | Behaviour |
|---|---|
| `Rtsp1Only` (what `Config::new` sets) | RTSP 1.0, no probe, no new byte |
| `Rtsp2Preferred(Rtsp2Settings)` (what `Config::for_profile` sets) | an `OPTIONS` in 2.0 without credentials first; 2.0 plays when answered in 2.0, 1.0 plays on the same connection when answered in 1.x or 505, and on one new connection when the server closes, is silent or cannot be read |
| `Rtsp2Only(Rtsp2Settings)` | the same probe; a 1.x answer or 505 ends the pull with a fatal `ErrorKind::RtspVersionUnavailable`, no answer ends it with the same error, not fatal, so the reconnect rules retry |

The probe waits for its answer `Rtsp2Settings::probe_timeout` (2 s in every profile, never longer than
`TsHttpConfig::start_timeout`; zero is `Error::InvalidConfig(ConfigField::RtspProbeTimeout)`). An answer
later than that only means the pull plays in 1.0, so a server that ignores the probe costs at most that
bound, once.

`Event::RtspVersion(RtspVersionChosen)` names the version, why (`RtspVersionReason`) and whether it is a
downgrade; a session with 1.0 only never emits it. A downgrade is something an attacker on the path can
cause (answering first in 1.0, or closing or dropping the probe), after which Basic credentials cross a
plain connection in the clear; use `rtsps://` where credentials matter and `Rtsp2Only` where 1.0 must not
be played. The same party can do it once to make the server count as a 1.0 server for the session (below).
Credentials are not sent before the version is known, and in 2.0 Basic is sent over TLS only
(`ErrorKind::RtspCredentialsWithheld` otherwise). What a server **answered** is remembered for that server
(scheme, host and port) for the lifetime of the `Session`, until a connection to it fails before its first
sample; a probe answered in 1.x or 505 is remembered at once. A 1.0 connection that followed a probe nobody
answered makes its server a 1.0 server too, once it has produced a sample: every reconnect then sends 1.0
and reports `RtspVersionReason::Remembered`, so a server that closes on a probe (mediamtx) costs one probe
and one more connection once, and a silent one one probe bound once, not at every reconnect. The rule is
written in `rtsp_version`.

```rust,ignore
use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
use broadcast_client::{Config, SourceKind};
use broadcast_core::Profile;

let config = Config::for_profile(Profile::Device, SourceKind::Rtsp)
    .with_rtsp_version(RtspVersionPolicy::Rtsp2Only(Rtsp2Settings::preset(Profile::Device)));
```

2.0 plays through the same `Action`s and the same sample path as 1.0 (track selection, depacketisation,
A/V alignment, stall and reconnect rules): DESCRIBE, SETUP with interleaved TCP, PLAY, keep-alive,
Digest, and TEARDOWN on close. A server's `PLAY_NOTIFY` is reported as `Event::RtspNotice` (end of stream
also reconnects); a `REDIRECT` is reported with its `Location` (credentials removed) and never followed, and
the pull ends with `ErrorKind::RtspRedirected`, also when the connection ends before the redirection is due; a `TEARDOWN` by the server reconnects. As in 1.0 there is
no UDP transport.

## HLS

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

[control]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/CONTROL.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/README.md
[host]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/HOST.md
[mutation_tables]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/MUTATION-TABLES.md
[sources]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/SOURCES.md
