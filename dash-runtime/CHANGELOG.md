# Changelog

All notable changes to dash-runtime will be documented in this file.

## [Unreleased]

### Documentation

- Links between the pages of the documentation stay on docs.rs (#5417).

## [0.10.0] - 2027-01-01
### Changed

- `server`: the MPD of a window states each segment as it is: a `SegmentTimeline` (`S@t` the earliest presentation time, `S@d` the segment's own duration, a hole in the next `S@t`), `startNumber` the oldest listed segment of the Period (#5385). A Period without a closed segment, and a track without a sample in it, state nothing. `publishTime` is the time of the render, as the caller gives it.
- `server`: a `DashFlavour::LowLatency` MPD lists the segment being cut, last, when the host states it (`DashServing::open_segment`, `OpenSegment`) and it follows the newest closed segment of the Period.
- `server`: a segment without a sample of a track, between two that have some, keeps its number in that track's list and shares the time between them; the host answers it with a fragment that states the track empty (`isobmff::track_select::segment_for_track`).
- `server`: `timeShiftBufferDepth` is the span of the listed segments, until the window has filled once at least its capacity in target durations (it grew with each segment, and a player that joined early took the list's end for the live edge), and never less than the delay asked for. A standard MPD states `minimumUpdatePeriod="PT0S"` (it may change at any time), a low-latency one each part. A low-latency MPD states a `suggestedPresentationDelay` of the length stated for the segment being cut plus the `availabilityTimeOffset`, so it grows with a longer one (a player that takes the end of the list plus `availabilityTimeOffset` as its live edge sits 2 to 4.7 s behind, not 1.5 s).
- `DashServing::serves_tracks` is a new provided method of the origin trait, and `Representation@bandwidth` is measured (`DashState::rates`) instead of always `1` (#5276).
- Breaking, `server`:
  - `render_mpd_at` takes the `DashState` and an `MpdRequest` (`new` and `with_*`) in place of ten arguments; the request also carries the time of the render.
  - `DashWindowSegment` holds a `SegmentPlace` (`place`: number, position, tracks) in place of `public_seq` and `timeline_position_ns`; `PeriodAnchor` holds one (`first`) in place of `first_public_seq` and `media_start_ns`. These two and `PeriodCursor` are `Clone`, no longer `Copy`.
  - `DashState::drain` takes the `isobmff::Limits` the segments are read with, and measures the bit rates itself.
  - Gone because the MPD no longer needs them: `start_number`, `publish_time`, `publish_timestamp`, `DashServing::{first_period, current_init_generation}`, `DashState::{first_period, program_start}`, `DurationError::Unrepresentable`.
  - No longer public, since only the crate used them: `period_plans`, `PeriodPlan`, `period_runs`, `PeriodRun`, `PeriodDocument`, `render_period_document`, `assemble_mpd`, `first_period`, `PeriodAnchor::{first, with_ordinal}`, `PeriodCursor::{anchor, anchor_for, advance}`, `DashWindowSegment::{new, in_period, as_gap, of_instance}`.
- Tests only: the wall-clock complexity tests measure thread CPU time through `test_harness::growth::assert_linear` (sizes 16 times apart), so a busy machine does not fail them.
- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

### Fixed

- `server`: the MPD of a stream whose key frames are not at the target duration lists the segments the origin serves, at their own times (it stated the target for each, so players stalled or asked for segments that did not exist).
- A live client whose clock is set back, or that is served an MPD whose list of Periods goes back below the one played (an old copy across a Period change), no longer plays what it accepted again: a list of Periods going back is held until a second MPD lists the same Periods and more after them, and a rejoin after the clock steps back resumes where the lanes were, not at the clock edge (ISO/IEC 23009-1:2026 5.3.1, Table 3) (#5296).
- A live media timeline that goes back between two MPDs within a Period, as after a restart of the packager, is noticed and followed: each MPD looks right by itself, only the comparison with the last accepted one shows the step. Before, the client was silent for 20 s and more, or with `S@k` asked only for the last part of each segment. A second MPD that agrees and lists more proves the step at once when the segment numbers go on although the media went back; without `@startNumber` nothing tells a restart from the old copy of an edge that lags, and the step is followed once the timeline before it has stayed away for `max_doubt` (#5299).
- A `@queryTemplate` with an opening `$` and no closing `$` is undefined (ISO/IEC 23009-1:2026 I.2.2.2): the template is not used as it stands, the Representation is dropped with cause `unusable_url` and is not requested (#5294).
- A relative `BaseURL` of a Period, Adaptation Set or Representation is reached through every alternative above it (ISO/IEC 23009-1 5.6.5); it kept the best one only, so with one relative Period `BaseURL` a client had no second CDN to go to when the first failed. `@dvb:priority` and `@serviceLocation` are those of the entry with the absolute URL (ETSI TS 103 285 10.8.2.1), so a relative `BaseURL` no longer changes the order of the hosts. The Period of an imported MPD keeps all alternatives too (#5286).
- An imported MPD of a list presentation with an `@availabilityEndTime` is refused only when that time has passed (5.3.2.6.3 step 1c); any end time made the import fail (#5286).
- The origin (feature `server`) states the segments after a gap in the video at their own times: the hole shows in the next `S@t` (#5260). They were counted in target durations, so every one was announced earlier than its media, and a player that joined asked for numbers that did not exist yet.
- `server`: `Representation@bandwidth` states the highest bit rate of the track's segments (`DashState::rates`); it was always `1` (#5276).
- A live `SegmentTimeline` without `@startNumber` plays on (#5252). The attribute is 1 when absent, so each refresh of a rolling window gives the segments other numbers, and the client took a new segment for one it already had: about three segments per track played and then nothing, with no error, for any window and refresh interval, since 0.1.0. The same happened when a packager started its numbers again. A segment is now known by its place on the Period's timeline. `ResourceId::Segment::number` is still the `$Number$` while that grows, and otherwise one more than the last segment requested, so it is never the same for two segments.
- Live Segment Sequences (`S@k`) play on, also with `@startNumber`: the Partial Segments were numbered from the number of the first listed Sequence, so numbers repeated on each refresh and the presentation stopped the same way (#5252).
- A packager that comes back with another `@timescale`, or with another media time origin and `@presentationTimeOffset`, in the same Period no longer stops the presentation, and a `Period@start` that moves together with its times no longer stalls it (#5252).
- A `SegmentTimeline` that states a segment's time a little differently in a later MPD (a tick of rounding, or up to half a segment) no longer has the segment requested again (#5252).
- A Representation switch at the live edge of a `SegmentTimeline`, or to a coarser timescale, no longer requests the segment before the switch again (#5252).
- A segment requested again after a refresh is named as the new MPD names it; with `$Number$` and no `@startNumber` the old URL can mean another segment by then (#5252). When the segment has left the MPD and its URL names another one, `DashClient::retry` reports it as `Output::SegmentLost` and returns `false`.
- After a refresh the CMCD next-object URL (`nor`) of a request sent again, and the test for a missing last segment, no longer use a position in the previous MPD; a gap reported once is not reported again because the window moved (#5252).
- Interface 1 session: a repeated CMAF header that describes the same tracks is taken as the repeat it is (§6.2 item 19) whatever time stamps it carries; it was refused as `HeaderChanged` (#5224).
- An initialization segment the Interface-2 sender gave up (a 4xx other than 401 and 403) is sent again with the next segment; it was never offered again, so every later segment went up without a header (#5223).
- `selection::select` no longer copies what Representations inherit (the `SegmentTimeline`, the `SegmentURL` list, the template strings) once for each Representation, scans a shared template once and reads a Variant's attributes without cloning the rest of the common attributes: a hostile MPD with 90 000 `S` and 1000 Representations cost 0.92 s per call, 50 AdaptationSets sharing one 45 000-`S` timeline cost 25.7 s, 90 000 `SegmentURL` 3.2 s, an 8 MiB `media` attribute 1.4 s (#5179).
- Representation switches issued with no poll in between no longer keep every drained Representation behind the one still holding an unfetched shared initialization (about 6.9 KB each); `StateSize::rep_states` counts them (#5179).
- A live presentation whose UTC clock was ahead and is corrected plays on (#5193). The segment cursor stayed where the wrong clock had put it, so with `$Number$` addressing and a time-shift buffer three wrong seconds meant no media until the clock caught up, days later. A segment is requested only once the clock says it exists, so a clock that now reads earlier than a requested segment's availability by more than the presentation delay (at least one segment) has gone back: the client joins the live edge again, or goes on after the last segment it output when that lies within the delay, with `Output::Discontinuity`, keeping the Representations the host selected. A late server, a smaller drift, the wait for the next segment and the end of the presentation are not a jump.
- When the origin had already served the segments the new reading says do not exist yet, that reading is doubted: the clock is looked at again and the client waits, for as long as the time-shift buffer keeps the next segment, before it follows it. It waits for `DashConfig::max_doubt` at the latest.
- An MPD that stays older than the one held (`publishTime`) is taken after `DashConfig::max_doubt`; an origin whose clock went back was ignored until it caught up. A segment the origin keeps answering `425` counts as failed after the same time (#5193).
- While segments are missing the clock is looked at again every `DashConfig::forced_resync_min_gap`; it was done once and then not before `utc_resync` (#5193).
- A lane that joins the live edge again never requests a segment it has already requested: the second copy was refused as `DuplicateResource` and the presentation stood still for ever (#5193).
- Live playback goes on when the media time of a `SegmentTimeline` goes back within its Period (#5258), as when the source of a packager restarts; it stopped for good, without an error. An MPD that lists the segments before and after the step (Shaka Packager and nginx-rtmp write it so) could not be used until the old ones had left it; once a second MPD has the same step and lists more after it, the client reads what follows the step and starts again there, with one `Output::Discontinuity`; a source that loops plays on the same way in every round. One malformed MPD changes nothing. An MPD that lists only earlier segments may be an older copy from a lagging edge, so it is followed after `DashConfig::max_doubt`, and only while it grows and no other MPD answers with the timeline played. Segments that `@availabilityStartTime` puts outside the time-shift buffer are then taken as current, also by a client that joins later.
- Live playback goes on when a new Period has the `@id` of one still listed (#5258). Every MPD with both was refused, so playback stood still until the old Period had left the time-shift buffer. Periods of one `@id` are told apart by their start.
- At the live edge a stream whose segments fail no longer holds up the other one (#5275). It filled `PullLimits::max_inflight_segments`, so the healthy one paused for about 10 s and lost segments. A stream now leaves one place for every other one that has none; with a window of 1, a segment that waits to be asked for again gives its place up.
- Live playback goes on after every stream has failed for longer than the time-shift buffer (#5275). With a short buffer and many requests at a time it could stop for good.
- When a live Period ends while one stream gets nothing, the client goes on to the next Period with the other streams instead of trying each segment the failing one has left (#5275).
- A live Period that is announced only after the one before it has left the MPD is played; the presentation stopped for good (#5275).
- A run of segments given up is one `Output::Discontinuity` where it begins, and one more where the stream goes on when other streams were output in between; it was one for each segment (#5275).
- A segment that comes late, after its MPD window moved on, no longer brings a `Discontinuity` when nothing is missing (#5275).
- An MPD refresh that lists no segment yet no longer reports a `Discontinuity` when the segments come back.
- Interface 2 receiver: eviction from a full store does work in proportion to the objects it looks at, not to the store times the victims. Measured under the store lock with the Server limits: one upload that needs 4000 victims took 11 s (now 1.2 ms), a playlist naming half of 16 384 objects 45 ms (now 1.4 ms), 4000 pinned objects at the front with 4000 victims needed 48 s (now 3.4 ms), and 8192 folders, each with a manifest that shields its media, with one upload that needs all the media 33 s with the first version of this fix (now 17 ms). A shielding manifest is looked at again only when the media under its folder changes. The victims and their order are unchanged, checked against a plain model of the documented rule over random stores with many and nested folders, and the work of one plan is bounded by a count of candidates looked at (#5189).
- Interface 2 sender: the initialization segments still named by the window are looked up in a set, not a list (#5189).
- Interface 2 receiver: removing duplicate playlist and manifest references takes one pass; it was quadratic (a 1.68 MB playlist took 6.1 s, now 0.12 s) (#5185).
- Interface 1 session: a segment frame is scanned for its `mdat` from where the last frame stopped, not from the start of the buffer (8 MiB of small boxes in 16 KiB frames took 2.25 s, now 10 ms). The result does not depend on how the body is cut (#5185).
- Interface 2 receiver: the piece of a growing upload holding an offset is found by search, not by walking from the first piece, so a reader following an upload of tiny pieces costs a step each (160 000 one-byte pieces: 5.7 s, now 0.07 s) (#5185).

### Documentation

- The reference pages moved from the README into one page per subject under `docs/` (`CLIENT.md`, `MUTATION-TABLES.md`, with `COVERAGE.md`), shown in the rustdoc through `pages`; the README is now a short guide with a compiling quick start (#5269).

### Added

- `mpd::list::importable_at`: `importable` at a known time (#5286).
- `server`: a multiplexed program is one `AdaptationSet` for each audio and video track when the host says that it serves single tracks (`DashServing::serves_tracks`, a provided method that says no) (#5276). The resources are named `track-{track_id}-{name}`. Among several audio tracks the source's first has `@selectionPriority="2"`. A host that does not, and a program with one track, get the MPD they had.
- `ingest::takeover` (feature `server`): `Takeover` decides when an Interface 1 source that started again with other settings replaces the running session, from the caller's `TakeoverTimings` (10 s and 30 s on every profile). `DashifIngestSession::{resume_segment, timeline}`, `SegmentHandle::{media, timeline}`, `SegmentStart`, `SegmentMedia` and `Timeline` serve it (#5224).
- `interface2::sender::Sender::restart` and `cmaf_sender::CmafSender::restart` start a session again after `Stopped` (a 401 or 403), as a new one for a receiver that may have lost its state: what waited is forgotten, the next init or header, current media and manifest go up first, object names keep counting (#5223).
- `DashConfig::max_doubt` (and `DashTimings`, `with_max_doubt`; 2 minutes on every profile): the longest the client stands still because a clock reading or an MPD may be wrong (#5193).

## [0.9.2] - 2026-12-19

### Changed
- Dependency/epoch bump only (follows broadcast-net, container-probe, media-plane, transmux); no functional change.

## [0.9.1] - 2026-12-17
### Changed

- Technically breaking: `Action::{FetchMpd, FetchInit, FetchIndex, FetchSegment}` gained `headers: Vec<(String, String)>`, the Annex I request headers to send with that request. Code that constructs these variants or destructures them without `..` must handle the field (#4603).
- Technically breaking: `mpd::urls::segment_url_query` is removed; `mpd::urls::request_params` (with `RequestParams::query`, `headers` and `for_request`) replaces it (#4603).
- Technically breaking: `ResourceId::Segment::number` of a Partial Segment is its number counted per Partial (5.3.9.7.1 NOTE 3), so the Partials of one Segment Sequence have distinct ids; outside a Sequence it is the `$Number$` as before (#4602).
- Interface-2 HLS rendering wraps `EXT-X-MAP` in `broadcast_hls::SharedMap`, sharing one init-section value across the window's segments (#4938).

### Added

- ISO/IEC 23009-1:2026 features of #4605:
  - `DashClient` executes Alternative MPD Insertion and Replacement events (5.16): it requests the alternative MPD (`Action::FetchAlternativeMpd`, answered with `on_alternative_mpd`/`on_alternative_mpd_failure`; `@uri` with the `altmpd` Annex I parameters and the I.4 `execution-delta`/`expected-duration`/`execution-count` states, `mpd::urls::alternative_mpd_request_params`), plays it in place of the main presentation (`Output::AlternativeStarted`/`AlternativeEnded`, `Discontinuity` at each switch) and returns at RT, honouring `@clip`, `@returnOffset`, `@startWithOffset`, `@executeOnce`, `@noJump` (skipped events resolved on demand and run in order), MPD updates during the alternative presentation and early end. The main output is cut in decode order at PRT; the return at RT and every seek start decoding at the sync sample before the target and say which samples are decoded but not shown with the new `Output::PresentFrom`; a cut whose event does not execute is released; a live RT is clamped into the seekable range; a failed alternative MPD is retried up to the new `DashConfig::alternative_mpd_attempts` (`DashBounds::with_alternative_mpd_attempts`); a `status="update"` with a new `@uri` fetches it; a skipped no-jump event plays in full and returns to the seek target (owner decision); schedulers follow `Period@id` across live updates. Without `@returnOffset` RT is `PRTA + APDA` (Table 62, 5.16.4, G.29.1), not Table 57's `PRT + APDA` for `@clip` true.
  - `DashClient::seek_to` continues a static or dynamic presentation from a presentation time (the live window clipped, `Error::SeekOutOfRange` outside it), and `DashClient::playhead` reports the latest segment requested.
  - `nonlinear`: Annex L selection windows (`NonLinearSelection`, base64 `@data` decoded) and the L.3.3 callback URL.
  - `supplementary`: 5.8.5.16 supplementary video Preselections and the VVC `@processingInfo` ABNF.
  - `ari`: an index of Annex M ARI samples by time and `track_ID`, with a switch-target query (box syntax in `isobmff::cmaf_ari`).
  - `cmcd`: the CTA-5004-B CMCD version 2 payload codec (values outside their RFC 8941 type refused; `v` always sent), query argument and header shards, reproducing the section 8.1 examples exactly and checked against `@svta/cml-cmcd` under `bun` (`cmcd_oracle`, `REQUIRE_BUN`). `DashClient` reports CMCD on MPD, init, index and segment requests as the MPD's `ClientDataReporting`/`CMCDParameters` signal (Annex K.3.7): mode, request types, keys, Adaptation Set and Service Location filters, content and session ids; the host supplies the session UUID (`set_cmcd_session`) and the values only it knows (`set_cmcd_values`). `@version` 1 (the default) is answered with version 2 data carrying `v=2` and reported with `Notice::CmcdVersion1AnsweredWithVersion2`.
  - `Output::{NonLinearSelection, SupplementaryVideo}` dispatch those MPD events once each; `Notice::{AlternativeMpdUrlAttribute, AlternativeMpdEventInvalid, AlternativeMpdFailed, NonLinearSelectionInvalid}`. `EventStreamIgnored` now names only streams of other schemes and in-band streams.
- `$querypart$` inside a larger `@queryTemplate` is substituted (Table I.2) instead of dropped (#4605).
- Segment Sequences (5.3.9.7): `SegmentTemplate@k` with `@duration` or `SegmentTimeline`, `S@k`, `S@ssp` with `Pattern`/`P@k` (case 2), `P@k` inside an `S@p` pattern, `$SubNumber$`, `@endSubNumber` (without a timeline only, 5.3.9.7.2), and `SegmentList@k`, addressed as ordered Partial Segments. Partial `s` of a Sequence of duration `D` starts at `floor(s * D / k)`, so the Partials tile the Sequence; a last Sequence cut short by the Period end or the next `S@t` holds only the Partials that start before the cut; each `SegmentURL` of a `SegmentList@k` is one Partial. Every lookup, count and bound is closed-form, so a huge or negative `@r` or `P@r` is refused before any per-segment work, and a Partial under one tick is refused. The live edge of an open `@duration` plan counts Partials, each available at its own end. `SegmentRef` gained `partial_number`, `sub_number`, `partials_per_sequence`, `is_partial` and `sequence_time_ticks`; `TimelineSegment` the matching fields; `TimelineIndex::count_up_to_partial_number` caps `@endNumber` when `$Number$` counts Partials. Nested Segment Sequence patterns (a `P@ssp`, 5.3.9.7.1 case 3) are refused with `Unsupported::NestedSegmentSequencePattern` and the Representation is dropped: case 3 contradicts Table 25, so no layout follows from the edition (open upstream as https://github.com/MPEGGroup/DASHSchema/issues/175). The readings this rests on are recorded in `docs/dash-runtime/DESIGN.md` section 13 (#4602).
- `MPD@type="list"` (5.3.2.6): each Linked Period is resolved through `Action::FetchImportedMpd { id, url, headers }` once the playhead reaches `PeriodStart - @earliestResolutionTimeOffset` (Table 5), while the Periods before it play; answer with `DashClient::on_imported_mpd`, `on_imported_mpd_with` (with the URL that answered) or `on_imported_mpd_failure`. The imported MPD is checked against the single-period constraints and merged per 5.3.2.6.3 step 3 by `mpd::list::merge` (only what step 3b lists survives from the Linked Period, equivalent elements are overridden, MPD-level `SupplementalProperty` moves to Period level, BaseURLs chain through the imported MPD's URL, `MPD@profiles` changes only on a committed merge); a failed resolution falls back to the Linked Period, which is removed when it has no content. PeriodStart is the one 5.3.2.1 derives, so a Linked Period without `@start` waits too; a list presentation follows the static PeriodStart rules (5.3.1.4). `INF` resolves at once; a negative or NaN offset is read as 0 and reported with the new `Notice::ResolutionOffsetCoerced`. `DashBounds::max_imported_mpds` is the caller's bound (#4601).
- Annex I request parameters (I.2-I.4): `RequestParam`, `ExtUrlQueryInfo` and `ExtHttpHeaderInfo` keep their own `includeInRequests` and `sameOriginOnly`, concatenate in hierarchical order to each request type's end point (I.3.4.3), and are applied to the request types this client issues: `segment`, `init`, `mpd` (every MPD refresh) and `mpdlink` (imported MPDs), as query (I.3.5.2) or header (I.3.5.3). The 2014 `UrlQueryInfo` descriptors concatenate Representation level first (I.2.3.3). The MPD URL the client holds never absorbs its own parameters, also across a redirect that keeps the query. `xlink`, `callback`, `chaining`, `fallback`, `sbd`, `steering`, `mpdpatch` and `altmpd` are not request types this client issues, so their parameters are never sent. `@headerParamSource` is not implemented and drops the Representation with a typed cause. `mpd::urls::{mpd_request_params, period_request_params, REQUEST_MPD, REQUEST_MPD_LINK}` are public. The 2025 scheme is allowed without its descriptor only under the exact Advanced Linear profile URN (8.13) (#4603).
- `ingest::interface2`: DASH-IF Live Media Ingest Interface-2 (DASH and HLS ingest, v1.3 §7), both ends, sans-IO (#4538). `receiver::Receiver` admits a request from its head and answers a refusal with its §5.3 status (`403` outside the publishing path, `415` for an extension or `Content-Type` Table 6 does not permit, `400` over the object bound, `507` for a full store, `405` with `ALLOWED_METHODS`), holds and serves the objects (a re-sent path overwrites, DELETE answers `200` and reports the emptied folder), reports the objects an HLS media playlist names before they arrived (§7.3.4), and bounds its store under the caller's `ReceiverLimits` and `StoreFull` policy. `sender::Sender` uploads initialization segments and CMAF segments as an HLS presentation under a per-session URL (`SenderConfig::session_url_at`), one request at a time in the §7.3.4 order, with the §7.1.3 retry and give-up rules, `EXT-X-DISCONTINUITY` for a missed segment and its late re-upload, redirects (§5.3 item 6), the `403` stop (§5.2 item 8) and window deletes (`DeletePolicy`). `object::Extension` is the shared Table 6. Placement: here, beside the Interface-1 core, because Interface-2 needs no `media-plane` Trunk; `multimux` adapts both ends. Depends on `broadcast-auth`, `broadcast-hls`, `bytes` and `percent-encoding`.
- Interface-2 hardening after review (#4538): one canonical form for stored paths and manifest references (a backslash or control character is outside the publishing path); manifest references cached per manifest and refcounted, read outside the store by `ReceiverConfig::prepare` and applied by `Receiver::commit`; `StoreFull::EvictOldestMedia` removes the least recently written unnamed media object or manifest (a removed manifest releases what it named, so stale sessions never lock the store), never what the incoming manifest names, resolves DASH `BaseURL` chains and `SegmentBase`/`SegmentList` initialization and media, and refuses an object that cannot fit before removing anything; `.ts` takes and serves only `video/mp2t` and every object is served with this crate's own media type (`Extension::served_type`). The sender keeps redirects on the session's origin or an `https` upgrade (`with_redirect_origin` for more), moves the session on a `301`/`308` and names objects by name in the playlist; URL userinfo moves into `broadcast_auth::Credentials` (`with_credentials`) with redacted `Debug`; challenges are answered once (`ResponseHead::www_authenticate`) and an unanswerable `401` stops; `SenderTimings::for_profile` holds `connect_timeout` (§5.3 item 1) while a segment's upload deadline is its duration; a refused init leaves `EXT-X-MAP`, `EXT-X-ENDLIST` survives a given-up last segment, late segments are deleted, an init retry expires, an unrepresentable delete wait is refused, an unchanged init is not resent and `Sender::on_lost` marks a discontinuity.
- Interface-2 DASH push (#4880): `SenderConfig::with_dash(DashManifest)` uploads a dynamic full-profile MPD whose one Representation's `SegmentList` names the uploaded window with a millisecond `SegmentTimeline` (a gap for a given-up segment), static at the end.
- Interface-2 objects served while their upload arrives (#4881): `Receiver::begin`/`append`/`finish`/`abort` and `read_at` (a complete object first, else the bytes so far), bounded by `ReceiverLimits::max_uploads` and the object cap.
- `ingest::cmaf_sender` (#4882): the Interface-1 (CMAF ingest) source: probe, the §6.2 item 16 manifest or `Streams(<id>.<ext>)` naming without one (items 2 and 9), each track's header before its segments, one numbered segment per body, the header again after an error, three-duration resend, the shared credential, redirect and `403` rules, one request in flight per track. `ingest::cmaf_source::CmafSource` muxes one CMAF track per stream track (`transmux::CmafMuxStage`) and feeds it, with `on_lost` and `on_tracks` for losses and track-set changes.
- Second ingest review (#4538, #4880-#4882): the Interface-1 header is one pending object (a 5xx waits the retry interval, a 3xx follows its `Location`, a 401 is answered once, a refused header is given up with the segments it would open); the probe is not retried, the manifest is bounded by the resend window and a track with no header blocks the others for one segment duration at most; the item-16 MPD goes up once each track's first segment is known, `startNumber` 1 against the epoch with the first segment numbered from its `tfdt`, `@bandwidth` measured, and again when a track is added (16g); a track id that is not one path segment is refused; `next_deadline` never names a segment that cannot go up. The Interface-2 DASH MPD starts a Period wherever the initialization changes (each with its own `Initialization` and `presentationTimeOffset`); both MPDs carry `@codecs` read from the initialization segment (`SenderLimits::init` bounds the read); an unrenderable manifest is `SenderEvent::ManifestUnrenderable`, never an empty upload; an `https` upgrade keeps the default port and a redirect target loses its userinfo. The receiver pins a reader to one upload (`Receiver::follow`, `FollowCursor`, `Followed`), keeps an upload's frames as shared `Bytes` (`append` takes `Bytes`), aborts an upload on DELETE, and keeps a folder's newest manifest over unnamed media under it.
- Third ingest review (#4538, #4880-#4882). `ingest::cmaf_source::CmafSource::new` also takes `max_fill` and the wall-clock time of `now`: each video track opens on a sync sample at start and after lost media (`transmux::live_join::SyncGate`, the gate the other push output uses); lost video is filled up to `max_fill` with the last sync sample held, every segment holding some of it labelled `slat` (DASH-IF ingest §6.2 item 18), and any other loss stays a jump in `tfdt` while the `mfhd` sequence goes on (items 10-11), reported as `CmafSourceEvent::Filled` or `Discontinuity`; media time counts from the Unix epoch (item 16e), anchored again by `on_discontinuity`; tracks that are not video are cut where the first video track is (§6.9) and start where it starts; `finish` and a removed track send the open fragment labelled `lmsg` (item 19); a changed track goes on under its name with its sequence and timeline; a track that is not carried is reported once. `CmafSender` numbers every segment from its own `tfdt`, names objects under a manifest with the one pair of templates `$RepresentationID$/init.mp4` and `$RepresentationID$/$Number$.m4s` for every track (§6.2 items 16b-c); `Streams(<id>.<ext>)` naming is the default, which the DASH-IF reference receiver takes, starts the session with the first CMAF header instead of an empty request (item 1), reports a refused header as `CmafSenderEvent::TrackFailed` and tries it again with the next segment, lets the tracks go on while a refused manifest is tried again, keeps what was given for a removed track (`remove_track`, `replace_track`, `is_idle`), and no longer has `on_lost`. The Interface-1 receiver takes a CMAF header before the manifest as the session's probe (`RequestMeta::with_body`) and refuses manifests whose templates differ in any character, including a CMAF file extension only (§6.2 items 16b-c). livesim2 `cmaf-ingest-receiver` v1.15.3 reads the media type from a `.cmf?` extension, so it does not accept that manifest form for video and audio together; it accepts the default `Streams()` naming. `@codecs` read from an initialization starts with the sample entry it has (`avc3`, `hev1`), an audio-only initialization is `audio/mp4`, and the Interface-2 MPD's `SegmentTimeline@t` and `@presentationTimeOffset` are the segments' own decode times. `client::Action`'s `Debug` names the Annex I request headers and never prints their values.

### Fixed

- A live Period entered from the one before it now goes on, lane by lane, after the media that lane already requested instead of joining at its own live edge (lanes with different segment durations reach different ends). When a refresh named the next Period only after segments past its start had been requested under the open-ended Period before it (livesim2's `periods_N/continuous_1` shows the next Period only once it has started, and both Periods address the same segments), the client fetched and delivered those segments a second time and reported a discontinuity on a continuous presentation (#4967).
- A lane of a late-named live Period now goes on from its associated lane of the Period before, the one whose AdaptationSet has the same `@id` (ISO/IEC 23009-1:2026 5.3.2.4), not from the first lane of the same kind; without an associated lane it goes on from the only lane of its kind, and among several unassociated ones it starts as a new lane. The engine currently builds one lane per kind, so this guards the coming multi-lane cases (#4997).
- `CmafSource` never uploads fragments from both sides of a signalled discontinuity (`on_discontinuity`) as one segment. The #4976 merge could join a held fragment with the first fragment of the new timeline when that one started less than half a target duration later, so one uploaded segment held a forward jump in decode time. A sliver that ends the old timeline now goes up with the fragment before it instead, unless that segment already took a sliver: an uploaded segment is one fragment and at most one sliver (#4989).
- `CmafSource` no longer sends a sliver fragment on its own when the next fragment starts less than half a target duration after it. A looped or re-anchored source whose audio starts a frame ahead of its video left a one-frame audio fragment just before a whole second; it went up alone, and a receiver that numbers segments by the nearest segment boundary (livesim2 `cmaf-ingest-receiver`) gave it and the next fragment the same number and refused the second ("sequence number not increasing"). The two now go up as one segment under the earlier `tfdt`. No segment was ever sent twice (#4976).
- Alternative MPD (`@uri`) and ImportedMPD URLs now pass the same http(s), scheme-downgrade and origin-pin policy as every other MPD-derived URL; a refused alternative reports `Notice::AlternativeMpdFailed`, and a refused import falls back to the Linked Period. An alternative presentation keeps the main MPD's policy origin for its own fetches. A refused import shifts the remaining Linked Periods before the pending imports are indexed, and an import answer's final URL is policy-checked before it becomes the BaseURL anchor; a merged import that cannot be applied falls back to the Linked Period (#4942).
- A Representation superseded by a live MPD refresh or a caller switch releases its segment plan, candidates, demuxer, address-table entry and missing-segment flag once its queued slots and requests are drained; repeated Representation renames no longer grow the client's state with each refresh (#4939).
- Alternative MPD, non-linear selection and supplementary Preselection state is pruned to what the current MPD names before new events are admitted, so stale events no longer count against the caller's event cap; the queue is rebuilt incrementally for events arriving at one playhead. `DashConfig::max_alternative_events` (from `DashBounds::with_max_alternative_events`) is the caller's bound on remembered events; more are reported as `Notice::AlternativeMpdFailed` instead of retained. `StateSize::alt_events` reports the held count (#4941).

### Documentation

- Segment Sequence and list MPD support from real files and spec-only entries are distinguished in `README.md` and `docs/COVERAGE.md` (#4601, #4602).
- README, rustdoc and examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

## [0.9.0] - 2026-12-08
### Changed

- Technically breaking: `DashTimings`, `DashBounds`, `PullLimits`, `DashifIngestLimits`, `AddressBounds` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `client::DashClientConfig::new(mpd_url, dash, limits)` no longer takes the output bound: `client::PullLimits::max_queued_output_bytes` holds it, with a profile preset (64 MiB Embedded and Device, 256 MiB Server, 512 MiB Headend).

## [0.8.1] - 2026-12-05

### Added

- `DashTimings`, `DashBounds`, `AddressBounds`, `PullLimits` and `DashifIngestLimits` gain `for_profile` and typed `with_*` setters. `PullLimits` uses the `isobmff` preset and accepts 32 MiB (Embedded) or 64 MiB (Device) segment bodies so ordinary 4K segments are not refused (#4766).

### Changed

- `DashifIngestLimits::max_buffered_object_bytes` is 256 MiB on every profile (was 4/16/64/256 MiB), the old Headend value, so no profile refuses a 4K object (#4809).
- The duplicate `MEDIA_UNIT_MAX_BYTES` constants are deleted; the segment and object caps name `broadcast_core::units::UNIT_BYTES_4K` (#4809).
- `DashBounds::for_profile` UTC response cap is 16 KiB on every profile (was 1/4/4/16 KiB); `PullLimits::for_profile` reads a 64 MiB MPD with 1 MiB attributes on every profile (was 1/4/16/64 MiB and 16/64/256/1024 KiB) (#4809).
- Every profile, Embedded included, accepts a 4K media segment: `PullLimits::max_segment_bytes` and `DashifIngestLimits::max_object_bytes` are 64 MiB on all four profiles (Server was 128 MiB, Headend 256 MiB and 512 MiB, Embedded 32 MiB). A per-unit byte cap is a ceiling, not an allocation, so profiles differ in counts and concurrency only (#4766).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `PeriodDocument::new` is no longer `const` and returns `Result<Self, DurationError>`: it refuses a zero target duration or part target with `DurationError::ZeroDuration` instead of letting the MPD renderer panic in debug builds or emit `PT0S` in release. Its fields are private behind accessors, so no caller can reintroduce a zero after construction. `xs_duration_secs_checked` is deleted (#4786).
- Technically breaking: `render_mpd_at` and `render_period_document` return `Result<Option<String>, DurationError>`; a zero duration or one that rounds to zero ticks reaches the caller as a typed error (`DurationError::ZeroDuration` / `DurationError::ZeroTicks`) instead of `None` or a debug panic. Segment tick duration is rounded, not truncated (#4786).
- Technically breaking: `DurationError::Unrepresentable` is new. `render_mpd_at` and `render_period_document` return `Ok(None)` for a Period they cannot render (refused track, undatable origin, an MPD that does not parse back), on the single-Period and multi-Period paths alike; `Err` is only for zero or invalid durations (#4786).

### Documentation

- Corrected the crate summary: the MPD model and bounded parser live in `broadcast-dash`; this crate consumes them (#4797).

## [0.8.0] - 2026-12-04
### Fixed

- A `SegmentTimeline` run whose last segment start does not fit in `@timescale` ticks is a typed `AddressError::Overflow`; it is no longer counted by `len()` while every `get()` past the representable prefix returns `None` (fuzz `dash_address`).
- A `SegmentTimeline` `Pattern` repeat is one run with arithmetic index and time lookup, not one run per segment; `AddressBounds::max_timeline_segments` documents what it bounds. A `@startNumber` near `u64::MAX` is a typed `AddressError::Overflow` at the first unrepresentable number instead of a repeated URL (R10-4, R10-15, #4710).
- A SegmentTemplate or SegmentList with `@k` above 1 (a Segment Sequence) is refused with `Unsupported::SegmentSequence` instead of being addressed as whole Segments of `@duration`.
- Citations and the `@type="list"` refusal point at ISO/IEC 23009-1:2026 and `private/specs-verified/dash/23009-1-2026/`.
- The reported `SegmentTimeline` gaps are forgotten once a representation's plan no longer carries them, so a standing gap in a sliding live window keeps one key instead of adding one per refresh (#4373).
- A damaged media segment reaches the player as exactly one report: the
  streaming MP4 reader's own `DemuxEvent::Damage`, forwarded as it arrived,
  instead of that report plus one derived from the demuxer's degradation
  signal. The report a damaged segment carries is therefore the reader's
  specific kind (e.g. `Resynchronised` for a malformed `moof`) rather than
  `MediaUnitDropped`.

### Breaking

- `PullLimits::validate` refuses `max_inflight_segments == 0` (field `max_inflight_segments`); the window was silently read as 1 (#4702, R6-7).
- `Action`'s ranged fetches carry `byte_range: Option<broadcast_core::range::ByteRange>` (was `broadcast_net::range::ByteSpan`); the serialised form is unchanged. `broadcast_dash::ByteRange` is now `ByteRangeSpec` (#4672).
- `DashClient::next_wake` is `next_deadline`. Every input takes the clock last, as `Stage::feed` does: `on_mpd(bytes, now)`, `on_mpd_with(bytes, meta, now)`, `on_mpd_unchanged(meta, now)`, `on_mpd_failure(failure, now)`, `on_init`/`on_index`/`on_segment(id, bytes, now)`, `on_failure(id, failure, now)`, `on_utc_response(id, response, now)`, `on_utc_failure(id, failure, now)`, `retry(id, now)`, `skip(id, now)`, `set_wall_clock(unix, now)`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The DASH-IF ingest session reports a track past the largest track id as `TrackDropped` instead of wrapping; a UTC sample's mid-point is exact to the nanosecond.
- `timing::utc_timing::HTTP_NTP_RESOLUTION` is deleted: `DashTimings` and `DashConfig` gain `http_ntp_resolution`, and `sample_from_body` takes it as its last argument (#4583).
- No `headers` type is in the public API: `ResponseMeta` and `UtcResponse` carry `date: Option<jiff::Timestamp>`, `ResponseMeta::etag`/`last_modified` are `Option<String>` (the header values as sent), their `with_*` setters take those, and `timing::utc_timing::sample_from_date_header` takes a `jiff::Timestamp`. Read a `Date` with `broadcast_net::http_date::parse_http_date`.
- `PresentationEpoch::from_epoch` is removed: it returned its argument.
- `server::render_mpd_at` and `server::PeriodDocument::new` take `min_buffer_time` (after `part_target`); the origin no longer writes a library-chosen `MPD@minBufferTime` (#4560).
- The re-exports of `broadcast-dash` and `broadcast-net` items are gone: `mpd::{descriptors, inherit, model, template}` and the root MPD types, `limits::Limits`, `error::{Limit, MpdError, Unsupported}`, `address::template`, `timing::datetime`, `timing::http_date` and `timing::utc_timing::UtcScheme`. Import them from `broadcast_dash` (`xs_datetime` for `datetime`, `utc_timing::UtcScheme`) and `broadcast_net::http_date` (#4560).
- The addressing and ingest numbers are the caller's: `limits::{MAX_TIMELINE_SEGMENTS, MAX_BASE_CANDIDATES}` and `timing::utc_timing::UTC_BODY_MAX_BYTES` are deleted. `limits::AddressBounds` (a plain value struct) is `PlanOptions::new`'s argument (`PlanOptions` no longer has `Default`) and a field of `DashBounds` with `utc_max_body_bytes`; `TimelineIndex::build`, `PlanInput::new`, `base_candidates`, `representation_candidates` and `sample_from_body` take the bound. `DashifIngestLimits` and `DashifIngestConfig` gain `max_buffered_samples` and `max_read_bytes` (the former `BUFFERED_SAMPLE_CAP` 64 and `MAX_TS_READ` 65 536). Refs #4560.
- `client::Failure` is deleted: the observation is `broadcast_net::failures::Failure`, shared with `hls-runtime`, and is not re-exported here; import it from `broadcast_net` (#4243).
- `server::render_mpd_at` and `server::render_period_document` take the `&broadcast_dash::limits::Limits` they re-parse the MPD they rendered under; `ingest::ManifestGrouping::from_mpd` takes the limits for the Manifest, and `ingest::DashifIngestConfig::new` takes them as its third argument (field `mpd_limits`) (#4489).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). The failure counter is `broadcast_net::failures`; `MonoUtc` is `broadcast_net::mono_utc::MonoUtc`.
- `DashConfig` and `PullLimits` have no `Default` and are no longer `#[non_exhaustive]`: build them as struct literals so every field is the caller's. `DashClientConfig::new(mpd_url, max_queued_output_bytes, dash, limits)` takes both. `DashConfig` gains `early_retry_cap`, `missing_tail_max`, `rotate_after_failures`, `max_remembered_done` and `forced_resync_min_gap` (the numbers the engine fixed), validated where zero is meaningless; the `DEFAULT_*` constants, `DEFAULT_ISOBMFF_LIMITS` and `DashifIngestConfig`'s `Default` and `DEFAULT_MAX_*_BYTES` are deleted (#4388, #4489).
- `PullLimits::isobmff_limits` and `DashifIngestConfig::isobmff_limits` carry the ISO BMFF reader's caps (#4377).
- `media-plane` is no longer linked by a client build (#4438): `server` and `ingest::session` (the DASH-IF ingest session) are behind the new `server` feature, off by default.
- `DashClientConfig::new` takes the required `max_queued_output_bytes: NonZeroUsize` (no default): once the queued output reaches it `poll` issues no fetch and `next_wake` is `None` until `next_output` drains it; the queue exceeds it by at most `max_inflight_segments` bodies of `max_segment_bytes`. `DashClient::queued_output_bytes`/`output_backlogged` report it (#4367).
- An `https` MPD no longer makes the client fetch an `http` URL (BaseURL, segment, `Location`, `UTCTiming`, a redirect's final URL): the Representation is dropped with the new `DropCause::SchemeDowngrade`, as HLS and Smooth refuse a downgrade. `DashConfig::allow_scheme_downgrade` (default `false`) opts back in. `Location` and `UTCTiming` references also go through the control-character check (#4430).
- Video selection filters and picks through `broadcast_common::abr::allowed`/`choose_variant`, as HLS and Smooth do: a Representation declaring no `@codecs` is admitted (it cannot be proven unsupported), every codec entry of a Representation must match a `supported_codecs` prefix (not any one), `Some(vec![])` admits only a Representation with no codecs, and a bandwidth tie keeps the first Representation (#4397).
- `selection::Policy` is deleted: `select` takes
  `broadcast_common::abr::Policy` (its codec-prefix limit is now
  `supported_codecs: Option<Vec<String>>`) plus the chosen audio language as a
  separate `preferred_audio_language: Option<&str>` argument.
  `PullLimits::policy` is an `abr::Policy` and `PullLimits` gains
  `preferred_audio_language`.
- The Representation demux drives `transmux::segment_demux::SegmentDemux`:
  the client no longer folds `Mp4Demux` events itself; its sample-encryption
  and skipped-track rules are unchanged (issue #4244).
- `ingest::DashifIngestSession::abort_segment` returns `Result<(), SessionError>`
  (an aborted partial segment is reported and a `Fail` disposition can stop it).
- `client::demux::SegmentStage`'s reader reports are coalesced by kind, and a
  track abandoned mid-segment reaches `Output::TrackSkipped` (it was dropped).
- `Notice::damage` (public) and one report alongside every `Output::Notice`:
  an uninterpreted extension (`EventStream`, `Preselection`,
  `PatchLocation`, low-latency addressing, a `UTCTiming` scheme) is
  `MetadataUninterpreted`/informational, while content that is actually left
  out (encrypted representations, a skipped Period, segments that expired) is
  degraded. The notice still names the structure; the report is what
  `DashClientConfig::damage_policy` decides on.
- A failed MPD refresh is reported (`MetadataSkipped`, `Degraded`) once per
  run of failures, and never for a first MPD that never started a
  presentation.
- A segment the client gives up on — a missing tail, an expired live segment, a
  caller's `skip` — is reported (`MediaUnitDropped`, `Degraded`) with its
  number.
- `SegmentPlan::timeline_boundaries`/`TimelineIndex::boundaries` expose the
  gaps a `SegmentTimeline` declares between two `S` runs; the client reports
  each one it bridges as `TimelineRepaired`/`Degraded`, located at the media
  time the gap covers.
- `broadcast-client`'s DASH matrix states the expected report (kind and
  severity, or "none") for every cell and checks it, including the reports a
  clean run of a source produces.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `DashClient::{on_mpd, on_mpd_with, on_mpd_failure, on_failure, on_utc_response, retry_mpd, poll, on_init, on_index, on_segment, retry, skip}`, `set_wall_clock`, `utc_at`, `mono_for_utc`, `next_wake`, `on_mpd_unchanged` and `on_utc_failure`, the `received`/`sent`/`mono` fields of the UTC timing and response-metadata types and their constructors take and carry `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `SegmentTimeline` duration patterns (ISO/IEC 23009-1:2026 5.3.9.6.5): an `S` with `@p`/`@pE` is planned from its `Pattern` (the pattern wraps, as the standard's example G.27 requires), with a negative `@r` and a caller-bounded segment count; `AddressError::{UnknownPattern, PatternEntryOutOfRange}`.
- `AddressError::SidxZeroTimescale`: a `sidx` stating `timescale` 0 (which `isobmff` now carries as read) is refused when its segments are addressed (#4318).
- `server::PresentationEpoch::successor` and `EpochError`: `startNumber`, the presentation start and the media timeline start of a programme that continues another, moved out of multimux; overflow or a regressing numbering is a typed error, never a saturation (#4441).
- `server`: the live-origin engine an HTTP origin serves a dynamic MPD from,
  moved out of `multimux`'s DASH routes (issue #4229) so the origin lives in
  the sans-IO DASH crate rather than the tokio/axum adapter.
  `DashState` (one program's window of closed segments drained through
  `DashState::drain` from the caller's segment log, its track-spec log, its
  `PeriodCursor`, its rendered-MPD cache through `DashState::cached_mpd`/`MpdStamp`),
  `PeriodAnchor`/`PeriodCursor`/`PeriodPlan`/`PeriodRun`/`period_runs`/
  `period_plans` (the Period split at a gap placeholder, at an init generation
  change and at a discontinuity), `render_mpd_at`/`render_period_document`/
  `assemble_mpd`/`PeriodDocument` (the MPD assembly over `broadcast-dash`,
  `DashFlavour::{Standard, LowLatency}`), `select_representable_track` (skips an
  opaque track ahead of a representable one), `DashServing` (the retained
  program lookups a multi-Period MPD needs), `PresentationEpoch` (the
  numbering and presentation start a program continues), `format_iso8601`/
  `publish_time`/`publish_timestamp` (rendered through
  `broadcast_dash::xs_datetime::format_xs_datetime`), `xs_duration_secs`/
  `xs_duration_secs_checked` (`DurationError`), `ASSET_ID_SCHEME`,
  `FIRST_SEGMENT_NUMBER` and `DEFAULT_REPRESENTATION_TRACK`. `start_number`
  spells the `SegmentTemplate@startNumber` a program advertises from its
  epoch, and `PresentationEpoch::of` builds the epoch state from the
  numbers the caller's program already has (never from `first`), so a program
  published under a DVR archive floor or a carried-over numbering keeps its
  own first number. The MPD output is byte-identical to the multimux renderer
  it replaces: `format_iso8601` renders `availabilityStartTime` through
  `broadcast_dash::xs_datetime::format_xs_datetime` unchanged, and every
  multimux DASH golden and end-to-end test passes unchanged.
- `ingest::DashifIngestSession::with_damage_policy` (`DamagePolicy`, default
  reports everything): the ingest session publishes a `Damage` for each skip it
  makes through `SessionEvent::Damage`. Reported: an HLS manifest it ignores, a
  segment that arrives out of order (delivered, flagged), a segment or aborted
  segment body that ends mid box group, a track the init cannot set up or that
  is encrypted, and every damage the segment reader publishes. `SessionError`
  gains `Damage`; a `Fail` disposition stops the request with it. An identical
  header or segment repeat and a re-sent manifest are DASH-IF §6.2.19 restarts
  and report nothing.
- `Output::Damage(broadcast_core::damage::Damage)`: the one report of content
  the reader skipped, altered or truncated, delivered in order with the
  outputs around it. Each degradation the MP4 reader only describes is
  converted to that report (coalesced by kind per segment, with the count kept
  by `FragmentDamaged`), and a report the reader publishes is forwarded
  verbatim. `DashClientConfig::damage_policy` (with `with_damage_policy`)
  decides what a report means: `Report` for everything by default, or `Fail`,
  which ends the presentation with `Fatal(FatalKind::Damage)` carrying the same
  report.

### Changed

- The cross-origin pin uses `broadcast_common::url_ref::same_origin` (RFC 6454 origin equality) instead of its own scheme, host and port comparison (#4437); for the http and https URLs the pin sees the two agree.
- The ingest session's test MPDs render from a summary log, matching the
  packager's new sample-free shape.
- The client demuxes each Representation through one long-lived streaming MP4 stage (`transmux::mp4_demux::Mp4Demux`) that is fed the Initialization Segment once and then each media segment in turn, instead of a fresh whole-input demux of `init ++ segment` per segment. The init is parsed once and no init-plus-segment buffer is allocated per segment; a damaged segment costs only itself, and a segment the reader refuses leaves the following segments playable. The `ingest` session (`DashifIngestSession`) demuxes through the same per-Representation stage. Outputs are unchanged.

## [0.7.0] - 2026-11-22
### Breaking

- **BREAKING:** `jiff` 0.2 -> 1.0. The wall-clock API (`DashClient::set_wall_clock`, `DashClient::utc_at`, `PlanOptions::with_horizon` and `PlanOptions::horizon_utc`) takes and returns jiff 1.x `Timestamp`s.
- **BREAKING:** builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `broadcast-dash` 0.2 -> 0.3, `container-probe` 0.5 -> 0.6, `media-plane` 0.13 -> 0.14, `transmux` 0.32 -> 0.33). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each and a single `jiff` 1.x.

### Tests

- The ingest size budgets and their setters, the `styp`/`lmsg` brand scan, the per-track state machine's clock and the buffered-sample cap have tests that fail if any is removed or off by one (audit 22 finding 52, #3020).
- The segment-addressing arithmetic (`@endNumber`, the short last segment, a negative `@r` cut at the next `S@t`, `@presentationTimeOffset`, the dynamic availability window, the per-level `@timeShiftBufferDepth`, `sidx` numbering) has tests that fail if an operator or boundary moves (audit 22 finding 51, #3019).
- The live-edge and UTC-timing boundaries, the static-vs-dynamic Period kind, `BaseURL` offset accumulation and the AdaptationSet classification arms have tests that fail if any changes (audit 22 finding 53, #3021).
- Every `name()` label of the client's event vocabulary and the representation/`UTCTiming` ids are pinned to their exact strings (audit 22 finding 54, #3022).
- The client engine's fault labels, the rounded `@maxSegmentDuration`, the bookkeeping accessors, the MPD retry gate, the addressing causes surfaced as a fatal, the single-segment tail rule and the `BaseURL` candidate rotation have tests that fail if any changes (audit 22 finding 50, #3018).

## [0.6.0] - 2026-11-17
### Changed
- Test-only: `MAX_BASE_CANDIDATES` has an over-limit test that fails if the cap is removed (audit 20 finding 52, #2863).

## [0.5.0] - 2026-11-15
### Changed
- BREAKING: the public wall-clock and media-time surface is `jiff::Timestamp`/`Duration`/`SignedDuration`, not microsecond integers (#2730). `address::DynamicContext` is `{ availability_start: jiff::Timestamp, time_shift_buffer_depth: Option<Duration>, availability_time_offset: jiff::SignedDuration, horizon_utc: Option<jiff::Timestamp> }` (and `new` takes those), `address::PlanInput` is `{ period_start: Duration, period_end: Option<Duration> }`, `address::SegmentRef`/`address::ResourceRef` carry `start: jiff::SignedDuration`, `duration: Duration`, `available_from`/`available_until: Option<jiff::Timestamp>`, `SegmentPlan::period_start()`/`available_from()`/`available_until()`/`index_at_or_before(jiff::SignedDuration)` replace `period_start_us()`/`available_from_us()`/`available_until_us()`/`index_at_or_before(i128)`, `PlanOptions::horizon_utc`/`with_horizon` replace `horizon_utc_us`/`with_horizon_utc_us`, `timing::period::PeriodTiming` is `{ start: Option<Duration>, end: Option<Duration> }`, `timing::availability::ato_seconds` returns a `jiff::SignedDuration` (replacing `ato_seconds_to_us`), `timing::live_edge::{presentation_delay, join_time}` take/return `Duration`/`SignedDuration` (replacing `presentation_delay_us`/`join_time_us`), `timing::clock::Anchor::utc` is a `jiff::Timestamp` and `uncertainty` a `Duration` (replacing `utc_us`/`uncertainty_us`), `UtcClock::utc_at`/`mono_for_utc` take/return `jiff::Timestamp`, and `timing::utc_timing::UtcSample` is `{ mono: Timestamp, utc: jiff::Timestamp, uncertainty: Duration }`. The `utc_us` `Anchor`/`UtcSample` fields and the `*_us` media-time fields are removed; the internal `i128` microsecond arithmetic stays internal.

- BREAKING: `address::AddressError::Sidx` and `ingest::SessionError::Demux` wrap a `transmux::Error` (via `#[from]`) instead of a formatted `String`, so callers branch on the typed failure rather than its message text. `AddressError`, `PlanError` and `SessionError` are `PartialEq` but no longer `Eq` (`transmux::Error` is not `Eq`) (#2734).
- BREAKING: `client::ResponseMeta` and `client::UtcResponse` carry typed headers: `date: Option<headers::Date>`, `etag: Option<headers::ETag>`, `last_modified: Option<headers::LastModified>` (was `Option<&str>`), and their `with_date`/`with_etag`/`with_last_modified` take those types. `ResponseMeta` is `Clone` but no longer `Copy` (an `ETag` owns its value). A header the typed reader refuses is absent, as it is in the response's own header map. Migration: read the value from the host's `http::HeaderMap` with `typed_get::<headers::Date>()` (and the same for `ETag`/`LastModified`) (#2692).

- BREAKING: the clock surface is `Timestamp`/`Duration`, not raw microseconds (#2686). `client::DashConfig`'s spans are `core::time::Duration` (`utc_timeout`, `utc_wait`, `utc_max_rtt`, `host_clock_uncertainty`, `availability_margin`, `early_retry`, `early_grace`, `min_mpd_refresh`; `live_delay: Option<Duration>`), `utc_resync` is `Option<Duration>` (`None` never re-syncs on age, replacing the `u64::MAX` sentinel), and the `DEFAULT_*_US` constants are `DEFAULT_*` `Duration`s with the `_US` names removed. `client::ResponseMeta::sent`/`received` and `client::UtcResponse::sent`/`received` are `Timestamp` (was `sent_us`/`received_us: u64`), `FailureClass::NotYetAvailable::retry_at` is a `Timestamp`, `Output::ClockSynced::uncertainty` is a `Duration`, `timing::utc_timing::Exchange` is `{ sent, received: Timestamp }`, `sample_from_exchange`/`sample_from_body`/`sample_from_date_header`/`sample_from_direct` take `Duration`s (`TimingError::RttTooLarge { rtt, max }`), `timing::clock::Anchor::mono` and `UtcClock::utc_at`/`OfferPolicy::resync` are `Timestamp`/`Duration`, and `DashClient::set_wall_clock(now, unix: jiff::Timestamp)` takes the host's wall clock as a `jiff::Timestamp`. `DashClient::next_wake() -> Option<Timestamp>`. Migration: wrap a microsecond reading in `Timestamp::from_micros(..)`, a span in `Duration::from_micros(..)`, and `Some(unix_us)` in `jiff::Timestamp::from_microsecond(..)`.
- `DashClient` builds every deadline with `Timestamp::checked_add`, so a span past the end of the clock never fires instead of being clamped to `u64::MAX` and staying due forever; the periodic UTC re-sync follows `DashConfig::utc_resync` rather than the default constant (#2686).
- BREAKING: `client::DashClientConfig::new(url)` takes a `url::Url` (not `impl Into<String>`), `DashClientConfig::mpd_url`/`DashClient::mpd_url()`/`DashClient::set_mpd_base` are `url::Url`, and every `client::Action` URL is a `url::Url` (#2655 C2).
- BREAKING: `client::Action`'s ranged fetches carry `byte_range: Option<broadcast_common::range::ByteSpan>` (offset + non-zero length) instead of `Option<(u64, u64)>` (#2655 C1).
- BREAKING: `mpd::base_url::resolve`/`resolve_chain` and `mpd::urls::BaseCandidate::resolve` return `Result<ResolvedRef, ResolveError>` (a new `ResolvedRef::{Absolute(Url), Relative(String)}` and `ResolveError::{ForbiddenChar, SyntheticScheme, Join}`) instead of `Option<String>`, so an absolute URL and a relative reference are distinct and a failure names its cause (#2655 C4).
- BREAKING: `ingest::RequestMeta` is now `#[non_exhaustive]`; build it with `RequestMeta::new(method, path)` + `with_content_length`/`with_chunked`/`with_body_empty` instead of a struct literal (#2664).
- BREAKING: `address::MediaSegment::timescale` and `SegmentPlan::timescale()` are `Timescale` (was `u64`), and `timing::availability::{ticks_to_us, segment_available_from_ticks, segment_available_until_ticks, complete_count_constant}` take a `Timescale`. The zero-timescale branches (a plan with no index offsets, a conversion yielding 0) are gone: a zero `@timescale` is refused by `broadcast-dash` at parse and cannot be constructed here (#2657).
- BREAKING: every `now` `DashClient` takes is a `broadcast_common::stage::Timestamp` (the host's monotonic clock, microseconds) instead of a `now_us: u64`: `poll`, `on_mpd`, `on_mpd_with`, `on_mpd_unchanged`, `on_mpd_failure`, `retry_mpd`, `on_init`, `on_index`, `on_segment`, `on_failure`, `retry`, `skip`, `on_utc_response`, `on_utc_failure`, `set_wall_clock` and `utc_at`. Migration: wrap the host's microsecond reading in `Timestamp::from_micros(now_us)`; the engine's own microsecond arithmetic is unchanged.
- `quick-xml` is a dev-dependency only (its parser is reached through `broadcast-common::xml`), so it no longer appears in the built dependency graph.

### Fixed
- A live MPD refresh deadline that does not fit the clock is no deadline rather than a saturated one: the refresh interval after an update (and after a stale MPD) is added with `checked_add`, so a host clock near the end of its range goes idle instead of waking on every poll forever (#2685).

## [0.4.0] - 2026-11-14
### Changed
- BREAKING: `DashifIngestSession::new()` takes a `DashifIngestConfig`; the `Default` impl is removed (#2514).
- BREAKING: `DashClient::new(url, dash, limits)` takes a `client::DashClientConfig` (`DashClientConfig::new(url).with_dash(..).with_limits(..)`) (#2514).
- BREAKING: HTTP `Date` parsing moved to `broadcast_common::http_date` (re-exported as `timing::http_date`): `timing::datetime::parse_http_date` is removed; call `timing::http_date::parse_http_date`, which reports `HttpDateError` instead of `DateTimeError`.
- BREAKING: `mpd::descriptors::roles` is removed with the move of the MPD model into `broadcast-dash`; filter a `Descriptor` slice on `scheme_id_uri == descriptors::SCHEME_ROLE` and map each `value` through `Role::from_value`.
- `mpd::base_url` joins each `BaseURL` chain entry through `broadcast-common::url_ref::resolve`, the workspace's one guarded resolver, and `mpd::base_url::first_forbidden_char` is the shared control-character check plus its own whitespace rule; a space is now refused too, matching the shared resolver (issue #2458).
- `timing::clock::Anchor::utc_at`/`mono_for_utc` map through `broadcast_common::time::MonoUtc` instead of repeating the anchor arithmetic; the saturation to `i64`/`u64` stays here, and the clock still never reads a time source.
- BREAKING: `SegmentPlan::index_at_or_before`, `available_from_us` and `available_until_us` return `Result<Option<_>, AddressError>` instead of folding an addressing failure into `None`.
- BREAKING: the MPD model, parser and `SegmentTemplate` grammar live in the new `broadcast-dash` crate. `mpd::model`, `mpd::descriptors`, `mpd::inherit` and `address::template` are re-exports of `broadcast_dash` (so `dash_runtime::mpd::Mpd` and friends keep resolving), and `limits::Limits` is a re-export of `broadcast_dash::limits::Limits`. Code that imported from `dash_runtime::mpd`, `dash_runtime::address::template` or `dash_runtime::limits` keeps compiling; new code should depend on `broadcast-dash` directly. `error::{Limit, MpdError, Unsupported}` are re-exports of `broadcast_dash::error`. The `xs:dateTime`/NTP readers moved to `broadcast_dash::xs_datetime` (still at `timing::datetime`) and the HTTP `Date` reader gained its own module, `timing::http_date`; `TimingError::DateTime` now carries only `broadcast_dash::xs_datetime::DateTimeError`, and a bad `Date` value is `TimingError::HttpDate(..)`.
- The MPD reader's namespace and hostile-input bound tests lost when the reader moved out of transmux are back, against `dash_runtime::mpd::Mpd` (issue #2340), and the DASH validator golden now has a test that a refused MPD is recorded as `dash-parse-error`, never as `clean`.
- BREAKING: `address::template::substitute` returns `Result<String, TemplateError>` and `SegmentPlan::get` returns `Result<Option<SegmentRef>, AddressError>`. A template naming `$Number$`/`$Time$` the caller has no value for, or a template that does not parse, is now an error instead of silently dropping the identifier (yielding a URL such as `chunk-.m4s`) or an empty string, which fetched the wrong segment.

### Added
- `ingest::DashifIngestConfig` (`max_object_bytes` 64 MiB, `max_buffered_object_bytes` 8 MiB, `buffered_budget_bytes` 64 MiB; `with_*` setters; `DEFAULT_*` consts) and `DashifIngestSession::config`: the limits a DASH-IF ingest host enforces now live with the session instead of in multimux (#2514).
- `ingest` module: DASH-IF Live Media Ingest (Interface-1) sans-IO engine (`DashifIngestSession`, `classify`, `RequestMeta`, `IngestObject`, ...) moved from `multimux` (issue #2480).
- `mpd::base_url` (`resolve`, `resolve_chain`, `first_forbidden_char`): RFC 3986 §5 URL-reference and `BaseURL`-chain resolution over `url::Url::join`, moved from `transmux`, whose only caller was this crate; `mpd::urls` now resolves through it instead of `transmux` (#2355).
- `address::template::match_url`: reverse segment-template matching (an uploaded segment URL to its representation id and `$Number$`/`$Time$`/`$Bandwidth$`), moved here from transmux so dash-runtime is the one MPD reader (#2340).
- `PresentationType::List` and `Period::imported_mpd` (`ImportedMPD`): the `MPD@type="list"` value and the Period element ISO/IEC 23009-1 6th edition adds. `DashClient` refuses a list MPD with its typed unsupported error rather than playing it as static.

### Fixed
- `TimelineIndex::build` still computed (and could fail with `AddressError::Overflow` on) the clock advance after the last `S`, where the new value is never used; it is now computed only when another `S` follows.
- `TimelineIndex::build` computed the run span (`@d * count`) even when a negative-`@r` run was cut by the next `S@t` and the span was unused, so a legal timeline with a huge `@d` failed with `AddressError::Overflow`; the span is now computed only when it advances the clock.
- A `SegmentTimeline` `S` with a negative `@r` followed by an `S@t` that falls inside its last repeat now ends that last Segment at the `S@t` instead of letting it overrun the next run; the overlap made a later Segment's `segment_available_from` time earlier than its predecessor's (found by the `dash_address` fuzz target).
- A segment-address failure after the initial plan (for example an `index * duration` overflow that index 0 does not hit) drops the Representation with `DropCause::Addressing`, or ends the presentation with `FatalKind::UnsupportedAddressing` when it was the only track, instead of the client silently waiting forever.
- A list presentation (`MPD@type="list"`) is refused with `FatalKind::Unsupported(Unsupported::PresentationTypeList)` instead of `MpdInvalid { reason: "presentation_type_list" }`; the refusal now carries the typed error every other unsupported feature uses.
- `init_reference` now propagates a non-`IndexRequired` plan error as `DropCause::Addressing` instead of treating the representation as having no init segment; `note_exhausted` drops the affected lane with the typed cause instead of silently excluding it from the tail-wait computation.
- `@duration` on a parent level and a `SegmentTimeline` on a child level (or the reverse) are refused as `InheritError::DurationAndTimeline`, as two attributes on one level already were: our reading of ISO/IEC 23009-1 §5.3.9.2.1 (`private/specs-verified/dash/23009-1/05-3-9-segment-information.md`) is that a Representation's effective Segment information may not carry both `@duration` and a `SegmentTimeline`, and the child's timeline used to silently replace the inherited duration.
- A Representation inherits its AdaptationSet's `SegmentTemplate` timeline when it declares none of its own; the segment plan used to see no timeline there (found by pinning media-doctor's DASH validator on the ISO 23009-1 examples, where example G22 produced 18 timeline findings instead of 3).
- A whole-second `xs:dateTime` (an `http-xsdate`/`http-iso` body or a `direct` value) is centred half a second later with a half-second uncertainty, as a whole-second HTTP `Date` already was; a server that floors the time left the clock up to 0.5 s behind. A value with a fraction is taken as stated.
- A `sidx` reference of size 0 still advances the subsegment timeline by its `subsegment_duration`; every later subsegment used to start early by the skipped duration.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `container-probe` 0.3 -> 0.4, `transmux` 0.30 -> 0.31.
- New sibling dependencies: `broadcast-dash` 0.1, `media-plane` 0.11.

## [0.3.0] - 2026-11-07
### Added
- `Limits::xml_limits()`: the XML-level bounds as the shared `broadcast_common::xml_chars::XmlLimits`; `From<XmlLimit> for Limit`.

### Documentation
- README brought to the common section skeleton (what it does, standards, quick start, what is implemented, design notes, related crates, feature flags, MSRV and licence); the licence heading is spelled consistently (c6 C6-10).
### Changed
- The MPD reader's size, depth, element-count and attribute bounds are enforced through `broadcast_common::xml_chars::XmlBudget` instead of hand-kept counters; `Limits` and every default are unchanged.
- `timing::ticks_to_us` and the plan's microsecond-to-tick ceiling use `broadcast_common::timescale::{to_micros, from_micros}` (c6 F7).
- The `live_fuzz_crash_regression` test and the `dash_client_live` fuzz target share one driver module (`tests/it/common/live_fuzz_driver.rs`) instead of a 322-line copy (c3 d:T1).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- The MPD reader's attribute loop is `broadcast_common::xml_chars::read_attributes_checked` with the attribute count and size limits as its hook; an over-limit attribute count is now reported after (not before) a malformed value on the same start tag (c2 H8).
- `timing::ticks_to_us` rescales through `broadcast_common::timescale` (same floor rounding) (c2 H6).
- XML 1.0 character-data validation (`Char` production, entity/character references) comes from `broadcast_common::xml_chars` instead of a private copy (dedupe D5).
### Removed
- BREAKING: Unused public items `mpd::is_unsupported_urlparam` and `mpd::url_query_info` (c2 TH1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `container-probe` 0.2 -> 0.3, `transmux` 0.29 -> 0.30. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.2.0] - 2026-11-03

### Changed
- Builds against `transmux` 0.29 (was 0.28); no functional change in this crate.

## [0.1.0] - 2026-11-01
### Changed
- `TrackId` assignment is now stable across Periods: ids are keyed by (media kind, AdaptationSet identity: id/group/lang/role) and allocated on first encounter, so a track that continues keeps its id and a Period that drops a kind does not hand that kind's id to a different kind in a later Period (previously ids restarted at 1 each Period). Visible numeric ids for multi-Period presentations can therefore differ from the previous per-Period numbering; consumers must key state by `TrackId` as announced in `Output::Tracks`, not by position. BREAKING for callers that hard-coded per-Period ids. Only the current and previous Period's identities are remembered (`StateSize::track_identities`), so a long live presentation that renumbers AdaptationSet `@id` does not grow state; ids are never recycled, and an identity absent for two Periods gets a fresh id when it returns.

### Added
- Initial release: the core of `docs/dash-runtime/DESIGN.md`, the static and live clients below.
- `mpd`: consume-only MPD model and bounded namespace-aware parser (`Limits`), attribute inheritance down Period > AdaptationSet > Representation, BaseURL alternates (DVB priority) and URL resolution, descriptors (Role, EssentialProperty, ContentProtection, UTCTiming, `urn:mpeg:dash:urlparam:2014`).
- `address`: lazy `SegmentPlan` for `SegmentTemplate` (width tags, `$$`), `SegmentTimeline` (run table, negative `@r`, `@n`), `SegmentList` and `SegmentBase` + `sidx`, with per-segment availability windows; `plan_representation` as the one-call entry point.
- `timing`: `UtcClock` and `UTCTiming` sampling, `xs:dateTime` (accepted subset), HTTP `Date` and NTP readers, PeriodStart derivation, availability and live-edge arithmetic.
- `selection`: pure Representation and AdaptationSet choice by role, language, codec and bandwidth.
- `timing::datetime::parse_http_date` accepts the three HTTP-date forms of RFC 9110 5.6.7 (IMF-fixdate, RFC 850, asctime); the `Retry-After` HTTP-date path of `broadcast-client` shares it.
- `client::config`: `DashConfig` (clock ladder, `UTCTiming` timeouts, early-request cadence, MPD refresh floor, LL-DASH and cross-origin switches) with defaults and `validate()`, and `DashClockPolicy` (design step W-b, `docs/dash-runtime/DESIGN.md` 6.4).
- Fuzz targets `dash_mpd_parse` and `dash_address`; examples `list_segments` and `live_window`.
- `client` (design step W-d1, DESIGN sections 1, 5 and 7): `DashClient` for static presentations. Action/output protocol mirroring `HlsClient` (`FetchMpd`/`FetchInit`/`FetchIndex`/`FetchSegment`; `Manifest`, `PeriodChanged`, `Tracks`, `Init`, `Samples`, `Discontinuity`, `TrackDropped`, `TrackSkipped`, `FragmentDamaged`, `Notice`, `Fatal`, `EndOfStream`), one timeline for all selected sets, init and `sidx` fetch with identity sharing, a bounded in-flight window with in-order delivery, multi-Period playback with `period-continuity`, `FailureClass` (retry/give-up/end-of-Period-tail) with the `broadcast-client` per-segment contract, BaseURL alternate rotation, `urn:mpeg:dash:urlparam:2014` query, `cross_origin_urls` pin, and `select_representation`. 
- Live client (design step W-d2, DESIGN sections 3, 5.2-5.5 and 12): `DashClient` plays dynamic MPDs. The clock ladder (`UTCTiming` sampled through `Action::FetchUtcTiming`, `DashClient::set_wall_clock`, the MPD response `Date`; typed `FatalKind::ClockUnavailable`), `Output::ClockSynced`, join at the presentation delay on each Representation's own timeline, availability gating (`Action` is only emitted from a segment's availability start), `FailureClass::{NotYetAvailable, Expired, SegmentSkipped}`, `Output::SegmentLost`, `Notice::{FellBehind, LowLatencyIgnored, UtcSchemeUnsupported, UtcCrossOrigin}`, MPD refresh with `ResponseMeta`, `MpdValidators`, `on_mpd_with`, `on_mpd_unchanged`, `on_utc_response`, `on_utc_failure`, `next_wake`, `awaits`, `state_size`, stale-`publishTime` and byte-identical detection, `Location`/redirect update URL, MPD Reset, dynamic-to-static, Period addition and expiry, Representation switching on a live presentation. `Error::LiveNotYetSupported` and `FatalKind::LiveNotYetSupported` are removed; `Action::FetchMpd` gained a `validators` field and `on_mpd_failure` returns the `FailureClass`.
- Tests: the `World` simulation (`tests/common/world.rs`, `synth.rs`, `capture.rs`) with live ladder, refresh, Period, failure, capture, long-run, matrix and soak suites; live mutation table; fuzz target `dash_client_live`; example `play_live`.
- Dependency on `container-probe` (`segment::media_fragment`/`progressive_movie`).
- Tests: loopback host over `fixtures/dash/**`, demux-oracle equality for every static fixture, period/continuity/tail behaviour, an 11-fault failure matrix, 48-mutant table; example `play_static`; fuzz target `dash_client_static`.

### Fixed
- `TimelineIndex::build` rejects an `S` whose `@d` is zero with `AddressError::ZeroSegmentDuration` (ISO/IEC 23009-1 5.3.9.6.1). The MPD parser already refused it, but `TimelineEntry::new(0)` and the public `d` field let a hand-built timeline reach the run arithmetic and divide by zero.
- An MPD in which two Periods share a `@id` is rejected as invalid (ISO/IEC 23009-1 5.3.2.2: the identifier is unique in the Media Presentation). Found by the `broadcast-client` fault matrix: a refresh that duplicated the newest Period made the client play that Period's segments again and again. A refresh carrying one is handled like any unparsable refresh (the MPD already held stays in force); a first MPD carrying one is retried.
- Adversarial DASH client review fixes: reset presentations now refetch init bytes; a transiently invalid timeline no longer silences a track; timeline `@t` tolerates a one-tick shortfall from nominal durations; codec policy is chosen across adaptation sets; `@endNumber` uses saturating arithmetic; zero-size `sidx` references are skipped; replan marks forward jumps; early-segment bookkeeping is released on give-up/skip/end-of-tail.
- A live segment answered `425` after its availability window closed is expired (`FailureClass::Expired`, the lane skips ahead) instead of being retried at the early-request cadence forever, when the clock is the one the origin announced through `UTCTiming`. A host or `Date` clock keeps the old behaviour, because a `425` is then the evidence that the clock is ahead (a host clock a minute fast still waits and catches up).
- With `cross_origin_urls` off, an MPD `<Location>` and the redirect `final_url` the host reports (live refresh and static open alike) are no longer followed or adopted when they leave the MPD's origin (scheme, host, port); a hostile MPD could otherwise steer every refresh to `http://169.254.169.254/...`. A `Location` or `final_url` whose scheme is not `http`/`https` (`file:`, `data:`, `ftp:`) is never used, with the pin on or off. A refused value falls back to the original MPD URL.
- Init, index and media URLs with a scheme other than `http`/`https` are dropped when the Representation is built: `file:` and the like as `DropCause::UnusableUrl`, `data:` as `DropCause::Unsupported(Unsupported::DataUrl)`.
- With `cross_origin_urls` off, BaseURL alternates on a foreign origin are removed from the candidate list, so a pinned client is not made fatal (`UnsupportedAddressing { reason: "cross_origin" }`) by failing over onto one; a foreign alternate ranked first no longer hides a same-origin one.
