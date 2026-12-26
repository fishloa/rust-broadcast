use crate::client::engine::*;
use alloc::format;
use alloc::vec;
use transmux::sample_aes::aes128_encrypt_segment;

const MAX_PENDING_KEYED_BYTES: usize = 64 * 1024 * 1024;
const MAX_PENDING_DEMUX_BYTES: usize = 64 * 1024 * 1024;
const MAX_PENDING_ERRORS: usize = 256;
const MAX_INIT_SLOTS: usize = 64;
const MAX_RELOAD_WAIT_MS: u64 = 60_000;

fn tests_bounds() -> ClientBounds {
    ClientBounds {
        max_pending_keyed_bytes: MAX_PENDING_KEYED_BYTES,
        max_pending_demux_bytes: MAX_PENDING_DEMUX_BYTES,
        max_pending_errors: MAX_PENDING_ERRORS,
        max_init_slots: MAX_INIT_SLOTS,
        max_init_bytes: MAX_PENDING_KEYED_BYTES,
        max_reported_diagnostics: 4096,
        max_reload_wait: Duration::from_millis(MAX_RELOAD_WAIT_MS),
        max_copy_lag: Duration::from_secs(120),
        max_remembered_segments: 256,
        max_older_list_targets: 2,
        max_delta_refusals: 2,
        reload_divisor: core::num::NonZeroU32::MIN.saturating_add(1),
        demux_feed_bytes: NonZeroUsize::MIN.saturating_add(64 * 1024 - 1),
        max_outstanding_resource_fetches: NonZeroUsize::MAX,
        max_segment_failures: u32::MAX,
        max_playlist_failures: RetryLimit::Forever,
        max_queued_output_bytes: NonZeroUsize::MAX,
    }
}

fn config(url: &str) -> HlsClientConfig {
    HlsClientConfig::new(
        Url::parse(url).expect("test URL"),
        test_harness::collect::ts_limits(),
        test_harness::limits::hls(),
        tests_bounds(),
        test_harness::isobmff_limits(),
    )
    .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX)
}

// Audit 20 finding 52 (#2863): the reload cadence is derived from the
// untrusted EXT-X-TARGETDURATION, so `MAX_RELOAD_WAIT_MS` clamps it.
#[test]
fn reload_wait_is_clamped_for_a_hostile_target_duration() {
    assert_eq!(
        reload_wait(u32::MAX, &tests_bounds()),
        Duration::from_millis(MAX_RELOAD_WAIT_MS)
    );
    assert_eq!(
        reload_wait(4, &tests_bounds()),
        Duration::from_millis(2_000)
    );
    assert_eq!(reload_wait(0, &tests_bounds()), Duration::from_millis(500));
}

const EMPTY_FRAGMENT: &[u8] = &[
    0, 0, 0, 8, b'm', b'o', b'o', b'f', 0, 0, 0, 8, b'm', b'd', b'a', b't',
];

#[test]
fn decrypt_segment_strips_pkcs7_padding_to_the_exact_plaintext() {
    let key = [0x5Au8; KEY_LEN];
    let iv = [0xC3u8; BLOCK_LEN];
    let id = ResourceId::Segment {
        msn: broadcast_hls::MediaSequence::new(9),
    };
    let crypto = SegmentCrypto {
        key_id: KeyId(0),
        iv,
    };
    for len in [1usize, 15, 16, 17, 37, 188] {
        let plain: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        let cipher = aes128_encrypt_segment(&key, &iv, &plain);
        assert_eq!(decrypt_segment(id, crypto, &key, &cipher).unwrap(), plain);
    }
}

#[test]
fn media_sequence_iv_is_big_endian_left_padded() {
    let iv = media_sequence_iv(broadcast_hls::MediaSequence::new(0x0102_0304_0506_0708));
    assert_eq!(iv[..8], [0u8; 8]);
    assert_eq!(iv[8..], [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(
        media_sequence_iv(broadcast_hls::MediaSequence::new(0))[..],
        [0u8; 16]
    );
    assert_eq!(
        media_sequence_iv(broadcast_hls::MediaSequence::new(0x1FF))[14..],
        [1, 0xFF]
    );
}

// Regression: `on_resource` documents (see `Error::UnrequestedResource`)
// that it rejects a `ResourceId` the client never requested, but
// previously never actually checked — any bytes for any id (a
// caller/driver bug, or a stale/duplicate delivery) were silently
// accepted. Must FAIL if that check is ever removed.
#[test]
fn on_resource_rejects_a_never_requested_id() {
    let mut client = HlsClient::new(config("http://example.com/playlist.m3u8"));
    let id = ResourceId::Segment {
        msn: broadcast_hls::MediaSequence::new(0),
    };

    let err = client
        .on_resource(id, b"some bytes")
        .expect_err("an id the client never requested must be rejected");
    assert!(
        matches!(err, Error::UnrequestedResource { id: got } if got == id),
        "wrong error variant: {err:?}"
    );

    // Init is checked too (tracked via `init_uri` rather than
    // `requested`, since it's never inserted into that set).
    let err = client
        .on_resource(ResourceId::Init, b"init bytes")
        .expect_err("an unrequested Init must be rejected");
    assert!(
        matches!(
            err,
            Error::UnrequestedResource {
                id: ResourceId::Init
            }
        ),
        "wrong error variant: {err:?}"
    );
}

// The flip side of the regression above: a `ResourceId` the client
// actually asked for (via its own internal `request_resource`
// bookkeeping, mirroring what a real `poll()`-driven fetch populates)
// must still be accepted, not spuriously rejected.
#[test]
fn on_resource_accepts_a_previously_requested_id() {
    let mut client = HlsClient::new(config("http://example.com/playlist.m3u8"));
    let id = ResourceId::Segment {
        msn: broadcast_hls::MediaSequence::new(0),
    };
    client.request_resource(
        id,
        Url::parse("http://example.com/seg0.m4s").expect("URL"),
        None,
    );

    // No init segment cached yet, so this is buffered rather than
    // demuxed — the point here is only that it is *not* rejected as
    // unrequested.
    let result = client.on_resource(id, EMPTY_FRAGMENT);
    assert!(
        result.is_ok(),
        "a requested id must be accepted: {result:?}"
    );
    assert!(
        client.pending_demux.iter().any(|(bid, _)| *bid == id),
        "expected the resource to be buffered pending the init segment"
    );
}

// Issue #760: classic MPEG-TS-segment HLS routing. `is_ts_segment` must
// say yes to a genuine TS resource (sync byte, no map ever seen)...
#[test]
fn is_ts_segment_true_when_no_map_seen_and_sync_byte_present() {
    let client = HlsClient::new(config("http://example.com/playlist.m3u8"));
    assert!(client.is_ts_segment(&[TS_SYNC_BYTE, 0x40, 0x11, 0x00]));
}

// ...but say no to an ISOBMFF (fMP4/CMAF) resource even when no map has
// been seen yet — the content itself is never TS, so it must fall
// through to the ordinary init-buffering path rather than being
// misrouted into `TsDemux` (which would reject it as malformed TS).
#[test]
fn is_ts_segment_false_for_an_isobmff_resource_with_no_map_seen() {
    let client = HlsClient::new(config("http://example.com/playlist.m3u8"));
    let ftyp_box = b"\x00\x00\x00\x18ftypiso5\x00\x00\x02\x00iso5iso6mp41";
    assert!(!client.is_ts_segment(ftyp_box));
}

// The playlist signal takes precedence over content-sniffing: once this
// playlist is known to advertise an `EXT-X-MAP` (an init fetch has been
// requested/cached), even a resource whose first byte happens to be
// `0x47` must NOT be misrouted through `TsDemux` -- it is that
// playlist's own fMP4/CMAF init + part/segment concatenation the
// fetched bytes belong with.
#[test]
fn is_ts_segment_false_once_a_map_has_been_requested() {
    let mut client = HlsClient::new(config("http://example.com/playlist.m3u8"));
    client
        .ensure_init_requested(&MapTag {
            uri: "init.mp4".to_string(),
            byte_range: None,
            extra_attrs: Vec::new(),
        })
        .expect("ensure_init_requested succeeds");
    assert!(!client.is_ts_segment(&[TS_SYNC_BYTE, 0x40, 0x11, 0x00]));
}

// Biting test for the u64-overflow defect: a remote origin's
// `#EXT-X-BYTERANGE` (or preload-hint byte range) is untrusted text —
// `broadcast_hls::MediaPlaylist::parse` places no upper bound on either
// the offset or the length (confirmed: bare `str::parse::<u64>()`). A
// playlist advertising `BYTERANGE:18446744073709551615@1` must be
// rejected with `Error::ByteRangeOverflow`, not panic (debug) or
// silently wrap `offset + length` into a bogus cursor (release).
//
// MUTATION VERIFIED: reverting `resolve_byte_range`'s
// `offset.checked_add(br.length).ok_or_else(...)` back to the original
// `offset + br.length` makes this test fail — the debug build panics
// with "attempt to add with overflow" before `expect_err` ever runs
// (confirmed by running it), rather than the release build's silent
// wraparound the issue actually reports. Recompiled and re-ran to
// observe that exact panic, then restored the checked_add.
#[test]
fn resolve_byte_range_rejects_an_offset_plus_length_that_overflows_u64() {
    let mut client = HlsClient::new(config("http://example.com/playlist.m3u8"));
    let br = Some(SubRange {
        length: u64::MAX,
        offset: Some(1),
    });
    let err = client
        .resolve_byte_range("http://example.com/seg0.m4s", &br)
        .expect_err("offset 1 + length u64::MAX must overflow and be rejected");
    assert!(
        matches!(
            err,
            Error::ByteRangeOverflow {
                offset: 1,
                length: u64::MAX,
                ..
            }
        ),
        "wrong error variant/fields: {err:?}"
    );
}

#[test]
fn a_zero_length_sub_range_resolves_to_no_range_and_advances_no_cursor() {
    let mut client = HlsClient::new(config("http://example.com/playlist.m3u8"));
    let url = "http://example.com/seg0.m4s";
    let zero = Some(SubRange {
        length: 0,
        offset: Some(40),
    });
    assert_eq!(
        client.resolve_byte_range(url, &zero).expect("resolves"),
        None
    );
    let continued = Some(SubRange {
        length: 10,
        offset: None,
    });
    let range = client
        .resolve_byte_range(url, &continued)
        .expect("resolves")
        .expect("a range");
    assert_eq!((range.offset(), range.len()), (40, 10));
}

// Same defect, the other trigger named in the issue: repeated
// omitted-offset ranges on the *same* resource URL accumulate via
// `byte_range_cursor` (RFC 8216bis §4.4.4.9's "omitted offset continues
// the previous sub-range" rule) — a long-lived pull can walk that
// cursor arbitrarily close to `u64::MAX` before a single request's
// `offset + length` itself overflows.
#[test]
fn resolve_byte_range_rejects_a_cursor_accumulation_that_overflows_u64() {
    let mut client = HlsClient::new(config("http://example.com/playlist.m3u8"));
    let url = "http://example.com/seg0.m4s";
    // Seed the cursor near the top of the u64 range with an explicit
    // offset, then the next omitted-offset range pushes it over.
    let seed = Some(SubRange {
        length: u64::MAX - 10,
        offset: Some(5),
    });
    let span = client
        .resolve_byte_range(url, &seed)
        .expect("seed range does not itself overflow")
        .expect("Some for a Some(SubRange)");
    assert_eq!((span.offset(), span.len()), (5, u64::MAX - 10));

    let next = Some(SubRange {
        length: 100,
        offset: None, // continues the cursor left at 5 + (u64::MAX - 10)
    });
    let err = client
        .resolve_byte_range(url, &next)
        .expect_err("cursor + next length must overflow and be rejected");
    assert!(
        matches!(err, Error::ByteRangeOverflow { length: 100, .. }),
        "wrong error variant/fields: {err:?}"
    );
}

// Biting test for the `merge_delta` defect: an `#EXT-X-SKIP` delta's
// `SKIPPED-SEGMENTS` is untrusted `u64` text with no upper bound
// enforced by `broadcast_hls::MediaPlaylist::parse`. A malicious/corrupt
// origin claiming a `SKIPPED-SEGMENTS` value that overflows
// `prefix_start + skipped_segments` (here: `prefix_start == 10` from a
// 10-segment `media_sequence` advance, plus `skipped_segments ==
// u64::MAX - 5`) must fall through to the existing "can't merge, return
// the delta as-is" fallback, not panic. `prefix_start` is deliberately
// nonzero: `0 + u64::MAX` does not overflow, so a `prefix_start == 0`
// case would pass even with the guard removed, for the wrong reason
// (the subsequent `.get()` bounds check catching it) rather than the
// one this test targets (the addition itself).
//
// MUTATION VERIFIED: reverting the guard back to the original
// `prefix_start + skip.skipped_segments as usize` makes this test fail:
// the debug build panics with "attempt to add with overflow" inside
// `merge_delta` before the `let merged = ...` assertions ever run
// (confirmed by running it), rather than returning the delta unmerged.
// Recompiled and re-ran to observe that exact panic, then restored the
// checked/try_from guard.
#[test]
fn merge_delta_does_not_panic_on_an_overflowing_skipped_segments() {
    let mut client = HlsClient::new(config("http://example.com/playlist.m3u8"));
    let prev = MediaPlaylist {
        msn: broadcast_hls::MediaSequence::new(0),
        segments: vec![MediaSegment::default(); 2],
        ..Default::default()
    };
    // `last_full_playlist` is set directly (private field, same module)
    // rather than driven through a full `on_playlist` round-trip — the
    // point under test is purely `merge_delta`'s own arithmetic guard.
    client.last_full_playlist = Some(prev);

    let delta = MediaPlaylist {
        msn: broadcast_hls::MediaSequence::new(10), // prefix_start == 10 - 0 == 10
        skip: Some(broadcast_hls::SkipInfo::new(u64::MAX - 5)),
        segments: Vec::new(),
        ..Default::default()
    };

    let merged = client.merge_delta(delta.clone());
    assert_eq!(
        merged, delta,
        "an unmergeable skip count must fall back to the delta as-is, not panic"
    );
}

fn byte_range_playlist(first_msn: u64, file: &str) -> String {
    // Two sub-ranges of one resource; the second omits its offset
    // (RFC 8216 §4.3.2.2), so the per-URL cursor matters.
    format!(
        "#EXTM3U\n#EXT-X-VERSION:4\n#EXT-X-TARGETDURATION:2\n\
             #EXT-X-MEDIA-SEQUENCE:{first_msn}\n\
             #EXTINF:2.0,\n#EXT-X-BYTERANGE:100@0\n{file}\n\
             #EXTINF:2.0,\n#EXT-X-BYTERANGE:50\n{file}\n"
    )
}

// r09-W12: every set keyed by MSN (and the per-URL byte-range cursor)
// must shrink back to what the current window references, not grow for
// the life of the pull. Expected contents are literals.
#[test]
fn state_is_pruned_to_the_current_window() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client
        .on_playlist(byte_range_playlist(0, "a.ts").as_bytes())
        .unwrap();
    assert_eq!(
        client.byte_range_cursor.iter().collect::<Vec<_>>(),
        vec![(&"http://example.com/a.ts".to_string(), &150u64)]
    );
    // Deliver msn 0 (buffered: no init), leave msn 1 in flight.
    client
        .on_resource(
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(0),
            },
            EMPTY_FRAGMENT,
        )
        .unwrap();

    client
        .on_playlist(byte_range_playlist(1000, "b.ts").as_bytes())
        .unwrap();

    let requested: Vec<ResourceId> = client.requested.iter().copied().collect();
    assert_eq!(
        requested,
        vec![
            // in flight when the window moved: kept
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(1),
            },
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(1000),
            },
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(1001),
            },
        ]
    );
    assert!(client.fulfilled.is_empty(), "{:?}", client.fulfilled);
    assert_eq!(
        client.byte_range_cursor.iter().collect::<Vec<_>>(),
        vec![(&"http://example.com/b.ts".to_string(), &150u64)],
        "the cursor of the unreferenced a.ts must be dropped"
    );
}

