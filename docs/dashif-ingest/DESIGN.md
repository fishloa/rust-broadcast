# DASH-IF Live Media Ingest — receiver design (Interface-1, CMAF ingest)

Status: design, 2026-10-22. Spec: DASH-IF Live Media Ingest Protocol 1.3 (transcribed: `private/specs-md/dashif_live_media_ingest_v1.3.md`; §5 common, §6 Interface-1). Scope of v1 is the **receiver** side of **Interface-1**; the Interface-1 sender is a later increment. Interface-2 (DASH/HLS ingest), both ends, is section 7.

## 1. What is being built

An ingest source — encoder or packager — pushes a CMAF presentation to us with HTTP/1.1 `POST`/`PUT` (§5.2.1). `multimux` gets a new input scheme `dashif_ingest` that is a **listener** (same family as `rtmp` and `whip`: the peer connects to us), feeding the existing `Trunk`, so every existing output (LL-HLS, DASH, Smooth, push, catch-up) works on ingested content unchanged.

Non-goals v1: TLS termination (§5.2.2/5.2.5-7: multimux is HTTP/1.1 plaintext today — terminate TLS at a reverse proxy; documented gap, not silently ignored), Interface-2, the sender, SCTE-35 splice conditioning checks (§6.7), failover orchestration across two ingest sources (§6.8/6.9: first-wins by sequence/`tfdt`, later), CENC (§6.3.1: not used on this hop).

## 2. Wire model (what a request is)

One request = one object (§6.2.3/§5.2.18). Four kinds, told apart by URL path + body, never by guessing:

