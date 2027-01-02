[broadcast-client: host contract][host] · [broadcast-client README][crate-readme] · [docs.rs](https://docs.rs/broadcast-client) · Other pages: [sources][sources] · [host contract][host] · [control and DASH][control] · [mutation tables][mutation_tables]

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

[control]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/CONTROL.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/README.md
[host]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/HOST.md
[mutation_tables]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/MUTATION-TABLES.md
[sources]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/SOURCES.md