// r09-W12/W13 on a discontinuity-bearing window: MSN-keyed discontinuity
// bookkeeping below the window is dropped too.
#[test]
fn discontinuity_bookkeeping_below_the_window_is_dropped() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let pl = |first: u64| {
        format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n\
                 #EXT-X-MEDIA-SEQUENCE:{first}\n#EXT-X-DISCONTINUITY\n#EXTINF:2.0,\ns.ts\n"
        )
    };
    client.on_playlist(pl(5).as_bytes()).unwrap();
    client
        .on_resource(
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(5),
            },
            EMPTY_FRAGMENT,
        )
        .unwrap();
    assert_eq!(
        client
            .discontinuous_msns
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![broadcast_hls::MediaSequence::new(5)]
    );
    client.on_playlist(pl(9).as_bytes()).unwrap();
    assert_eq!(
        client
            .discontinuous_msns
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![broadcast_hls::MediaSequence::new(9)]
    );
    assert!(client.discontinuity_emitted.is_empty());
    assert!(client.delivered_segments.is_empty());
}

fn keyed_playlist(first_msn: u64, count: u64, key_uri: &str) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:5\n#EXT-X-TARGETDURATION:2\n\
             #EXT-X-MEDIA-SEQUENCE:{first_msn}\n\
             #EXT-X-KEY:METHOD=AES-128,URI=\"{key_uri}\"\n"
    );
    for msn in first_msn..first_msn + count {
        text.push_str(&format!("#EXTINF:2.0,\nseg{msn}.ts\n"));
    }
    text
}

fn pending_keyed_bytes(client: &HlsClient) -> usize {
    client.pending_keyed.iter().map(|(_, b)| b.len()).sum()
}

fn pending_demux_bytes(client: &HlsClient) -> usize {
    client.pending_demux.iter().map(|(_, b)| b.len()).sum()
}

fn map_playlist(first_msn: u64, count: u64) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n\
             #EXT-X-MEDIA-SEQUENCE:{first_msn}\n\
             #EXT-X-MAP:URI=\"init.mp4\"\n"
    );
    for msn in first_msn..first_msn + count {
        text.push_str(&format!("#EXTINF:2.0,\nseg{msn}.m4s\n"));
    }
    text
}

fn vod_playlist(count: u64) -> String {
    let mut text = map_playlist(0, count);
    text.push_str("#EXT-X-ENDLIST\n");
    text
}

fn limited_client(slots: usize) -> HlsClient {
    let mut cfg = config("http://example.com/p.m3u8");
    cfg.bounds.max_outstanding_resource_fetches = NonZeroUsize::new(slots).expect("non-zero");
    HlsClient::new(cfg)
}

fn queued_resource_fetches(client: &HlsClient) -> usize {
    client
        .pending_actions
        .iter()
        .filter(|a| matches!(a, Action::FetchResource { id, .. } if *id != ResourceId::Init))
        .count()
}

fn drive_vod(client: &mut HlsClient, count: u64) -> (Vec<ResourceId>, usize) {
    client
        .on_playlist(vod_playlist(count).as_bytes())
        .expect("playlist parses");
    let mut order = Vec::new();
    let mut peak = 0;
    loop {
        peak = peak
            .max(queued_resource_fetches(client))
            .max(client.issued.len());
        let Some(action) = client.poll() else {
            break;
        };
        if let Action::FetchResource { id, .. } = action
            && id != ResourceId::Init
        {
            order.push(id);
            client
                .on_resource(id, EMPTY_FRAGMENT)
                .expect("held pending the init");
        }
    }
    (order, peak)
}

// Audit 24 (#4368): a long VOD playlist is requested a few segments at a
// time, in playlist order, never all at once.
#[test]
fn a_long_playlist_is_requested_within_the_callers_fetch_slots_in_order() {
    const SEGMENTS: u64 = 2_000;
    const SLOTS: usize = 3;
    let mut limited = limited_client(SLOTS);
    let (limited_order, peak) = drive_vod(&mut limited, SEGMENTS);
    assert!(
        peak <= SLOTS,
        "peak outstanding fetches {peak} exceeds {SLOTS}"
    );

    let mut unbounded = HlsClient::new(config("http://example.com/p.m3u8"));
    let (unbounded_order, unbounded_peak) = drive_vod(&mut unbounded, SEGMENTS);
    assert_eq!(unbounded_peak, SEGMENTS as usize);
    assert_eq!(
        limited_order, unbounded_order,
        "order is playlist order either way"
    );
    assert_eq!(limited_order.len(), SEGMENTS as usize);
    assert_eq!(limited.requested.len(), unbounded.requested.len());
    assert!(
        limited.deferred.is_none(),
        "every segment was eventually requested"
    );
}

#[test]
fn a_deferred_playlist_holds_back_per_segment_state() {
    let mut client = limited_client(2);
    client
        .on_playlist(vod_playlist(1_000).as_bytes())
        .expect("playlist parses");
    assert_eq!(client.requested.len(), 2);
    assert_eq!(client.segment_durations.len(), 2);
    assert_eq!(client.resource_requests.len(), 2);
}

#[test]
fn a_failed_fetch_is_retried_without_exceeding_the_slots() {
    let mut client = limited_client(1);
    client
        .on_playlist(vod_playlist(3).as_bytes())
        .expect("playlist parses");
    let first = ResourceId::Segment {
        msn: broadcast_hls::MediaSequence::new(0),
    };
    while let Some(action) = client.poll() {
        if matches!(action, Action::FetchResource { id, .. } if id == first) {
            break;
        }
    }
    client.on_abandoned(Some(first));
    assert_eq!(
        queued_resource_fetches(&client),
        0,
        "a failed fetch keeps its slot until it is retried or skipped"
    );
    assert!(client.retry_resource(first), "the retry is accepted");
    assert_eq!(
        queued_resource_fetches(&client),
        1,
        "the retry is not starved"
    );
    assert!(client.issued.len() <= 1);
    let mut seen = Vec::new();
    while let Some(action) = client.poll() {
        if let Action::FetchResource { id, .. } = action
            && id != ResourceId::Init
        {
            seen.push(id);
            client
                .on_resource(id, EMPTY_FRAGMENT)
                .expect("held pending the init");
        }
        assert!(client.issued.len() <= 1);
    }
    assert!(
        seen.contains(&first),
        "the failed segment was asked for again: {seen:?}"
    );
    assert_eq!(
        seen.len(),
        3,
        "each of the three segments fetched once: {seen:?}"
    );
}

fn media_fragment_of_len(len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    bytes[..EMPTY_FRAGMENT.len()].copy_from_slice(EMPTY_FRAGMENT);
    bytes
}