| Object | Detected by | Handling |
|---|---|---|
| Empty probe | zero-length body (§6.2.1) | `200`/`204` if the publishing point is valid + auth ok, else the §5.3 error; no state change |
| Manifest | extension `.mpd` / `.m3u8` (§6.2.2, 16, 17) | parsed with the existing MPD parser (`transmux::dash`/`multimux::source::dash_pull`); only its `SegmentTemplate@media/@initialization` patterns and AdaptationSet/Representation grouping are used (switching sets, §6.4); a re-sent manifest MAY be ignored (§6.2.16g, 17e) — we ignore one that names the same tracks and templates; another one may start a new session (§4.1) |
| CMAF header | path matches the `SegmentTemplate@initialization` pattern (or, with no MPD, the path's final segment-name pattern); body `ftyp`+`moov` | register/replace the track; identical re-POST after an `lmsg` restarts the track (§6.2.19); a changed header may start a new session (§4.1) |
| CMAF segment / chunk | path matches `SegmentTemplate@media` with `$Number$` or `$Time$`; body `[styp][emsg*][prft][moof][mdat]` | demux against the track's header, push samples |

Path → track: `$RepresentationID$` in the template. With no MPD (grouping trivial, §6.2.2) the track id is taken from the path via the deprecated `Streams(name)` convention or the single path component preceding the file name — chosen once at route config (`path_style`), documented, never inferred per request.

**Chunked transfer** (§6.2.4, §5.2.21): a segment arrives as an HTTP chunked body. The receiver must feed `Mp4Demux` incrementally (box-at-a-time: `moof`+`mdat` pairs = CMAF chunks) so low-latency parts can be published before the request finishes. `lmsg` brand on `styp` ⇒ track ended; `slat` ⇒ filler segment (tagged so a later real segment may replace it; v1 passes it through and counts it).

## 3. Architecture in this workspace

```
TCP accept (hyper http1)  ->  auth (broadcast-auth Verifier, Basic/Digest/Bearer, §5.2.5)
   -> per-request body stream (tower-http RequestDecompression for gzip, §5.2.13)
   -> classify (probe / manifest / header / segment)       [pure, sans-IO: new module in multimux]
   -> IngestSession (media_plane): Established gates on first header+segment, NewProgram/TracksChanged
   -> Mp4Demux per track -> Samples -> the same segmenter+TrunkWriter path as dash_pull
```

* **Reuse, don't re-implement:** `source::dash_pull` already ingests per-Representation `init + segment` pairs into samples; the receiver's per-track ingestion is that code with the pull loop replaced by request handlers. The only new logic is request classification, the template matcher, and the error-code mapping.
* **Sans-IO core:** classification + template matching + the §5.3 status mapping live in a sans-IO module (testable with byte fixtures); axum/hyper glue is thin. Template matching uses a real parser for `$RepresentationID$`/`$Number$`/`$Time$` substitution with `%0Nd` widths (ISO/IEC 23009-1 §5.3.9.4.4) — the existing DASH template code in `transmux::dash`; **no regexes, no `split` heuristics** (project no-hand-roll rule).
* **Concurrency:** one TCP connection per track is the norm (§5.2.20, §6.2.8): the `Trunk` writer is single-writer, so per-track requests serialise through one `IngestSession` task per publishing point (a channel), not a lock per request (writer cost is O(cursor count), unrelated).
* **Routes/config:** `InputSpec::DashifIngest { listen, publishing_point, path_style, max_object_bytes, auth }`; one listener may host several publishing points (map keyed by path prefix); config validation follows `Whip`'s `listen` validation. Name collisions with output routes are rejected like `playlist_name`.

## 4. Error behaviour (§5.3 — table the receiver must implement exactly)

| Condition | Status |
|---|---|
| auth / permission / wrong path | `403` (§5.3.4) |
| publishing point not available | `404` (§5.3.5a) |
| media type / codec unsupported | `415` (§5.3.5b) |
| segment without a usable header | `412` (§5.3.5c) |
| receiver-side fault | `5xx` (§5.3.5d) |
| anything else malformed | `400` (§5.3.5e) |

After a TCP error the source reconnects and re-POSTs the **same POST_URL** (§5.3.3); the receiver must therefore accept a header and a repeated/overlapping segment idempotently (dedupe by `mfhd` sequence + `tfdt`; §6.2.10/6.2.11 say both SHOULD increase — a regression opens a discontinuity, it is not an error).

### 4.1 A source that starts again with other settings (#5224)

`dash-runtime::ingest::takeover::Takeover` decides, `multimux`'s pump swaps the session (a new `IngestDriver` and Trunk, the RTMP reconnect path). The specification has no end-of-session signal: §6.2 item 19 and §6.8 ask a restarted track for the same header, item 16g lets a receiver ignore an updated MPD, `lmsg` is only a SHOULD, and §6.9 has redundant sources post the same objects. A changed header or MPD alone therefore proves nothing. The running source comes first; where a quick restart and a stalled source look alike, the stalled source wins and the restart waits.

A new presentation is taken when the running source is **gone** and played when the new one **sends**:

- **Gone** is silence of every track for three of its segments (§5.3 item 2), at least `min_silence` (10 s) and at most `max_silence` (30 s), with no upload open. The cadence is an upload's media duration less the time it took, at least its longest fragment, the longest of the track's last three uploads. The floor is there because a low latency source has a cadence of one frame.
- A track is **the new source's**, and need not be silent, when its unchanged header was posted again and its media then did not go on where the old media ended (`Timeline`: `tfdt` within one sample of it, or one of the track's last two segments again; the `mfhd` sequence number is not used, as a source may share one counter among its tracks or restart it in every segment). That is how the audio of the new encoder may send while its changed video header waits.
- **Sends** is the first segment of a track whose header was posted for the new presentation. A segment that continues the old timeline is the old source back after a stall: what was posted meanwhile is dropped. So does its old header or MPD, a segment of another of its tracks, and 30 s without a segment.

| Sender | What ends the old session, and when |
|---|---|
| one request per segment | three segments of silence, 10 to 30 s after its last media |
| one open chunked `POST` per track | the connection closes, then the same silence |
| audio `POST` open before the video header goes up | the same: the new audio is told from the old by its timeline |
| half-open connection of the dead source | 30 s without a byte; the upload is dropped when the new session starts, not before, as a quiet `POST` may go on |
| redundant senders of the old session | all of them silent |
| a sender that does not wait for its header's answer | after a quick restart its header is refused with `400` at its first segment, as a looping source beside a second one looks the same; after the silence above it plays |

