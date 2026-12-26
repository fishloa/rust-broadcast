# hls-runtime

[![crates.io](https://img.shields.io/crates/v/hls-runtime.svg)](https://crates.io/crates/hls-runtime)
[![docs.rs](https://img.shields.io/docsrs/hls-runtime)](https://docs.rs/hls-runtime)

Sans-IO Low-Latency HLS (RFC 8216bis) client and origin engines in one crate: a driveable playback client, and an origin behind the optional `server` feature that renders playlists and resolves blocking-reload requests straight from a `media_plane::Trunk`. The client does no I/O at all: the crate that drives it performs the GETs the engine asks for.

The [crate-root guide](https://docs.rs/hls-runtime) has the quickstart, the `How do I...` task index with an example for each task, the module map and the feature flags.

Formerly published as `ll-hls-runtime` (last release 0.3.1 under that name); search for either name.

```toml
[dependencies]
hls-runtime = "0.18"
```

## What it does / what it does not

**Does (client):** `client::HlsClient` is a caller-driven state machine. It tells you what to fetch (`Action::FetchPlaylist`, `FetchResource`, `FetchKey`, `Wait`), you do the IO, you feed the bytes back, and decoded `Output`s (one `Init`, then ordered `Samples`, plus `Discontinuity` and `EndOfStream`) come out. It schedules Blocking Playlist Reloads (`_HLS_msn`/`_HLS_part`), requests and merges Playlist Delta Updates (`EXT-X-SKIP`), prefetches the `EXT-X-PRELOAD-HINT` part, honours `BYTERANGE` parts, avoids re-fetching a segment whose parts it already has, demuxes fMP4/CMAF with one streaming `transmux::mp4_demux::Mp4Demux` per init segment, and also plays classic MPEG-TS-segment HLS (HLS v3, no `EXT-X-MAP`) through `transmux::StreamingTsDemux`.

**Does (origin, feature `server`):** `server::HlsOrigin` implements `media_plane::egress::ServedEgress`. It owns one segment cursor, renders media and master playlists (LL-HLS parts, preload hint, `EXT-X-DATERANGE` from the trunk's SCTE-35 events, discontinuity sequence), names resources per origin instance so a name maps to one set of bytes for ever, and resolves blocking-reload and part-availability decisions as a synchronous poll returning `Ready`, `Await`, `BadRequest` or `NotFound`.

**Does not:** open sockets or read a clock in the core (an async adapter such as `multimux` turns an `Await` into a bounded wait), define its own playlist model (that is `broadcast-hls`), choose a rendition from a multivariant playlist (the client follows one media playlist URL), or write playlist syntax itself. The origin advertises `CAN-SKIP-UNTIL` and answers `_HLS_skip` with an `EXT-X-SKIP` delta update, and emits `EXT-X-RENDITION-REPORT` for its rendition siblings.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| IETF `draft-pantos-hls-rfc8216bis` -22 (1 May 2026), section 6.2.5.2 and the Low-Latency parts | Client: blocking playlist reload, Partial Segments, preload hint, delta updates (proved by `audit_1485::consecutive_delta_reloads_keep_numbering_and_the_aes_iv_after_the_window_slides`), discontinuities | client | no switching by itself: one variant is chosen at the start, then the caller calls `select_variant`; audio and subtitle renditions are listed, not loaded; variables (`EXT-X-DEFINE`) are a typed error; a segment marked `EXT-X-GAP` is still requested; `EXT-X-VERSION` is not checked; the wait after a changed playlist can be shorter than its last segment |
| IETF `draft-pantos-hls-rfc8216bis` -22 | Origin: media and multivariant playlists, blocking reload, part availability, delta updates (`CAN-SKIP-UNTIL`, `_HLS_skip`; proved by `hls_skip_delta::skip_delta_count_and_media_sequence` and `combined_blocking_and_skip`), `EXT-X-RENDITION-REPORT` (multimux `split_audio` and `origin_iframe` route tests), `EXT-X-DATERANGE` from the trunk's SCTE-35 events | server | `EXT-X-ENDLIST` and `EXT-X-PLAYLIST-TYPE` (live only); encryption; a date range is dropped with the segment its cue came in, even if the range goes on; `_HLS_skip=v2` lists skipped date ranges as removed; `GAP` on parts; session data, session keys and content steering |
| IETF RFC 8216 | Client: classic TS-segment HLS playback (HLS v3 form), AES-128 segments with the `identity` key format | client | `SAMPLE-AES`, `SAMPLE-AES-CTR`, `AES-256-GCM`, encrypted I-frame playlists and encrypted partial segments (each a typed `UnsupportedEncryption` error) |
| IETF `draft-pantos-hls-rfc8216bis` -22, section 4.4.5.1.1 | Origin: SCTE-35 cues rendered as `EXT-X-DATERANGE` through `timed-metadata` | server | cues before the time anchor is set or in the open segment are not listed yet; date ranges that are not SCTE-35 |
| RFC 3986, RFC 3339 | Relative URL joins (`url`) and program-date-time (`jiff`), not hand-rolled | convert | none known (not compared with the text) |

fMP4/CMAF segments are read and served as `transmux` writes them: accepted by Apple's `mediastreamvalidator` and read back by GPAC, Bento4 and FFmpeg. No clause of ISO/IEC 23000-19 is claimed (the text is not held beyond previews).

## Features

| Feature | Default | Description |
|---|---|---|
| `std` | yes | Links `bytes`, `url/std` and `jiff/std`; does **not** enable `server`. Without it the client core is `#![no_std]` + `alloc`. |
| `server` | no | The origin engine and the `media_plane::Trunk` it serves from; implies `std`. Both examples require it. |
| `serde` | no | `Serialize` on the public action, output and id types. |

## Quick start

Drive the client over real ffmpeg fMP4 HLS output, with the playlist text and the segment files handed over by hand (no HTTP):

```rust
use hls_runtime::client::{Action, HlsClient, Output};
use url::Url;

let playlist = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n\
    #EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MAP:URI=\"init.mp4\"\n\
    #EXTINF:1.000000,\nindex0.m4s\n#EXTINF:1.000000,\nindex1.m4s\n#EXTINF:1.000000,\nindex2.m4s\n\
    #EXT-X-ENDLIST\n";

// The caller's bounds for classic-TS segments: 4 MiB of probe
// backlog per PID, 64 MiB across PIDs, 4 MiB for PIDs no PMT has claimed.
let ts_limits = transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_probe_backlog_bytes(4 << 20)
    .with_max_probe_backlog_total_bytes(64 << 20)
    .with_max_unattributed_bytes(4 << 20)
    .with_max_degraded_events(1 << 20)
    .with_max_programs(512)
    .with_max_es_pids(2048)
    .with_max_pes_total_bytes(64 << 20)
    .with_damaged_units(transmux::UnitLossPolicy::DeliverFlagged);
let mut client = HlsClient::new(hls_runtime::client::HlsClientConfig::new(Url::parse("http://origin/live/index.m3u8").unwrap(), ts_limits, broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Server)
        .with_max_playlist_bytes(4 << 20)
        .with_max_segments(1_000_000)
        .with_max_segment_bytes(64 << 20), hls_runtime::client::ClientBounds::for_profile(broadcast_core::Profile::Server)
        .with_max_pending_keyed_bytes(1 << 20)
        .with_max_pending_demux_bytes(1 << 20)
        .with_max_pending_errors(16)
        .with_max_init_slots(8)
        .with_max_init_bytes(1 << 20)
        .with_max_reported_diagnostics(64)
        .with_max_reload_wait(core::time::Duration::from_secs(10))
        .with_reload_divisor(core::num::NonZeroU32::MIN.saturating_add(1))
        .with_demux_feed_bytes(core::num::NonZeroUsize::MIN.saturating_add(65_535))
        .with_max_outstanding_resource_fetches(core::num::NonZeroUsize::MIN.saturating_add(31))
        .with_max_segment_failures(8)
        .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(core::num::NonZeroU32::new(8).unwrap())), isobmff::Limits::for_profile(broadcast_core::Profile::Server)
            .with_max_depth(16)
            .with_max_moov_bytes(1 << 20)
            .with_max_samples_per_track(1 << 20)
            .with_max_sample_bytes(1 << 20)
            .with_max_fragment_bytes(1 << 20)
            .with_max_metadata_item_bytes(1 << 20)
            .with_max_items(1 << 12)
            .with_max_properties(1 << 12)
            .with_max_references(1 << 12)
            .with_max_fragment_samples(1 << 20)
            .with_max_item_ranges(1 << 12)
            .with_max_zero_width_trun_samples(1 << 16)
            .with_max_remembered_indexes(16)
            .with_max_carried_box_bytes(0)
            .with_max_resync_scan_bytes(1 << 20)
            .with_max_mdat_ranges_per_fragment(1 << 10)
            .with_max_top_level_boxes(1 << 16)));
// The first action is always a plain playlist GET.
assert!(matches!(client.poll(), Some(Action::FetchPlaylist(_))));
client.on_playlist(playlist.as_bytes()).unwrap();

let (mut init, mut samples) = (0, 0);
loop {
    while let Some(action) = client.poll() {
        if let Action::FetchResource { id, url, .. } = action {
            let file = url.path_segments().and_then(|s| s.last()).unwrap();
            // One response body: a small CMAF segment, read under an explicit ceiling.
            let path = format!("../fixtures/hls/cmaf-fmp4/{file}");
            let bytes = broadcast_common::bounded::read_file_bounded(
                std::path::Path::new(&path),
                broadcast_common::bounded::Limit::new("CMAF segment file", 4 << 20),
            )
            .unwrap();
            client.on_resource(id, &bytes).unwrap();
        }
    }
    let mut progressed = false;
    while let Some(out) = client.next_output() {
        progressed = true;
        match out {
            Output::Init(_) => init += 1,
            Output::Samples { samples: s, .. } => samples += s.len(),
            _ => {}
        }
    }
    if !progressed {
        break;
    }
}
assert_eq!(init, 1, "exactly one init precedes the samples");
assert!(samples > 0, "real H.264 and AAC access units came out");
```

For the origin, `examples/origin_playlist.rs` builds a `Trunk`, publishes parts and segments, and renders a playlist through `HlsOrigin::resolve`; `examples/client_stepping.rs` steps the client against that origin's output. Run them with `cargo run -p hls-runtime --features server --example <name>`. `hls-runtime/tests/it/origin_loop.rs` drives the client against a real `transmux::ll_hls::LlHlsSegmenter` in process.

## What is implemented

- **`client`:** `HlsClient` (`new`, `poll`, `on_playlist`, `on_playlist_at`, `on_resource`, `on_failure`, `on_abandoned`, `on_key`, `on_key_failure`, `skip_resource`, `skip_resource_due_to`, `queued_output_bytes`, `output_backlogged`, `awaits`, `errors_dropped`, `next_output`, `next_deadline`), `Action`, `Output`, `ResourceId`, `KeyId`, `SkipReason`, `FailureVerdict`, error type, relative URL resolution.
- **AES-128 segments (RFC 8216 §4.3.2.4, §5):** `METHOD=AES-128` with the `identity` `KEYFORMAT` is decrypted before demuxing. The key is requested once per distinct URI (`Action::FetchKey`, answered with `on_key`, which requires exactly 16 octets), segments wait for it, and the IV is the `IV` attribute or the Media Sequence Number as a 16-octet big-endian number. A bad key, padding or length is `Error::DecryptFailed`. An `EXT-X-MAP` under an AES-128 key is decrypted too. `SAMPLE-AES`, `AES-256-GCM`, `EXT-X-I-FRAMES-ONLY` with encryption and encrypted partial segments are `Error::UnsupportedEncryption`, never passed through as plaintext.
- **`server`** (feature `server`): `HlsOrigin` and its builder (`target_duration_secs`, `window_segments`, `low_latency`), `HlsRequest`, `BlockingQuery`, `HlsBody`, `ClosedSegment`, `master_playlist` (measured peak `BANDWIDTH`, the init segment's `CODECS`, audio rendition groups via `audio_renditions`/`closed_captions_none`, split-audio groups via `audio_sibling_origins` (per-group `CODECS`, video+audio `BANDWIDTH`, PMT-derived `LANGUAGE`/`NAME`/`CHARACTERISTICS`), typed `HlsMasterError`), `master_playlist_m3u8` (context-free renderer), `set_init`, `set_track_specs` (TS origins), `DEFAULT_TRACK_ID`.
- **Typed identifiers:** `media_plane::ids::{SegmentSeq, Generation}` type the segment number and the init-segment generation, `broadcast_hls::PartIndex` the part index, and tracks are `broadcast_core::ids::TrackId`, so a swapped segment, part or generation argument is a compile error. Wire names (`seg-1-5-7.m4s`, `init-1-5-2.mp4`) are unchanged.
- **Cache policy:** each resolved resource carries a `media_plane::egress::CachePolicy` (`Immutable` for instance-named parts, segments and generation-named inits; `NoCache` for the bare current init and playlists).
- **Poison-tolerant locks** in the origin, and bounded behaviour on abusive requests (`hls-runtime/tests/it/origin_hardening.rs`).
- **HDR and subtitle signalling:** multivariant `SUPPLEMENTAL-CODECS` and `VIDEO-RANGE` for HDR10, HLG, Dolby Vision (profiles 5, 8.1, 8.4) and HDR10+ (`/cdm4`); `Container::WebVtt` renditions served as `.vtt` segments, with Partial Segments on a low-latency origin; `HlsOrigin::set_part_target` (a `Duration`) for renditions whose frame grid does not divide the part target.
- **Caption signalling:** `HlsOrigin::set_declared_closed_caption_languages` and `HlsOrigin::set_detected_closed_captions` render `CLOSED-CAPTIONS` (or `CLOSED-CAPTIONS=NONE`) on every variant from the ATSC `caption_service_descriptor` (issue #1428).
- **Blocking reloads:** `HlsOrigin::published_target_duration()` exposes the frozen `EXT-X-TARGETDURATION` so an adapter can bound a blocking reload by three target durations (issue #1651).
- **Variant selection:** the host calls `broadcast_net::abr::choose_variant(&[Variant], &Policy)` itself; this crate no longer re-exports it (issue #1460). The limits are the caller's.
- **Cold playlists and discontinuity sequence:** `HlsOriginConfig::with_hold_cold_playlist(bool)` (default `HOLD_COLD_PLAYLIST_DEFAULT = true`) holds a Media Playlist request made before the first segment closes until it does (false restores the immediate answer); `HlsOriginConfig::with_discontinuity_sequence(u64)` and `HlsOrigin::discontinuity_sequence_after()` let an origin that replaces another continue its `EXT-X-DISCONTINUITY-SEQUENCE`.

## Design notes

Sans-IO (no clock read, no socket, in the core), `#![forbid(unsafe_code)]`, `no_std` + `alloc` client, one wire model (playlists are `broadcast_hls::MediaPlaylist`, not re-described), the `Trunk` is the single copy of the data (the old push-fed `MediaStore` was deleted), `#[non_exhaustive]` on `Action`, `Output` and errors, golden client transcripts and a no-hand-roll guard. Known gap: a discontinuity revealed only when a still-open segment closes is signalled late, because `OpenSegment` carries no discontinuity flag in the wire model.

## Damage reports

A pull never loses content silently. Every skip reaches the caller as
`client::Output::Damage(broadcast_core::damage::Damage)`, in wire order with the
samples around it, and `HlsClientConfig::damage_policy` decides whether a report
also stops the pull (`client::Error::Damage`).

Reported: everything the MP4/TS reader inside a segment degraded (one report per
kind per resource), a playlist diagnostic the parser recorded (a dangling
segment tag is `Degraded` — it drops a segment; a bad `PROGRAM-DATE-TIME` or a
`DATERANGE` without `START-DATE` is informational), a delta update that could
not be merged (the client falls back to a full reload), a reload that jumped
over media sequence numbers, a segment whose demuxed media disagrees with its
`EXTINF` beyond the caller's `segment_duration_tolerance` (`None` never
compares), and a segment or part the caller gives up on
(`HlsClient::skip_resource_due_to`, with the 404/410/timeout reason).

Only a playlist that cannot be read at all (not UTF-8, unparsable, over the
caller's size limit, an unresolvable URI template), an unsupported encryption
scheme covering every segment, or a policy refusal is an error.

## Related crates

Depends on `broadcast-hls` (playlist syntax), `transmux` (demux), `broadcast-core` (`TrackId`), `media-plane` (`Trunk`, `ServedEgress`) and `timed-metadata` (`EXT-X-DATERANGE`). `multimux` is the reference adapter: it serves every LL-HLS route through one `HlsOrigin` per program over axum and tokio, and drives the client engine as its HLS-pull input.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