// Audit 20 finding 3 (#2814): a media segment that arrives before its
// init is buffered, and the queue was never bounded while the init never
// became ready. Past the cap the oldest waiting body is dropped with a
// typed error and the queue stays bounded.
#[test]
fn pending_demux_is_capped_and_drops_the_oldest_with_a_typed_error() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client
        .on_playlist(map_playlist(0, 2).as_bytes())
        .expect("playlist parses");
    let big = media_fragment_of_len(40 * 1024 * 1024);
    client
        .on_resource(
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(0),
            },
            &big,
        )
        .expect("first body is buffered");
    let err = client
        .on_resource(
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(1),
            },
            &big,
        )
        .expect_err("the second 40 MiB body exceeds the 64 MiB cap");
    assert!(
        matches!(err, Error::PendingDemuxOverflow { dropped } if dropped == ResourceId::Segment {
            msn: broadcast_hls::MediaSequence::new(0),
        }),
        "{err:?}"
    );
    assert!(
        pending_demux_bytes(&client) <= MAX_PENDING_DEMUX_BYTES,
        "{} bytes held",
        pending_demux_bytes(&client)
    );
    assert_eq!(client.pending_demux.len(), 1);
}

// ...and a body below the current window can never be played, so prune
// must drop it with the other MSN-keyed records.
#[test]
fn pending_demux_is_pruned_with_the_window() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client
        .on_playlist(map_playlist(0, 2).as_bytes())
        .expect("playlist parses");
    client
        .on_resource(
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(0),
            },
            EMPTY_FRAGMENT,
        )
        .expect("body is buffered pending the init");
    assert_eq!(client.pending_demux.len(), 1);
    client
        .on_playlist(map_playlist(1, 2).as_bytes())
        .expect("playlist parses");
    assert!(
        client.pending_demux.is_empty(),
        "a body below the window must be pruned: {:?}",
        client
            .pending_demux
            .iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_lagging_playlist_copy_does_not_lower_the_high_water_mark() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let fresh = playlist_of(10, vec![seg("a.ts"), seg("b.ts"), seg("c.ts")]);
    client
        .on_playlist(fresh.to_m3u8().unwrap().as_bytes())
        .expect("fresh playlist");
    let stale = playlist_of(
        9,
        vec![seg("old.ts"), seg("a.ts"), seg("b.ts"), seg("c.ts")],
    );
    client
        .on_playlist(stale.to_m3u8().unwrap().as_bytes())
        .expect("stale copy");
    assert_eq!(
        client.last_media_sequence,
        Some(broadcast_hls::MediaSequence::new(10))
    );
}

// Audit 20 finding 18 (#2829): the overflow check must run before any
// state mutation, or one hostile `EXT-X-MEDIA-SEQUENCE` sets the
// high-water mark to ~u64::MAX and drops every key, so the very next
// legitimate playlist looks regressed and the session wedges.
#[test]
fn media_sequence_overflow_is_rejected_before_it_poisons_state() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client
        .on_playlist(keyed_playlist(0, 2, "key.bin").as_bytes())
        .unwrap();
    let high_water = client.last_media_sequence;
    let keys = client.key_urls.len();
    assert_eq!(high_water, Some(broadcast_hls::MediaSequence::new(0)));
    assert_eq!(keys, 1, "the playlist's key must be tracked");

    let hostile = format!(
        "#EXTM3U\n#EXT-X-VERSION:5\n#EXT-X-TARGETDURATION:2\n\
             #EXT-X-MEDIA-SEQUENCE:{}\n\
             #EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n\
             #EXTINF:2.0,\nseg.ts\n",
        u64::MAX
    );
    let err = client
        .on_playlist(hostile.as_bytes())
        .expect_err("u64::MAX + one segment overflows");
    assert!(
        matches!(err, Error::MediaSequenceOverflow { .. }),
        "{err:?}"
    );
    assert_eq!(
        client.last_media_sequence, high_water,
        "a rejected playlist must not move the high-water mark"
    );
    assert_eq!(
        client.key_urls.len(),
        keys,
        "a rejected playlist must not drop key material"
    );
}

// Audit 20 finding 19 (#2830): a URI containing `{$name}` must never be
// fetched literally. The client refuses a playlist that declares
// `EXT-X-DEFINE` variables instead of resolving them.
#[test]
fn playlist_with_ext_x_define_is_refused_not_fetched_literally() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let text = "#EXTM3U\n#EXT-X-VERSION:8\n#EXT-X-TARGETDURATION:2\n\
                    #EXT-X-DEFINE:NAME=\"host\",VALUE=\"cdn.example\"\n\
                    #EXTINF:2.0,\nhttps://{$host}/seg0.m4s\n";
    assert_eq!(
        client
            .on_playlist(text.as_bytes())
            .expect_err("EXT-X-DEFINE is refused"),
        Error::UnsupportedDefine
    );
    for _ in 0..16 {
        match client.poll() {
            Some(Action::FetchResource { id, .. }) => {
                panic!("a refused playlist must not request {id:?}")
            }
            Some(_) => {}
            None => break,
        }
    }

    let mut master_client = HlsClient::new(config("http://example.com/master.m3u8"));
    let master = "#EXTM3U\n\
                      #EXT-X-DEFINE:IMPORT=\"host\"\n\
                      #EXT-X-STREAM-INF:BANDWIDTH=1000\n\
                      https://{$host}/v.m3u8\n";
    assert_eq!(
        master_client
            .on_playlist(master.as_bytes())
            .expect_err("a master EXT-X-DEFINE is refused"),
        Error::UnsupportedDefine
    );
}

// Audit 20 finding 42 (#2853): a reference to a non-web scheme must never
// become a fetch. Before the fix `ftp:` was resolved and requested like
// any other URI.
#[test]
fn non_web_fetch_schemes_are_refused() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let text = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n\
                    #EXT-X-MEDIA-SEQUENCE:0\n\
                    #EXTINF:2.0,\nftp://cdn/seg0.ts\n#EXT-X-ENDLIST\n";
    client
        .on_playlist(text.as_bytes())
        .expect("playlist parses");
    match client.next_error() {
        Some(Error::UnresolvableReference { source, .. }) => {
            assert_eq!(source, broadcast_net::url_ref::Error::ForbiddenScheme)
        }
        other => panic!("expected a scheme refusal, got {other:?}"),
    }
    for _ in 0..16 {
        match client.poll() {
            Some(Action::FetchResource { id, .. }) => {
                panic!("a non-web reference must not be requested: {id:?}")
            }
            Some(_) => {}
            None => break,
        }
    }
}

// ...and an `https` stream must not have a key fetch downgraded into the
// clear.
#[test]
fn an_https_stream_refuses_an_http_key_uri() {
    let mut client = HlsClient::new(config("https://example.com/p.m3u8"));
    let text = "#EXTM3U\n#EXT-X-VERSION:5\n#EXT-X-TARGETDURATION:2\n\
                    #EXT-X-MEDIA-SEQUENCE:0\n\
                    #EXT-X-KEY:METHOD=AES-128,URI=\"http://cdn/key.bin\"\n\
                    #EXTINF:2.0,\nseg0.ts\n#EXT-X-ENDLIST\n";
    match client.on_playlist(text.as_bytes()) {
        Err(Error::UnresolvableReference { source, .. }) => {
            assert_eq!(source, broadcast_net::url_ref::Error::ForbiddenScheme)
        }
        other => panic!("expected an https->http downgrade refusal, got {other:?}"),
    }
    assert!(
        client.key_urls.is_empty(),
        "no key URL may be retained for a downgraded fetch"
    );
}

// Audit 20 finding 41 (#2852): the sans-IO client has no own playlist or
// resource bound, so `HlsClientConfig::limits` is enforced here.
#[test]
fn client_limits_bound_playlist_and_resource_bodies() {
    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg.ts\n\
                    #EXT-X-ENDLIST\n";
    let mut limits = test_harness::limits::hls();
    limits.max_playlist_bytes = 16;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8").with_limits(limits));
    assert!(matches!(
        client.on_playlist(text.as_bytes()),
        Err(Error::PlaylistTooLarge {
            what: "playlist bytes",
            ..
        })
    ));

    let two = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg0.ts\n\
                   #EXTINF:2.0,\nseg1.ts\n#EXT-X-ENDLIST\n";
    let mut limits = test_harness::limits::hls();
    limits.max_segments = 1;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8").with_limits(limits));
    assert!(matches!(
        client.on_playlist(two.as_bytes()),
        Err(Error::PlaylistTooLarge {
            what: "media segments",
            ..
        })
    ));

    let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n";
    let mut limits = test_harness::limits::hls();
    limits.max_playlist_bytes = 16;
    let mut client = HlsClient::new(config("http://example.com/master.m3u8").with_limits(limits));
    assert!(matches!(
        client.on_playlist(master.as_bytes()),
        Err(Error::PlaylistTooLarge { .. })
    ));

    let mut limits = test_harness::limits::hls();
    limits.max_segment_bytes = 4;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8").with_limits(limits));
    client
        .on_playlist(map_playlist(0, 1).as_bytes())
        .expect("playlist parses");
    let err = client
        .on_resource(
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(0),
            },
            EMPTY_FRAGMENT,
        )
        .expect_err("a 16-byte body exceeds the 4-byte cap");
    assert!(
        matches!(err, Error::ResourceTooLarge { id: ResourceId::Segment { msn }, .. } if msn == broadcast_hls::MediaSequence::new(0)),
        "{err:?}"
    );
    assert!(
        client.pending_demux.is_empty(),
        "an over-size body must be refused before it is buffered"
    );
}

// Audit 20 finding 33 (#2844): `pending_errors` is drained by a separate
// API a host can skip, so a playlist naming many bad references must not
// grow the queue without bound. The excess coalesces into one counted
// error.
#[test]
fn pending_errors_are_capped_and_coalesced() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let total = MAX_PENDING_ERRORS + 44;
    let mut text = String::from(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n",
    );
    for i in 0..total {
        text.push_str(&format!("#EXTINF:2.0,\nbad seg{i}.ts\n"));
    }
    text.push_str("#EXT-X-ENDLIST\n");
    client
        .on_playlist(text.as_bytes())
        .expect("an unresolvable-segment playlist still parses");
    assert_eq!(
        client.pending_errors.len(),
        MAX_PENDING_ERRORS,
        "the report queue is capped at MAX_PENDING_ERRORS"
    );

    let mut real = 0usize;
    let mut coalesced = 0usize;
    for _ in 0..MAX_PENDING_ERRORS + 2 {
        match client.next_error() {
            Some(Error::UnresolvableReferences { count }) => coalesced += count,
            Some(Error::UnresolvableReference { .. }) => real += 1,
            Some(other) => panic!("unexpected error: {other:?}"),
            None => break,
        }
    }
    assert_eq!(real, MAX_PENDING_ERRORS - 1);
    assert_eq!(real + coalesced, total);
    assert!(client.next_error().is_none());
}

fn insert_init_slot(client: &mut HlsClient, id: InitId, fetch: InitFetch) {
    client.inits.insert(
        id,
        InitSlot {
            map: MapTag {
                uri: format!("init{id}.mp4"),
                ..Default::default()
            },
            url: Url::parse(&format!("http://example.com/init{id}.mp4")).expect("test URL"),
            byte_range: None,
            encryption: None,
            crypto: None,
            fetch,
            cipher: None,
            bytes: None,
            ts: false,
            skipped_reported: BTreeSet::new(),
            demux: None,
            init_events: SegmentEvents::default(),
            demux_error: None,
            specs: Vec::new(),
            tracks_known: false,
        },
    );
}

#[test]
fn the_reload_cadence_follows_the_callers_divisor_and_ceiling() {
    let bounds = ClientBounds {
        max_reload_wait: Duration::from_secs(3),
        reload_divisor: core::num::NonZeroU32::MIN.saturating_add(3),
        ..tests_bounds()
    };
    assert_eq!(reload_wait(8, &bounds), Duration::from_secs(2));
    assert_eq!(reload_wait(100, &bounds), Duration::from_secs(3));
}