A header is compared by the tracks it describes, so a time stamp in it is no change. An MPD whose URLs are other objects of the running session is ignored, and the running session's names are matched first. Two sources that take turns replace each other once in 10 s at most.

Known limits:

- A track set changed without a new MPD is not seen.
- After an outage as long as the silence above, a source that comes back at the live edge (its timeline jumps), does not post its header again (§6.2 items 5 and 6 ask for it) and has a rival with another header is taken for the rival.
- A source whose timeline breaks right after it posts its header again looks like a restart; a rival MPD that adds a track, with that track's header, is then taken.
- A restarted encoder that goes on exactly where the old one stopped is taken for the old one, whatever its sequence numbers.
- A rival that sends segments too, under its own header, takes over after the silence above: it cannot be told from a restarted encoder.
- Without a changed header or MPD a dead connection still holds its track at `409` until `body_timeout_secs`: a quiet upload cannot be told from it.

## 5. Increments (each: transcription check → brief → Beam → audit → PR)

1. **P1 sans-IO core** — request classifier, template matcher, status mapping, MPD grouping extract; tests on real CMAF (transmux-produced fixtures + a DASH-IF/`livesim2` capture if obtainable — see `dashif-test-assets`).
2. **P2 listener + wiring** — `InputSpec::DashifIngest`, accept loop, auth, gzip request bodies, publishing-point registry, `NewProgram`/`TracksChanged`; e2e: a test POST client (this is also the seed of the sender) streams a real CMAF presentation, outputs verified with the LL-HLS/DASH checkers and Apple `mediastreamvalidator`.
3. **P3 chunked/low-latency** — incremental chunk demux, parts published before request end; `lmsg`/`slat`.
4. **P4 robustness** — reconnect/duplicate/regression matrix, `prft` capture, limits (object size, slow-body timeout §5.2.9), metrics.
5. Later: sender (push output, §6 from the other side), Interface-2, TLS, redundant sources (§6.8-6.9).

## 6. Open points (must be resolved from the spec text before P1, never guessed)

* §6.4 switching-set signalling and §6.5/6.6 timed text/metadata track formats: transcribed; P1 only needs grouping, tracks of any kind are passed to the demuxer, but `emsg`/timed-metadata track handling must be checked against §6.6 before P3.
* CMAF box constraints are referenced, not restated, by the DASH-IF text; the receiver only requires what `Mp4Demux` already parses. No claim of CMAF conformance validation beyond `transmux`'s fMP4/CMAF validator, whose rules rest on DASH-IF IOP v4.3, CTA-5001-E and what GPAC, FFmpeg and Bento4 write (the ISO/IEC 23000-19 text is not held).
* `Streams(...)` keyword (deprecated, §6.2.9) exact syntax is not defined in the transcribed text; support it only if a real sender emits it (decision deferred to P1 with a fixture).

## 7. Interface-2 (DASH and HLS ingest), #4538

Spec: `private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md` §5, §7 (the §7.4 identifier still reads `http://dashif.org/ingest/v1.2/interface-2`).

**Placement.** Both ends are sans-IO engines in `dash-runtime::ingest::interface2`, beside the Interface-1 core: the same specification, no I/O, no clock reads, and no `media-plane` dependency (Interface-2 needs no Trunk, so the module is outside the `server` feature). `multimux` holds two thin adapters and no protocol rule:

| Piece | Where | Job |
|---|---|---|
| `object::Extension` | dash-runtime | Table 6 extensions, media types, object roles |
| `receiver::Receiver` | dash-runtime | `admit` a request head (method, path, `Content-Type`, `Content-Length`) to `Store`/`Delete`/`Fetch` or a `Refusal` with its §5.3 status; `store`/`delete`/`fetch` the objects; the §7.3.4 order report; a bounded store (`ReceiverLimits`, `StoreFull::{Refuse, EvictOldestMedia}`) |
| `sender::Sender` | dash-runtime | `on_init`/`on_segment`/`on_end` in, `poll` out one `OutboundRequest` at a time, `on_response`/`on_failure` back; renders the HLS playlist; retries, redirects, give-ups, discontinuities, deletes, the 403 stop |
| `source::dashif_interface2` | multimux | axum listener: auth on writes, bounded body read, the engine's status back, GET/HEAD from the store |
| `push::dashif` | multimux | Trunk segment cursor and init bytes into the sender, reqwest out |

**Receiver decisions.** The order rules (§7.3.4) bind the source, and FFmpeg's DASH output sends the MPD before the segments it names, so the receiver never refuses on order: an HLS media playlist's unknown references are reported in `Stored::missing_references`. A DELETE of a path not held answers `200` (a source resends after a lost answer, §5.3 items 2-3). An oversized object is `400` (§5.3 5e, the catch-all), a full store `507` (§5.3 5d). Stored paths and references share one canonical form. A full store evicts the least recently written object among unnamed media and manifests, never the incoming object or what it names, so a manifest pins media only while it is newer than what it would displace and stale sessions cannot lock the store; an object that cannot fit is refused before anything is removed. Manifests are parsed by `ReceiverConfig::prepare` outside the host's lock and indexed once each. Uploads are held in progress (`begin`/`append`/`finish`) and served while they arrive (#4881): a reader follows one upload (`Receiver::follow`) and ends when another replaces it, never splicing two, and every reader shares the upload's frames. A folder's newest manifest outlives the unnamed media under it. Wrong write credentials are `403` (§5.3 item 4); reads go through the route's output auth; every object is served with this crate's media type and `nosniff`.

**Sender decisions.** CMAF segments with an HLS playlist or (#4880) a DASH MPD whose `SegmentList` names the uploaded window, a Period per initialization segment, `@codecs` read from each. One request in flight (the §7.3.4 serial order, kept for DASH too). Redirects stay on the session's origin or an `https` upgrade; credentials come from `broadcast-auth`; the connect bound is §5.3 item 1's and a segment's upload deadline its duration. A playlist that fails while a segment waits behind it is superseded by the next playlist. A given-up segment goes to a bounded backlog and is sent again when idle; its playlist entry is not restored (the §7.1.3 note).

**Oracles.** The receiver replays FFmpeg 8.1.2's recorded DASH and HLS Interface-2 sessions (`private/fixtures/dash/ingest-interface2/`) and must hold FFmpeg's bytes exactly; FFmpeg pushes live to multimux and ffprobe reads the result back; the sender is driven into the receiver with FFmpeg's own segments and must match FFmpeg's request shape.

## 8. Interface-1 sender, #4882

`dash-runtime::ingest::cmaf_sender::CmafSender`, beside the Interface-1 receiving core: the empty probe (§6.2 item 1, not retried: it only tests the receiver), the item-16 manifest once each track's first segment is known (`startNumber` 1 against the epoch of 16e, a track's first segment numbered from its `tfdt` so numbers and media times agree), or without one `Streams(<id>.<ext>)` for every object of a track (items 2 and 9; livesim2's `cmaf-ingest-receiver` takes it), each track's header before its segments, one numbered segment per body, the header again after an error (item 6) as one pending object with its own retry, redirect and challenge state, three-duration resend (§5.3 item 2), one request in flight per track. `dash-runtime::ingest::cmaf_source::CmafSource` muxes one CMAF track per stream track with `transmux::CmafMuxStage`, treats lost samples as a discontinuity and follows the track set (an added track re-sends the manifest, 16g); `multimux::push::cmaf` only reads the Trunk and performs the requests. The `prft`, `lmsg` and `slat` signalling (§6.2 items 17, 18, 21) is the producer's: the sender passes segments unchanged, and the route's muxer writes none of them yet.