#[test]
fn the_error_queue_coalesces_at_the_callers_size() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client.bounds.max_pending_errors = 3;
    for _ in 0..10 {
        client.push_pending_error(Error::InitUndecodable);
    }
    assert_eq!(client.pending_errors.len(), 3);
    assert!(matches!(
        client.pending_errors.back(),
        Some(Error::FurtherErrors { count: 8 })
    ));
}

#[test]
fn unresolvable_references_coalesce_under_their_own_kind() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client.bounds.max_pending_errors = 3;
    for _ in 0..10 {
        client.push_pending_error(Error::UnresolvableReference {
            uri: "a b".to_string(),
            source: broadcast_net::url_ref::Error::Parse,
        });
    }
    assert!(matches!(
        client.pending_errors.back(),
        Some(Error::UnresolvableReferences { count: 8 })
    ));
}

#[test]
fn a_zero_error_cap_holds_nothing_and_counts_what_it_dropped() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client.bounds.max_pending_errors = 0;
    for _ in 0..4 {
        client.push_pending_error(Error::InitUndecodable);
    }
    assert!(client.pending_errors.is_empty());
    assert_eq!(client.errors_dropped(), 4);
}

#[test]
fn a_segment_that_fails_to_decrypt_leaves_no_draining_msn_behind() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let msn = broadcast_hls::MediaSequence::new(3);
    let id = ResourceId::Segment { msn };
    let key_id = KeyId(0);
    client.segment_crypto.insert(
        msn,
        SegmentCrypto {
            key_id,
            iv: [0; BLOCK_LEN],
        },
    );
    client.key_material.insert(key_id, KeyBytes([7; KEY_LEN]));
    let outcome = client.accept_media_resource(id, &[1, 2, 3]);
    assert!(matches!(outcome, Err(Error::DecryptFailed { .. })));
    assert_eq!(client.draining_msn, None);
}

#[test]
fn reported_diagnostics_never_pass_the_callers_cap_over_many_reloads() {
    const CAP: usize = 8;
    const RELOADS: u32 = 20_000;
    let mut cfg = config("http://example.com/p.m3u8");
    cfg.bounds.max_reported_diagnostics = CAP;
    let mut client = HlsClient::new(cfg);
    let mut peak = 0;
    for id in 0..RELOADS {
        let playlist = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
                 #EXT-X-DATERANGE:ID=\"ad-{id}\",CLASS=\"x\"\n#EXTINF:2.0,\nseg.ts\n"
        );
        client.on_playlist(playlist.as_bytes()).expect("parses");
        while client.next_output().is_some() {}
        while client.poll().is_some() {}
        peak = peak.max(client.reported_diagnostics.len());
    }
    assert!(peak <= CAP, "peak {peak}");
}

// Audit 20 finding 4 (#2815): a failing or never-completing EXT-X-MAP
// fetch leaves a non-Ready slot, and the old retain kept every one of
// them. A slot no segment and no current map refers to must be dropped.
#[test]
fn prune_inits_drops_unreferenced_non_ready_slots() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    for id in 0..10 {
        insert_init_slot(&mut client, id, InitFetch::Failed);
    }
    client.prune_inits();
    assert_eq!(
        client.inits.len(),
        1,
        "only the newest unreferenced slot may survive, not every Failed one"
    );
    assert!(client.inits.contains_key(&9));
}

// ...and a playlist naming more maps than MAX_INIT_SLOTS must not grow
// the slot map past the cap: admission refuses the surplus instead of
// evicting a slot a segment is bound to.
#[test]
fn init_slots_are_capped() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let total = MAX_INIT_SLOTS + 36;
    let mut refused = 0;
    for id in 0..total as u32 {
        let map = MapTag {
            uri: format!("init{id}.mp4"),
            byte_range: None,
            extra_attrs: Vec::new(),
        };
        match client.init_for_map(&broadcast_hls::SharedMap::new(map.clone())) {
            Ok(slot) => {
                client
                    .msn_init
                    .insert(broadcast_hls::MediaSequence::new(u64::from(id)), slot);
            }
            Err(Error::InitSlotsFull { .. }) => refused += 1,
            Err(other) => panic!("{other:?}"),
        }
    }
    assert_eq!(client.inits.len(), MAX_INIT_SLOTS);
    assert_eq!(refused, 36);
    assert!(
        client
            .msn_init
            .values()
            .all(|id| client.inits.contains_key(id)),
        "no segment may stay bound to an evicted slot"
    );
}

#[test]
fn pending_keyed_is_pruned_with_the_window() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client
        .on_playlist(keyed_playlist(0, 1, "key.bin").as_bytes())
        .unwrap();
    client
        .on_resource(
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(0),
            },
            &[0u8; 32],
        )
        .unwrap();
    assert_eq!(client.pending_keyed.len(), 1);
    client
        .on_playlist(keyed_playlist(5, 1, "key.bin").as_bytes())
        .unwrap();
    assert!(
        client.pending_keyed.is_empty(),
        "ciphertext below the window can never be played: {:?}",
        client
            .pending_keyed
            .iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
    );
}

#[test]
fn pending_keyed_is_capped_and_drops_the_oldest_with_a_typed_error() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client
        .on_playlist(keyed_playlist(0, 2, "key.bin").as_bytes())
        .unwrap();
    let big = vec![0u8; 40 * 1024 * 1024];
    client
        .on_resource(
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(0),
            },
            &big,
        )
        .unwrap();
    let err = client
        .on_resource(
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(1),
            },
            &big,
        )
        .expect_err("the second 40 MiB segment exceeds the 64 MiB cap");
    assert!(
        matches!(err, Error::PendingKeyedOverflow { dropped } if dropped == ResourceId::Segment {
            msn: broadcast_hls::MediaSequence::new(0),
        }),
        "{err:?}"
    );
    assert!(
        pending_keyed_bytes(&client) <= MAX_PENDING_KEYED_BYTES,
        "{} bytes buffered",
        pending_keyed_bytes(&client)
    );
    assert_eq!(
        client
            .pending_keyed
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        vec![ResourceId::Segment {
            msn: broadcast_hls::MediaSequence::new(1),
        }]
    );
}

#[test]
fn key_maps_do_not_grow_with_per_reload_tokenised_key_urls() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    for n in 0..8u64 {
        client
            .on_playlist(keyed_playlist(n, 2, &format!("key.bin?t={n}")).as_bytes())
            .unwrap();
    }
    assert!(
        client.key_ids.len() <= 3 && client.key_urls.len() <= 3,
        "{:?} {:?}",
        client.key_ids,
        client.key_urls
    );
}

#[test]
fn next_wait_reports_the_queued_wait_hint_without_consuming_it() {
    use core::time::Duration;
    let mut c = HlsClient::new(config("http://h/p.m3u8"));
    assert_eq!(c.next_wait(), None, "the first queued action is a fetch");
    let _ = c.poll();
    c.on_playlist(
            b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:2.0,\nseg0.ts\n",
        )
        .unwrap();
    while c.next_wait().is_none() {
        c.poll()
            .expect("a Wait must be queued after a non-blocking live playlist");
    }
    assert_eq!(
        c.next_wait(),
        Some(Duration::from_millis(2000)),
        "the last segment's 2 s duration after a changed playlist (RFC 8216bis §6.3.4)"
    );
    assert_eq!(
        c.next_wait(),
        Some(Duration::from_millis(2000)),
        "peeking does not consume"
    );
    // The deadline is ABSOLUTE: re-queries at later `now`s (unrelated
    // wake-ups) return the same instant instead of re-arming the wait.
    let t0 = Instant::ZERO;
    let first = c.next_deadline(t0).expect("a wait is at the front");
    assert_eq!(first, Instant::from_millis(2000));
    for later in [250u64, 600, 999, 5000] {
        assert_eq!(
            c.next_deadline(Instant::from_millis(later)),
            Some(first),
            "re-query at +{later} ms must not slide the deadline"
        );
    }
    // Draining the wait supersedes it: the next wait is anchored afresh.
    assert!(matches!(c.poll(), Some(Action::Wait(wait)) if wait == Duration::from_millis(2000)));
    assert_eq!(c.next_deadline(Instant::from_millis(9_000)), None);
}

/// What the client reads from `EXT-X-PROGRAM-DATE-TIME`: the production parser, in Unix
/// milliseconds.
fn program_date_ms(text: &str) -> Option<i64> {
    broadcast_hls::ProgramDateTime::parse(text)
        .ok()
        .map(|pdt| pdt.timestamp().as_millisecond())
}

/// The spellings the playlist parser accepts beyond strict RFC 3339: a zone-less value is UTC
/// (RFC 8216bis) and surrounding whitespace is ignored.
#[test]
fn program_date_time_accepts_a_zone_less_value_as_utc_and_ignores_whitespace() {
    assert_eq!(
        program_date_ms("2026-10-02T10:00:00"),
        Some(1_790_935_200_000)
    );
    assert_eq!(
        program_date_ms(" 2026-10-02T10:00:00Z "),
        Some(1_790_935_200_000)
    );
    assert_eq!(program_date_ms("not a date"), None);
}

#[test]
fn program_date_time_accepts_the_common_spellings() {
    assert_eq!(
        program_date_ms("2026-10-02 10:00:00Z"),
        Some(1_790_935_200_000),
        "space separator"
    );
    assert_eq!(
        program_date_ms("2026-10-02t10:00:00z"),
        Some(1_790_935_200_000),
        "lower-case t and z"
    );
    assert_eq!(
        program_date_ms("2026-10-02T10:00:00.123456789Z"),
        Some(1_790_935_200_123),
        "extra digits truncated"
    );
    assert_eq!(
        program_date_ms("1969-12-31T23:59:59Z"),
        Some(-1_000),
        "before the epoch"
    );
}

#[test]
fn rfc3339_offset_spellings_all_name_the_same_instant() {
    let want = Some(1_790_935_200_000);
    for text in [
        "2026-10-02T12:00:00+02:00",
        "2026-10-02T12:00:00+0200",
        "2026-10-02T05:00:00-05:00",
        "2026-10-02T05:00:00-0500",
        "2026-10-02T10:00:00+00:00",
        "2026-10-02T10:00:00-00:00",
    ] {
        assert_eq!(program_date_ms(text), want, "{text}");
    }
    // An hour-only offset: whatever `jiff` decides, it must never be a guess.
    let hour_only = program_date_ms("2026-10-02T12:00:00+02");
    assert!(hour_only == want || hour_only.is_none(), "{hour_only:?}");
}

/// A leap second is clamped to :59 (jiff), where the old parser added 60 s to the minute.
#[test]
fn a_leap_second_is_clamped_to_the_last_second_of_the_minute() {
    assert_eq!(
        program_date_ms("2016-12-31T23:59:60Z"),
        Some(1_483_228_799_000)
    );
}

#[test]
fn rfc3339_parses_to_literal_epoch_milliseconds() {
    // 2026-10-02T10:00:00Z = 1_790_935_200 s (independently: `date -u -d`).
    assert_eq!(
        program_date_ms("2026-10-02T10:00:00Z"),
        Some(1_790_935_200_000)
    );
    assert_eq!(
        program_date_ms("2026-10-02T10:00:00.250Z"),
        Some(1_790_935_200_250)
    );
    assert_eq!(
        program_date_ms("2026-10-02T10:00:00.5Z"),
        Some(1_790_935_200_500)
    );
    assert_eq!(program_date_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        program_date_ms("2000-02-29T23:59:59Z"),
        Some(951_868_799_000)
    );
    // The same instant with an offset, both spellings.
    assert_eq!(
        program_date_ms("2026-10-02T12:00:00+02:00"),
        Some(1_790_935_200_000)
    );
    assert_eq!(
        program_date_ms("2026-10-02T05:00:00-0500"),
        Some(1_790_935_200_000)
    );
    // A zone-less date-time is UTC (RFC 8216bis); a bare date is not a date-time
    // (RFC 8216 §4.3.2.6) and everything else that is not RFC 3339 is `None`, never a guess.
    assert_eq!(program_date_ms("2026-10-02"), None, "a bare date");
    for bad in [
        "",
        "2026-13-02T10:00:00Z",
        "2026-10-02T25:00:00Z",
        "2026-10-02T10:00:00Zjunk",
        "2026-10-02T10:00:00.Z",
        "2026-10-02T10:00:00+2:00",
        "xxxx-10-02T10:00:00Z",
    ] {
        assert_eq!(program_date_ms(bad), None, "{bad:?}");
    }
}

// Audit 21 finding 54 (#2949): the largest legal resource body is
// accepted; one byte more is refused with the observed length and the id
// is requestable again.
#[test]
fn resource_body_cap_boundary_is_inclusive() {
    let mut limits = test_harness::limits::hls();
    limits.max_segment_bytes = 400;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8").with_limits(limits));
    client
        .on_playlist(map_playlist(0, 1).as_bytes())
        .expect("playlist parses");
    let id = ResourceId::Segment {
        msn: broadcast_hls::MediaSequence::new(0),
    };
    client
        .on_resource(id, &media_fragment_of_len(400))
        .expect("a body of exactly max_segment_bytes is accepted");
    assert_eq!(client.pending_demux.len(), 1);

    let mut limits = test_harness::limits::hls();
    limits.max_segment_bytes = 400;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8").with_limits(limits));
    client
        .on_playlist(map_playlist(0, 1).as_bytes())
        .expect("playlist parses");
    let err = client
        .on_resource(id, &media_fragment_of_len(401))
        .expect_err("one byte over the cap is refused");
    assert!(
        matches!(err, Error::ResourceTooLarge { id: refused, len: 401, max: 400 } if refused == id),
        "{err:?}"
    );
    assert_eq!(
        client.pending_demux.len(),
        0,
        "an over-size body is not held"
    );
    assert!(
        client.retry_resource(id),
        "a refused resource must be fetchable again"
    );
    assert!(client.requested.contains(&id));
}

// ...and the ciphertext holding queue treats the cap as a total budget:
// exact fit holds, one byte over drops the OLDEST with a typed error, and
// a single body over the cap is refused outright.
#[test]
fn pending_keyed_cap_boundary_and_oldest_drop() {
    let id = |msn: u64| ResourceId::Segment {
        msn: broadcast_hls::MediaSequence::new(msn),
    };
    let mut limits = test_harness::limits::hls();
    limits.max_segment_bytes = MAX_PENDING_KEYED_BYTES + 1;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8").with_limits(limits));
    client
        .on_playlist(keyed_playlist(0, 3, "key.bin").as_bytes())
        .expect("playlist parses");
    client
        .on_resource(id(0), &vec![7u8; MAX_PENDING_KEYED_BYTES])
        .expect("a body of exactly the cap is held");
    assert_eq!(pending_keyed_bytes(&client), MAX_PENDING_KEYED_BYTES);
    let err = client
        .on_resource(id(1), &[7u8; 1])
        .expect_err("one byte over the cap drops the oldest");
    assert!(
        matches!(err, Error::PendingKeyedOverflow { dropped } if dropped == id(0)),
        "{err:?}"
    );
    assert_eq!(
        client
            .pending_keyed
            .iter()
            .map(|(i, _)| *i)
            .collect::<Vec<_>>(),
        vec![id(1)]
    );
    let err = client
        .on_resource(id(2), &vec![7u8; MAX_PENDING_KEYED_BYTES + 1])
        .expect_err("a single body over the cap is refused");
    assert!(
        matches!(err, Error::PendingKeyedOverflow { dropped } if dropped == id(2)),
        "{err:?}"
    );

    let mut limits = test_harness::limits::hls();
    limits.max_segment_bytes = MAX_PENDING_KEYED_BYTES + 1;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8").with_limits(limits));
    client
        .on_playlist(keyed_playlist(0, 3, "key.bin").as_bytes())
        .expect("playlist parses");
    client
        .on_resource(id(0), &vec![7u8; MAX_PENDING_KEYED_BYTES / 2])
        .expect("first half");
    client
        .on_resource(id(1), &vec![7u8; MAX_PENDING_KEYED_BYTES / 2])
        .expect("an exact fit of two halves is held");
    assert_eq!(client.pending_keyed.len(), 2);
    let err = client
        .on_resource(id(2), &vec![7u8; MAX_PENDING_KEYED_BYTES / 2 + 1])
        .expect_err("one byte over an exact fit drops the oldest");
    assert!(
        matches!(err, Error::PendingKeyedOverflow { dropped } if dropped == id(0)),
        "{err:?}"
    );
}

#[test]
fn pending_demux_cap_boundary_and_oldest_drop() {
    let id = |msn: u64| ResourceId::Segment {
        msn: broadcast_hls::MediaSequence::new(msn),
    };
    let mut limits = test_harness::limits::hls();
    limits.max_segment_bytes = MAX_PENDING_DEMUX_BYTES + 1;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8").with_limits(limits));
    client
        .on_playlist(map_playlist(0, 3).as_bytes())
        .expect("playlist parses");
    client
        .on_resource(id(0), &media_fragment_of_len(MAX_PENDING_DEMUX_BYTES))
        .expect("a body of exactly the cap is held");
    assert_eq!(pending_demux_bytes(&client), MAX_PENDING_DEMUX_BYTES);
    let err = client
        .on_resource(id(1), &media_fragment_of_len(EMPTY_FRAGMENT.len() + 1))
        .expect_err("one byte over the cap drops the oldest");
    assert!(
        matches!(err, Error::PendingDemuxOverflow { dropped } if dropped == id(0)),
        "{err:?}"
    );
    assert_eq!(
        client
            .pending_demux
            .iter()
            .map(|(i, _)| *i)
            .collect::<Vec<_>>(),
        vec![id(1)]
    );
    let err = client
        .on_resource(id(2), &media_fragment_of_len(MAX_PENDING_DEMUX_BYTES + 1))
        .expect_err("a single body over the cap is refused");
    assert!(
        matches!(err, Error::PendingDemuxOverflow { dropped } if dropped == id(2)),
        "{err:?}"
    );

    let mut limits = test_harness::limits::hls();
    limits.max_segment_bytes = MAX_PENDING_DEMUX_BYTES + 1;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8").with_limits(limits));
    client
        .on_playlist(map_playlist(0, 3).as_bytes())
        .expect("playlist parses");
    client
        .on_resource(id(0), &media_fragment_of_len(MAX_PENDING_DEMUX_BYTES / 2))
        .expect("first half");
    client
        .on_resource(id(1), &media_fragment_of_len(MAX_PENDING_DEMUX_BYTES / 2))
        .expect("an exact fit of two halves is held");
    assert_eq!(client.pending_demux.len(), 2);
}

// Audit 21 finding 54 (#2949): the init-slot bound evicts the oldest
// UNREFERENCED slot, never the newest and never one a live segment is
// bound to; when every slot is referenced it falls back to the oldest
// non-newest one, and a surviving init_target is untouched.
#[test]
fn prune_inits_prefers_unreferenced_victims_and_keeps_referenced_ones() {
    let msn = broadcast_hls::MediaSequence::new;

    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    for slot in [0, 1, 2] {
        insert_init_slot(&mut client, slot, InitFetch::Wanted);
        client.msn_init.insert(msn(u64::from(slot)), slot);
    }
    for slot in 3..=65 {
        insert_init_slot(&mut client, slot, InitFetch::Ready);
    }
    client.prune_inits();
    assert_eq!(client.inits.len(), MAX_INIT_SLOTS);
    assert!(client.inits.contains_key(&65), "the newest slot survives");
    for slot in [0, 1, 2] {
        assert!(
            client.inits.contains_key(&slot),
            "slot {slot} is bound to a live segment"
        );
    }
    assert!(
        !client.inits.contains_key(&3),
        "the oldest unreferenced slot is the victim"
    );
    assert!(!client.inits.contains_key(&4));
    assert!(client.inits.contains_key(&5));

    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    for slot in 0..70u32 {
        insert_init_slot(&mut client, slot, InitFetch::Wanted);
        client.msn_init.insert(msn(u64::from(slot)), slot);
    }
    client.init_target = Some(69);
    client.prune_inits();
    assert_eq!(
        client.inits.len(),
        70,
        "with every slot bound to an undelivered segment none is evicted"
    );
    assert_eq!(client.msn_init.len(), 70, "no binding is dropped");
    assert_eq!(client.init_target, Some(69));
    for delivered in 0..3u64 {
        client.delivered_segments.insert(msn(delivered));
    }
    client.prune_inits();
    assert!(
        !client.inits.contains_key(&0) && !client.inits.contains_key(&2),
        "a slot whose segment was delivered is evictable"
    );
    assert!(client.inits.contains_key(&3));
}

#[test]
fn an_init_in_flight_is_never_evicted_and_a_full_table_refuses_a_new_map() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client.bounds.max_init_slots = 2;
    insert_init_slot(&mut client, 0, InitFetch::InFlight);
    client.init_target = Some(0);
    insert_init_slot(&mut client, 1, InitFetch::Wanted);
    client
        .msn_init
        .insert(broadcast_hls::MediaSequence::new(7), 1);
    let map = MapTag {
        uri: "other.mp4".to_string(),
        byte_range: None,
        extra_attrs: Vec::new(),
    };
    assert!(matches!(
        client.init_for_map(&broadcast_hls::SharedMap::new(map.clone())),
        Err(Error::InitSlotsFull { max: 2 })
    ));
    assert!(client.inits.contains_key(&0) && client.inits.contains_key(&1));
    assert_eq!(client.init_target, Some(0));
    client
        .delivered_segments
        .insert(broadcast_hls::MediaSequence::new(7));
    client
        .init_for_map(&broadcast_hls::SharedMap::new(map.clone()))
        .expect("a delivered slot makes room");
    assert!(client.inits.contains_key(&0), "the one in flight stays");
    assert!(!client.inits.contains_key(&1));
}

fn init_bytes_and_segment() -> (Vec<u8>, Vec<u8>) {
    let bytes = test_fixtures::read("mp4/cmaf/av-frag.mp4");
    let test_harness::fmp4_split::Split { init, segments } =
        test_harness::fmp4_split::split(&bytes).expect("split");
    (init, segments[0].clone())
}

fn distinct_map_playlist(count: usize) -> String {
    let mut text = String::from(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n",
    );
    for n in 0..count {
        text.push_str(&format!(
            "#EXT-X-MAP:URI=\"init{n}.mp4\"\n#EXTINF:2.0,\ns{n}.m4s\n"
        ));
    }
    text.push_str("#EXT-X-ENDLIST\n");
    text
}

#[test]
fn many_distinct_maps_never_pass_the_slot_bound_and_the_vod_still_ends() {
    const SEGMENTS: usize = 40;
    const SLOTS: usize = 4;
    let (init, segment) = init_bytes_and_segment();
    let mut bounds = tests_bounds();
    bounds.max_init_slots = SLOTS;
    bounds.max_outstanding_resource_fetches = NonZeroUsize::MIN.saturating_add(1);
    let mut cfg = config("http://example.com/p.m3u8");
    cfg.bounds = bounds;
    let mut client = HlsClient::new(cfg);
    while client.poll().is_some() {}
    let _ = client.on_playlist(distinct_map_playlist(SEGMENTS).as_bytes());
    let mut peak = client.inits.len();
    let mut samples = 0usize;
    let mut ended = false;
    for _ in 0..SEGMENTS * 8 {
        let Some(action) = client.poll() else {
            break;
        };
        if let Action::FetchResource { id, .. } = action {
            let body = if id == ResourceId::Init {
                &init
            } else {
                &segment
            };
            client.on_resource(id, body).expect("delivered");
        }
        peak = peak.max(client.inits.len());
        while let Some(output) = client.next_output() {
            match output {
                Output::Samples { samples: got, .. } => samples += got.len(),
                Output::EndOfStream => ended = true,
                _ => {}
            }
        }
    }
    assert!(peak <= SLOTS, "{peak} slots held over a bound of {SLOTS}");
    assert!(ended, "every segment was delivered and the stream ended");
    assert!(samples > 0);
    assert_eq!(client.outstanding_fetches, 0, "no fetch count leaked");
}

// Audit 21 finding 54 (#2949): the outstanding-fetch counter counts
// REQUESTS, so the end-of-stream gate can never see a false zero.
#[test]
fn outstanding_fetch_counter_counts_requests() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client
        .on_playlist(map_playlist(0, 2).as_bytes())
        .expect("playlist parses");
    assert_eq!(
        client.outstanding_fetches, 3,
        "one init and two segment requests"
    );
    client
        .on_resource(
            ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(0),
            },
            EMPTY_FRAGMENT,
        )
        .expect("held pending the init");
    assert_eq!(client.outstanding_fetches, 2);

    let mut keyed = HlsClient::new(config("http://example.com/p.m3u8"));
    keyed
        .on_playlist(keyed_playlist(0, 1, "key.bin").as_bytes())
        .expect("playlist parses");
    assert_eq!(
        keyed.outstanding_fetches, 2,
        "one key and one segment request"
    );
}

// Audit 21 finding 55 (#2950): every continuity signal on its own, since
// a single mis-classification restarts a healthy stream or delivers one
// backwards.
fn pdt(secs: u64) -> broadcast_hls::ProgramDateTime {
    broadcast_hls::ProgramDateTime::parse(&format!(
        "2026-10-02T{:02}:{:02}:{:02}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    ))
    .expect("test PDT")
}

fn playlist_of(first_msn: u64, segs: Vec<MediaSegment>) -> MediaPlaylist {
    MediaPlaylist {
        msn: broadcast_hls::MediaSequence::new(first_msn),
        segments: segs,
        ..Default::default()
    }
}

fn seg(uri: &str) -> MediaSegment {
    MediaSegment {
        uri: uri.to_string(),
        ..Default::default()
    }
}

#[test]
fn continuity_identity_and_regression_signals() {
    let msn = broadcast_hls::MediaSequence::new;
    let client_with = |prev: Option<MediaPlaylist>, last: u64| {
        let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
        client.last_full_playlist = prev;
        client.last_media_sequence = Some(msn(last));
        client
    };

    // No previous full playlist: only an older media sequence restarts.
    let client = client_with(None, 5);
    assert_eq!(
        client.continuity(&playlist_of(3, vec![seg("a.ts")])),
        Continuity::Restart
    );
    assert_eq!(
        client.continuity(&playlist_of(5, vec![seg("a.ts")])),
        Continuity::Continues,
        "an equal media sequence is not a regression"
    );

    let prev = playlist_of(5, vec![seg("a.ts"), seg("b.ts")]);
    let client = client_with(Some(prev.clone()), 6);
    assert_eq!(
        client.continuity(&playlist_of(6, vec![seg("b.ts"), seg("c.ts")])),
        Continuity::Continues,
        "the shared number names the same segment"
    );

    let mut different_uri = seg("b.ts");
    different_uri.uri = "other.ts".to_string();
    assert_eq!(
        client.continuity(&playlist_of(6, vec![different_uri, seg("c.ts")])),
        Continuity::Restart,
        "a shared number naming different media is a restart"
    );

    let mut different_duration = seg("b.ts");
    different_duration.duration = broadcast_hls::DecimalSeconds::new(9.0).expect("duration");
    assert_eq!(
        client.continuity(&playlist_of(6, vec![different_duration, seg("c.ts")])),
        Continuity::Restart
    );

    let mut different_range = seg("b.ts");
    different_range.byte_range = Some(broadcast_hls::SubRange {
        length: 10,
        offset: Some(0),
    });
    assert_eq!(
        client.continuity(&playlist_of(6, vec![different_range, seg("c.ts")])),
        Continuity::Restart
    );

    let mut pdt_a = seg("b.ts");
    pdt_a.program_date_time = Some(pdt(100));
    let mut prev_pdt = prev.clone();
    prev_pdt.segments[1].program_date_time = Some(pdt(100));
    let client = client_with(Some(prev_pdt), 6);
    assert_eq!(
        client.continuity(&playlist_of(6, vec![pdt_a.clone(), seg("c.ts")])),
        Continuity::Continues,
        "the same wall-clock time at a shared number"
    );
    let mut pdt_b = seg("b.ts");
    pdt_b.program_date_time = Some(pdt(102));
    assert_eq!(
        client.continuity(&playlist_of(6, vec![pdt_b, seg("c.ts")])),
        Continuity::Restart,
        "a different wall-clock time at a shared number"
    );

    // A CDN re-signing every shared URI is still the same stream; one
    // re-signed URI among unchanged ones is not.
    let client = client_with(
        Some(playlist_of(5, vec![seg("a.ts?t=1"), seg("b.ts?t=1")])),
        6,
    );
    assert_eq!(
        client.continuity(&playlist_of(6, vec![seg("b.ts?t=2"), seg("c.ts?t=2")])),
        Continuity::Continues,
        "a wholly re-signed window"
    );
    let client = client_with(
        Some(playlist_of(
            5,
            vec![seg("a.ts?t=1"), seg("b.ts?t=1"), seg("c.ts")],
        )),
        6,
    );
    assert_eq!(
        client.continuity(&playlist_of(
            6,
            vec![seg("b.ts?t=2"), seg("c.ts"), seg("d.ts")]
        )),
        Continuity::Restart,
        "only some shared URIs re-signed"
    );
}

#[test]
fn continuity_regression_without_overlap() {
    let msn = broadcast_hls::MediaSequence::new;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client.last_full_playlist = Some(playlist_of(100, vec![seg("seg100.ts"), seg("seg101.ts")]));
    client.last_media_sequence = Some(msn(100));

    let mut new = playlist_of(10, vec![seg("seg10.ts"), seg("seg11.ts")]);
    assert_eq!(client.continuity(&new), Continuity::Restart);

    // The same URIs under different numbers: names reused.
    let reused = playlist_of(10, vec![seg("seg100.ts")]);
    assert_eq!(client.continuity(&reused), Continuity::Restart);

    // PROGRAM-DATE-TIME decides an older copy from a restart.
    let mut prev = playlist_of(100, vec![seg("seg100.ts")]);
    prev.segments[0].program_date_time = Some(pdt(12 * 3600));
    client.last_full_playlist = Some(prev);
    new.segments[1].program_date_time = Some(pdt(10 * 3600 + 2));
    assert_eq!(
        client.continuity(&new),
        Continuity::OlderWindow,
        "a window ending before the previous one began is a lagging copy"
    );
    new.segments[1].program_date_time = Some(pdt(12 * 3600 + 2));
    assert_eq!(
        client.continuity(&new),
        Continuity::Restart,
        "a window ending inside or after the previous one is a restart"
    );
    new.segments[1].program_date_time = Some(pdt(12 * 3600));
    assert_eq!(
        client.continuity(&new),
        Continuity::Restart,
        "a window ending exactly where the previous one began is not wholly older"
    );

    // Overlapping but regressed is a lagging copy, as is one whose
    // discontinuity sequence decreased while regressed.
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let mut prev = playlist_of(5, vec![seg("a.ts"), seg("b.ts")]);
    prev.discontinuity_sequence = 3;
    client.last_full_playlist = Some(prev);
    client.last_media_sequence = Some(msn(6));
    let mut lagging = playlist_of(5, vec![seg("a.ts"), seg("b.ts")]);
    lagging.discontinuity_sequence = 3;
    assert_eq!(client.continuity(&lagging), Continuity::Lagging);
    lagging.discontinuity_sequence = 5;
    assert_eq!(
        client.continuity(&lagging),
        Continuity::Lagging,
        "a regressed window is not a restart for a higher discontinuity sequence"
    );
    lagging.discontinuity_sequence = 2;
    assert_eq!(
        client.continuity(&lagging),
        Continuity::Lagging,
        "a regressed window is a lagging copy whatever its discontinuity sequence"
    );

    // ...but a decreasing discontinuity sequence at a non-regressed
    // number is a restart.
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let mut prev = playlist_of(5, vec![seg("a.ts"), seg("b.ts")]);
    prev.discontinuity_sequence = 3;
    client.last_full_playlist = Some(prev);
    client.last_media_sequence = Some(msn(5));
    let mut decreased = playlist_of(6, vec![seg("b.ts"), seg("c.ts")]);
    decreased.discontinuity_sequence = 2;
    assert_eq!(client.continuity(&decreased), Continuity::Restart);
    decreased.discontinuity_sequence = 3;
    assert_eq!(client.continuity(&decreased), Continuity::Continues);
}

#[test]
fn an_encrypted_init_without_a_moov_is_undecodable() {
    let key = [0x11u8; KEY_LEN];
    let iv = [0x22u8; BLOCK_LEN];
    let crypto = SegmentCrypto {
        key_id: KeyId(0),
        iv,
    };
    let moov = [0u8, 0, 0, 8, b'm', b'o', b'o', b'v'];

    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    insert_init_slot(&mut client, 0, InitFetch::InFlight);
    let cipher = aes128_encrypt_segment(&key, &iv, EMPTY_FRAGMENT);
    let err = client
        .complete_encrypted_init(0, crypto, &key, &cipher)
        .expect_err("a fragment without a moov is not an init section");
    assert!(matches!(err, Error::InitUndecodable), "{err:?}");
    assert_eq!(client.inits[&0].fetch, InitFetch::Failed);

    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    insert_init_slot(&mut client, 0, InitFetch::InFlight);
    let cipher = aes128_encrypt_segment(&key, &iv, &moov);
    client
        .complete_encrypted_init(0, crypto, &key, &cipher)
        .expect("a moov-bearing init section is accepted");
    assert_eq!(client.inits[&0].fetch, InitFetch::Ready);
    assert_eq!(client.inits[&0].bytes.as_deref(), Some(&moov[..]));
}

#[test]
fn merge_delta_splices_only_an_advancing_or_equal_delta() {
    let prev = MediaPlaylist {
        msn: broadcast_hls::MediaSequence::new(5),
        segments: vec![seg("a.ts"), seg("b.ts"), seg("c.ts"), seg("d.ts")],
        ..Default::default()
    };
    let client = {
        let mut c = HlsClient::new(config("http://example.com/p.m3u8"));
        c.last_full_playlist = Some(prev);
        c
    };

    let delta = |first: u64, uri: &str| MediaPlaylist {
        msn: broadcast_hls::MediaSequence::new(first),
        skip: Some(broadcast_hls::SkipInfo::new(2)),
        segments: vec![seg(uri)],
        ..Default::default()
    };

    let merged = client.merge_delta(delta(7, "e.ts"));
    assert_eq!(merged.skip, None, "the delta is merged into a full view");
    assert_eq!(
        merged
            .segments
            .iter()
            .map(|s| s.uri.as_str())
            .collect::<Vec<_>>(),
        vec!["c.ts", "d.ts", "e.ts"]
    );

    let equal = client.merge_delta(delta(5, "e.ts"));
    assert_eq!(
        equal.skip, None,
        "a delta starting at the previous window's first number is mergeable"
    );
    assert_eq!(
        equal
            .segments
            .iter()
            .map(|s| s.uri.as_str())
            .collect::<Vec<_>>(),
        vec!["a.ts", "b.ts", "e.ts"]
    );

    let behind = client.merge_delta(delta(3, "e.ts"));
    assert!(
        behind.skip.is_some(),
        "a delta below the previous window cannot be spliced"
    );
}

#[test]
fn a_merged_delta_is_trimmed_from_the_old_end_to_the_segment_bound() {
    let mut limits = test_harness::limits::hls();
    limits.max_segments = 4;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8").with_limits(limits));
    let keyed = |uri: &str, key: &str| {
        let mut s = seg(uri);
        s.pre_tags.push(key.to_string());
        s
    };
    client.last_full_playlist = Some(MediaPlaylist {
        msn: broadcast_hls::MediaSequence::new(10),
        segments: vec![
            keyed("a.ts", "#EXT-X-KEY:METHOD=AES-128,URI=\"k.bin\""),
            seg("b.ts"),
            seg("c.ts"),
        ],
        ..Default::default()
    });
    let merged = client.merge_delta(MediaPlaylist {
        msn: broadcast_hls::MediaSequence::new(10),
        skip: Some(broadcast_hls::SkipInfo::new(3)),
        segments: vec![seg("d.ts"), seg("e.ts"), seg("f.ts")],
        ..Default::default()
    });
    assert_eq!(merged.skip, None);
    assert_eq!(merged.msn.value(), 12, "two segments left the window");
    assert_eq!(
        merged
            .segments
            .iter()
            .map(|s| s.uri.as_str())
            .collect::<Vec<_>>(),
        vec!["c.ts", "d.ts", "e.ts", "f.ts"]
    );
    assert_eq!(
        merged.segments[0].pre_tags,
        vec!["#EXT-X-KEY:METHOD=AES-128,URI=\"k.bin\"".to_string()],
        "the key in effect is restated on the new first segment"
    );
}

#[test]
fn covered_by_parts_needs_a_part_and_no_undelivered_part() {
    let msn = broadcast_hls::MediaSequence::new;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let url = Url::parse("http://example.com/p0.m4s").expect("test URL");
    client.resource_requests.insert(
        ResourceId::Part {
            msn: msn(0),
            part: broadcast_hls::PartIndex::new(0),
        },
        (url.clone(), None),
    );
    client.resource_requests.insert(
        ResourceId::Part {
            msn: msn(0),
            part: broadcast_hls::PartIndex::new(1),
        },
        (url, None),
    );
    client
        .delivered_parts
        .insert((msn(0), broadcast_hls::PartIndex::new(0)));
    assert!(
        !client.covered_by_parts(msn(0)),
        "one part is still undelivered"
    );
    client
        .delivered_parts
        .insert((msn(0), broadcast_hls::PartIndex::new(1)));
    assert!(client.covered_by_parts(msn(0)));
    assert!(
        !client.covered_by_parts(msn(1)),
        "a segment with no parts is never covered by parts"
    );
}

#[test]
fn skipping_a_segment_ignores_its_gap_parts() {
    let msn = broadcast_hls::MediaSequence::new;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let gap = MediaSegment {
        uri: "s0.m4s".to_string(),
        parts: vec![
            broadcast_hls::PartSpec::new(
                "gap.m4s".to_string(),
                broadcast_hls::DecimalSeconds::new(0.5).expect("duration"),
            )
            .with_gap(true)
            .with_byte_range(broadcast_hls::SubRange {
                length: 100,
                offset: Some(0),
            }),
            broadcast_hls::PartSpec::new(
                "real.m4s".to_string(),
                broadcast_hls::DecimalSeconds::new(0.5).expect("duration"),
            )
            .with_byte_range(broadcast_hls::SubRange {
                length: 50,
                offset: Some(0),
            }),
        ],
        ..Default::default()
    };
    client.skip_segment(msn(0), &gap);
    assert!(client.delivered_segments.contains(&msn(0)));
    assert_eq!(
        client
            .byte_range_cursor
            .iter()
            .map(|(u, c)| (u.as_str(), *c))
            .collect::<Vec<_>>(),
        vec![("http://example.com/real.m4s", 50)],
        "a GAP part is never fetched, so its byte range is not consumed"
    );
}

#[test]
fn prune_keeps_the_current_window_entries() {
    let msn = broadcast_hls::MediaSequence::new;
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let part = broadcast_hls::PartIndex::new(0);
    client.delivered_parts.insert((msn(4), part));
    client.delivered_segments.insert(msn(4));
    client.discontinuous_msns.insert(msn(4));
    client.discontinuity_emitted.insert(msn(4));
    client.segment_crypto.insert(
        msn(4),
        SegmentCrypto {
            key_id: KeyId(0),
            iv: [0u8; BLOCK_LEN],
        },
    );
    client.delivered_parts.insert((msn(5), part));
    client.delivered_segments.insert(msn(5));
    client.discontinuous_msns.insert(msn(5));
    client.discontinuity_emitted.insert(msn(5));

    let playlist = playlist_of(5, vec![seg("s5.ts")]);
    client.prune(&playlist);
    assert_eq!(
        client.delivered_parts.iter().copied().collect::<Vec<_>>(),
        vec![(msn(5), part)],
        "entries below the window go, entries in it stay"
    );
    assert_eq!(
        client
            .delivered_segments
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![msn(5)]
    );
    assert_eq!(
        client
            .discontinuous_msns
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![msn(5)]
    );
    assert_eq!(
        client
            .discontinuity_emitted
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![msn(5)]
    );
    assert!(client.segment_crypto.is_empty());
}

// Audit 21 finding 55 (#2950): a regression withdraws the old
// numbering's queued key fetches (their ids name the old stream).
#[test]
fn restart_withdraws_queued_key_and_resource_fetches() {
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    client.pending_actions.push_back(Action::FetchKey {
        id: KeyId(0),
        url: Url::parse("http://example.com/key.bin").expect("test URL"),
    });
    client.pending_actions.push_back(Action::FetchResource {
        id: ResourceId::Segment {
            msn: broadcast_hls::MediaSequence::new(5),
        },
        url: Url::parse("http://example.com/s5.ts").expect("test URL"),
        byte_range: None,
    });
    client.restart_after_regression().expect("restart");
    assert!(
        !client
            .pending_actions
            .iter()
            .any(|a| matches!(a, Action::FetchKey { .. } | Action::FetchResource { .. })),
        "the old numbering's fetches are withdrawn: {:?}",
        client.pending_actions
    );
    assert!(matches!(client.next_output(), Some(Output::Discontinuity)));
}

const STATED_VIDEO_SECONDS: f64 = 3.0;
const OUTLASTING_AUDIO_TICKS: i64 = 148_368;
const VIDEO_TIMESCALE: u32 = 1_000;
const AUDIO_TIMESCALE: u32 = 48_000;

fn duration_check(expected: f64) -> Vec<broadcast_core::damage::Damage> {
    let msn = broadcast_hls::MediaSequence::new(7);
    let mut client = HlsClient::new(
        config("http://o/v/index.m3u8")
            .with_segment_duration_tolerance(Some(Duration::from_millis(50))),
    );
    client.segment_durations.insert(
        msn,
        broadcast_hls::DecimalSeconds::new(expected).expect("duration"),
    );
    let timescale = |value| broadcast_core::timescale::Timescale::try_new(value).expect("rate");
    client.duration_spans.insert(
        (msn, 1),
        (
            timescale(VIDEO_TIMESCALE),
            0,
            (STATED_VIDEO_SECONDS * f64::from(VIDEO_TIMESCALE)) as i64,
            MediaPreference::Video,
        ),
    );
    client.duration_spans.insert(
        (msn, 2),
        (
            timescale(AUDIO_TIMESCALE),
            0,
            OUTLASTING_AUDIO_TICKS,
            MediaPreference::Audio,
        ),
    );
    client
        .check_declared_duration(ResourceId::Segment { msn })
        .expect("no policy stops the check");
    core::iter::from_fn(|| client.next_output())
        .filter_map(|output| match output {
            Output::Damage(damage) => Some(damage),
            _ => None,
        })
        .collect()
}

#[test]
fn the_declared_duration_is_the_stating_tracks_span_not_the_longest() {
    let audio = OUTLASTING_AUDIO_TICKS as f64 / f64::from(AUDIO_TIMESCALE);
    assert!(
        audio > STATED_VIDEO_SECONDS + 0.05,
        "audio outlasts the video"
    );
    assert!(
        duration_check(STATED_VIDEO_SECONDS).is_empty(),
        "the segmenters state the video span: audio running past it is no finding"
    );
    let reported = duration_check(STATED_VIDEO_SECONDS + 0.5);
    assert_eq!(
        reported.len(),
        1,
        "a duration the video span misses by more than the tolerance is a finding"
    );
    assert_eq!(reported[0].location().track(), Some(TrackId::new(1)));
}
#[cfg(test)]
mod client_bound_presets {
    use crate::client::engine::*;
    use broadcast_core::Profile;

    #[test]
    fn presets_pin_the_server_and_headend_values() {
        let server = ClientBounds::for_profile(Profile::Server);
        assert_eq!(server.max_pending_keyed_bytes, 64 << 20);
        assert_eq!(server.max_reported_diagnostics, 4096);
        assert_eq!(server.max_reload_wait, Duration::from_secs(60));
        assert_eq!(server.max_segment_failures, 8);
        let headend = ClientBounds::for_profile(Profile::Headend);
        assert_eq!(headend.max_pending_keyed_bytes, 64 << 20);
        assert_eq!(headend.max_init_slots, 256);
        assert_eq!(headend.max_segment_failures, 16);
    }

    #[test]
    fn per_unit_caps_are_equal_on_every_profile() {
        for profile in Profile::ALL {
            let b = ClientBounds::for_profile(profile);
            assert_eq!(b.max_pending_keyed_bytes, 64 << 20);
            assert_eq!(b.max_pending_demux_bytes, 64 << 20);
            assert_eq!(b.max_init_bytes, 16 << 20);
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let values = Profile::ALL.map(|p| {
            let b = ClientBounds::for_profile(p);
            [
                b.max_pending_errors,
                b.max_init_slots,
                b.max_reported_diagnostics,
                b.demux_feed_bytes.get(),
                b.max_outstanding_resource_fetches.get(),
            ]
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].iter().zip(w[1].iter()).all(|(a, b)| a <= b))
        );
    }
}

#[test]
fn preload_hint_map_reuses_the_listed_map_key_and_msn() {
    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n\
#EXT-X-MAP:URI=\"init.mp4\"\n\
#EXTINF:2,\ns0.m4s\n#EXT-X-ENDLIST\n";
    let mut client = HlsClient::new(config("http://example.com/p.m3u8"));
    let playlist = broadcast_hls::MediaPlaylist::parse(text, &client.limits).expect("playlist");
    let next_msn = playlist.msn;
    client.playlist_maps = client.map_entries(&playlist, text, next_msn);
    let first_msn = client.playlist_maps[0].first_msn;
    let hint = MapTag {
        uri: String::from("init.mp4"),
        byte_range: None,
        extra_attrs: Vec::new(),
    };
    let id = client
        .init_for_map(&broadcast_hls::SharedMap::new(hint))
        .expect("hint map admits an init slot");
    let slot = client.inits.get(&id).expect("slot exists");
    assert!(
        slot.encryption.is_some(),
        "the listed map's key must carry over"
    );
    assert_eq!(
        slot.crypto.as_ref().map(|crypto| crypto.iv),
        Some(media_sequence_iv(first_msn)),
        "the listed map's first MSN must seed the IV"
    );
}

#[test]
fn map_content_key_separates_ambiguous_components() {
    let quoted = MapTag {
        uri: String::from("init.mp4"),
        byte_range: None,
        extra_attrs: vec![(
            String::from("X"),
            broadcast_hls::AttrValue::quoted("v").expect("quoted value"),
        )],
    };
    let bare = MapTag {
        uri: String::from("init.mp4"),
        byte_range: None,
        extra_attrs: vec![(
            String::from("X"),
            broadcast_hls::AttrValue::bare("v").expect("bare value"),
        )],
    };
    assert_ne!(map_content_key(&quoted), map_content_key(&bare));
    let split = MapTag {
        uri: String::from("x"),
        byte_range: None,
        extra_attrs: vec![
            (
                String::from("A"),
                broadcast_hls::AttrValue::bare("B").expect("bare value"),
            ),
            (
                String::from("C"),
                broadcast_hls::AttrValue::bare("D").expect("bare value"),
            ),
        ],
    };
    let embedded = MapTag {
        uri: String::from("x"),
        byte_range: None,
        extra_attrs: vec![(
            String::from("A"),
            broadcast_hls::AttrValue::bare("B\0C=D").expect("bare value"),
        )],
    };
    assert_ne!(map_content_key(&split), map_content_key(&embedded));
}

// Issue #5222: what is remembered of a live window is bounded in entries and in media, however
// long the names and however often the list jumps, and a restart far below is remembered again.
#[test]
fn the_history_of_a_live_window_stays_within_its_bounds() {
    const MAX: usize = 16;
    let lag = Duration::from_secs(20);
    let limits = test_harness::limits::hls();
    let list = |first: u64, count: u64, secs: &str| {
        let mut text = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:{first}\n"
        );
        for n in first..first + count {
            text.push_str(&format!("#EXTINF:{secs},\n{}{n}.ts\n", "x".repeat(500)));
        }
        MediaPlaylist::parse(&text, &limits).expect("a playlist")
    };
    let mut history = History::default();
    let mut held = list(1_000, 6, "2.0");
    for step in 0..2_000u64 {
        let next = match step % 4 {
            0 => list(1_000 + step, 6, "2.0"),
            1 => list(step, 100, "0.0"),
            2 => list(5_000 - step, 3, "0.1"),
            _ => list(900 + step, 40, "2.0"),
        };
        history.depart(&held, Some(&next), lag, MAX);
        assert!(history.len() <= MAX, "{}", history.len());
        held = next;
    }
    for first in 0..100 {
        let next = list(first, 6, "2.0");
        history.depart(&held, Some(&next), lag, MAX);
        held = next;
    }
    assert_eq!(history.len(), 11, "20 s of 2 s segments");
    let lag = Duration::from_secs(120);
    assert!(history.lists(&list(90, 6, "2.0"), &held, lag));
    assert!(!history.lists(&list(90, 6, "2.0"), &held, Duration::from_secs(1)));
    assert!(!history.lists(&list(90, 6, "2.1"), &held, lag));
    assert!(!history.lists(&list(80, 6, "2.0"), &held, lag));
    assert!(
        !history.lists(&list(90, 2, "2.0"), &held, lag),
        "a short list"
    );

    let mut far = History::default();
    let low = list(90, 8, "2.0");
    far.depart(&low, None, lag, MAX);
    assert!(!far.lists(&list(91, 6, "2.0"), &list(50_000, 6, "2.0"), lag));

    let mut nothing = History::default();
    nothing.depart(&held, None, lag, 0);
    assert_eq!(nothing.len(), 0);
}

#[test]
fn a_window_longer_than_the_history_is_remembered_as_it_slides() {
    let limits = test_harness::limits::hls();
    let list = |first: u64| {
        let mut text = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:{first}\n"
        );
        for n in first..first + 40 {
            text.push_str(&format!("#EXTINF:2.0,\ns{n}.ts\n"));
        }
        MediaPlaylist::parse(&text, &limits).expect("a playlist")
    };
    let mut history = History::default();
    for first in 0..20 {
        history.depart(
            &list(first),
            Some(&list(first + 1)),
            Duration::from_secs(120),
            16,
        );
    }
    assert_eq!(history.len(), 16);
}

#[test]
fn the_history_tells_byte_ranges_apart_and_leaves_dates_alone() {
    let limits = test_harness::limits::hls();
    let list = |first: u64, size: u64, date: &str| {
        let mut text = format!(
            "#EXTM3U\n#EXT-X-VERSION:4\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:{first}\n{date}"
        );
        for n in first..first + 6 {
            let at = n * size;
            text.push_str(&format!(
                "#EXT-X-BYTERANGE:{size}@{at}\n#EXTINF:2.0,\nall.ts\n"
            ));
        }
        MediaPlaylist::parse(&text, &limits).expect("a playlist")
    };
    let lag = Duration::from_secs(120);
    let mut history = History::default();
    for first in 10..30 {
        history.depart(
            &list(first, 1_000, ""),
            Some(&list(first + 1, 1_000, "")),
            lag,
            64,
        );
    }
    let held = list(30, 1_000, "");
    assert!(history.lists(&list(20, 1_000, ""), &held, lag));
    assert!(!history.lists(&list(20, 1_001, ""), &held, lag));
    let date = "#EXT-X-PROGRAM-DATE-TIME:2026-10-02T10:00:00Z\n";
    assert!(!history.lists(&list(20, 1_000, date), &held, lag));
}

/// Four Segments from 10 under the names of `token`, with `extra` lines before them.
fn renamed_playlist(token: u32, extra: &str) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:10\n{extra}"
    );
    for n in 10..14 {
        text.push_str(&format!("#EXTINF:2.0,\nt{token}/{n}.ts\n"));
    }
    text
}

fn follow(client: &mut HlsClient, at_s: u64, playlist: &str) {
    client
        .on_playlist_at(playlist.as_bytes(), Instant::from_millis(at_s * 1_000))
        .expect("a playlist");
    while client.poll().is_some() {}
}

const LAST: ResourceId = ResourceId::Segment {
    msn: broadcast_hls::MediaSequence::new(13),
};

/// A client whose Segments have not come within a rename every 10 s, twice.
fn outpaced_client(extra: [&str; 3]) -> HlsClient {
    let mut client = HlsClient::new(config("http://h/m.m3u8"));
    follow(&mut client, 0, &renamed_playlist(0, extra[0]));
    assert!(client.awaits(LAST), "asked for");
    follow(&mut client, 10, &renamed_playlist(1, extra[1]));
    assert!(!client.awaits(LAST), "the first rename withdraws it");
    follow(&mut client, 20, &renamed_playlist(2, extra[2]));
    client
}

#[test]
fn an_answer_by_an_older_name_is_good_once_names_outpace_the_segments() {
    let mut client = outpaced_client([""; 3]);
    assert!(client.awaits(LAST));
    follow(&mut client, 30, &renamed_playlist(3, ""));
    assert!(client.awaits(LAST), "at the same pace");
    follow(&mut client, 90, &renamed_playlist(4, ""));
    assert!(!client.awaits(LAST), "a rename after a longer time is new");
}

#[test]
fn an_answer_whose_map_changed_is_withdrawn_however_fast_names_change() {
    let map = |n: u32| format!("#EXT-X-MAP:URI=\"init{n}.mp4\"\n");
    let (one, two) = (map(1), map(2));
    assert!(outpaced_client([&one, &one, &one]).awaits(LAST));
    assert!(!outpaced_client([&one, &one, &two]).awaits(LAST));
}

#[test]
fn parts_that_are_late_do_not_show_that_names_outpace_the_segments() {
    let list = |token: u32| {
        let mut text = renamed_playlist(token, "#EXT-X-PART-INF:PART-TARGET=1.0\n");
        text.push_str(&format!(
            "#EXT-X-PART:DURATION=1.0,INDEPENDENT=YES,URI=\"t{token}/14.0.ts\"\n"
        ));
        text
    };
    let part = ResourceId::Part {
        msn: broadcast_hls::MediaSequence::new(14),
        part: 0.into(),
    };
    let mut client = HlsClient::new(config("http://h/m.m3u8"));
    for token in 0..3 {
        follow(&mut client, u64::from(token) * 10, &list(token));
        assert_eq!(client.awaits(part), token == 0, "list {token}");
        for n in 10..14 {
            let id = ResourceId::Segment {
                msn: broadcast_hls::MediaSequence::new(n),
            };
            if client.requested.contains(&id) {
                client.fulfilled.insert(id);
            }
        }
    }
}

#[test]
fn another_variant_starts_without_what_names_did_on_the_last() {
    let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\na.m3u8\n\
                  #EXT-X-STREAM-INF:BANDWIDTH=2000\nb.m3u8\n";
    let renames_then = |before: &[u64], after: [u64; 2]| {
        let mut client = HlsClient::new(config("http://h/m.m3u8"));
        follow(&mut client, 0, master);
        let mut token = 0;
        let mut rename = |client: &mut HlsClient, at_s| {
            token += 1;
            follow(client, at_s, &renamed_playlist(token, ""));
        };
        for at_s in before {
            rename(&mut client, *at_s);
        }
        client.select_variant(1).expect("a variant");
        for at_s in after {
            rename(&mut client, at_s);
        }
        client.awaits(LAST)
    };
    assert!(!renames_then(&[0, 10], [20, 30]), "what was asked again");
    assert!(!renames_then(&[0, 10, 20], [21, 29]), "the pace of names");
}

#[test]
fn a_changed_playlist_waits_the_last_segment_and_an_unchanged_one_half_the_target() {
    use core::time::Duration;
    let mut c = HlsClient::new(config("http://h/p.m3u8"));
    let _ = c.poll();
    let first = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n\
                 #EXTINF:4.0,\nseg0.ts\n#EXTINF:4.0,\nseg1.ts\n#EXTINF:2.5,\nseg2.ts\n";
    c.on_playlist(first.as_bytes()).unwrap();
    let wait_of = |c: &mut HlsClient| {
        loop {
            match c.poll() {
                Some(Action::Wait(wait)) => return wait,
                Some(_) => {}
                None => panic!("a wait is queued after a live playlist"),
            }
        }
    };
    assert_eq!(
        wait_of(&mut c),
        Duration::from_millis(2500),
        "last segment 2.5 s"
    );
    // Same playlist again: unchanged, the wait is half the Target Duration.
    c.on_playlist(first.as_bytes()).unwrap();
    assert_eq!(wait_of(&mut c), Duration::from_millis(2000), "half of 4 s");
    // A changed playlist again: the last segment's duration, 4 s.
    let changed = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:1\n\
                   #EXTINF:4.0,\nseg1.ts\n#EXTINF:2.5,\nseg2.ts\n#EXTINF:4.0,\nseg3.ts\n";
    c.on_playlist(changed.as_bytes()).unwrap();
    assert_eq!(
        wait_of(&mut c),
        Duration::from_millis(4000),
        "last segment 4 s"
    );
}
