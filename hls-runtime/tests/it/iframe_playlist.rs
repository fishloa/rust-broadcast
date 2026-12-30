#![cfg(feature = "std")]
//! I-frame playlist rendering (P2a).

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Parse;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use broadcast_hls::MediaPlaylist;
use bytes::Bytes;
use hls_runtime::server::{
    BlockingQuery, DEFAULT_TRACK_ID, HlsOrigin, HlsOriginConfig, HlsRequest,
};
use isobmff::movie_fragment::MovieFragmentBox;
use media_plane::egress::{AwaitPolicy, EgressResponse, ServedEgress};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentEntry, SegmentWriter, Trunk};
use transmux::Container;
use transmux::pipeline::{
    CodecConfig, FragmentTrackData, TrackSpec, build_init_segment, build_media_segment,
};

use test_harness::values::nz;
fn trunk_with() -> (Arc<Trunk>, SegmentWriter) {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(64))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.segment_writer().expect("writer");
    (trunk, writer)
}

fn origin_fmp4() -> (Arc<Trunk>, HlsOrigin, SegmentWriter) {
    let (trunk, writer) = trunk_with();
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            Arc::clone(&trunk),
            core::time::Duration::from_secs(4),
            nz(4),
            7,
            test_harness::isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_low_latency(Duration::from_millis(500)),
    )
    .expect("origin");
    let init = test_fixtures::read("hls/cmaf-fmp4/init.mp4");
    origin.set_init(Bytes::from(init));
    (trunk, origin, writer)
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    test_fixtures::read(&format!("hls/cmaf-fmp4/{name}"))
}

fn patient() -> (Instant, AwaitPolicy) {
    (
        Instant::from_nanos(1),
        AwaitPolicy::new(Instant::from_nanos(60_000_000_000)),
    )
}

fn playlist_text(origin: &HlsOrigin) -> String {
    let (now, policy) = patient();
    match origin.resolve(
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
        now,
        policy,
    ) {
        EgressResponse::Ready {
            body: hls_runtime::server::HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected playlist, got {other:?}"),
    }
}

fn iframe_playlist_text(origin: &HlsOrigin) -> EgressResponse<hls_runtime::server::HlsBody> {
    let (now, policy) = patient();
    origin.resolve(
        HlsRequest::IFramePlaylist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
            media_playlist_name: "media.m3u8".to_string(),
        },
        now,
        policy,
    )
}

fn find_moof_offset(bytes: &[u8]) -> Option<usize> {
    isobmff::BoxIter::clamped(bytes)
        .filter_map(|b| b.ok())
        .find(|b| b.header.box_type.is(b"moof"))
        .map(|b| b.start)
}

fn find_mdat_payload_start(bytes: &[u8], sample_start: usize) -> Option<usize> {
    isobmff::BoxIter::clamped(bytes)
        .filter_map(|b| b.ok())
        .filter(|b| b.header.box_type.is(b"mdat"))
        .find(|b| (b.payload_start()..b.end).contains(&sample_start))
        .map(|b| b.payload_start())
}

#[test]
fn iframe_geometry_oracle() {
    let (trunk, origin, writer) = origin_fmp4();
    let mut seg_bytes_list = Vec::new();
    for i in 0..3u32 {
        let bytes = fixture_bytes(&format!("index{i}.m4s"));
        seg_bytes_list.push(bytes.clone());
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(bytes),
                SegmentSeq::new(i + 1),
                Duration::from_secs(1),
                Instant::from_nanos(0),
                false,
            ))
            .expect("publish");
    }
    let _ = trunk;

    let text = match iframe_playlist_text(&origin) {
        EgressResponse::Ready {
            body: hls_runtime::server::HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected iframe playlist, got {other:?}"),
    };
    let parsed =
        MediaPlaylist::parse(&text, &test_harness::limits::hls()).expect("parse iframe playlist");

    for (idx, ps) in parsed.segments.iter().enumerate() {
        let len = ps.byte_range.as_ref().expect("byterange").length;
        let uri = ps.uri.clone();
        // resolve resource bytes
        let (now, policy) = patient();
        let res = origin.resolve(HlsRequest::Resource { name: uri.clone() }, now, policy);
        let body_bytes = match res {
            EgressResponse::Ready {
                body: hls_runtime::server::HlsBody::Resource(b),
                ..
            } => b,
            other => panic!("expected resource, got {other:?}"),
        };
        let seg_bytes = &seg_bytes_list[idx];
        assert_eq!(&body_bytes[..len as usize], &seg_bytes[..len as usize]);

        // sample_ranges over FULL segment
        let moof_off = find_moof_offset(seg_bytes).expect("moof");
        let rest = &seg_bytes[moof_off..];
        let header = isobmff::box_types::BoxHeader::parse(rest).expect("box header");
        let hdr_sz = header.header_size();
        let total = usize::try_from(header.size).expect("size");
        let body = &seg_bytes[moof_off + hdr_sz..moof_off + total];
        let moof = MovieFragmentBox::parse_body_budgeted(body, &mut {
            test_harness::isobmff_limits().max_zero_width_trun_samples
        })
        .expect("moof parse");
        let mdats = isobmff::frag_offsets::mdat_ranges(seg_bytes);
        let samples = isobmff::frag_offsets::sample_ranges_in(
            moof_off as u64,
            &moof,
            TrackId::new(1),
            &mdats,
            isobmff::frag_offsets::sample_bytes_budget(seg_bytes.len() as u64),
        )
        .expect("sample ranges");
        assert!(!samples.is_empty());
        let s0 = samples[0];
        assert_eq!(s0.flags & (1 << 16), 0, "sample 0 must be sync");
        let start = usize::try_from(s0.start).expect("sample start");
        let end = usize::try_from(s0.end).expect("sample end");
        let mdat_start = find_mdat_payload_start(seg_bytes, start).expect("mdat");
        assert_eq!(
            start, mdat_start,
            "sample 0 must start at mdat payload start"
        );
        assert_eq!(
            len as usize, end,
            "iframe_len must equal end of first video sample"
        );

        // Mp4Demux first video sample equals those bytes
        let full = [fixture_bytes("init.mp4"), seg_bytes.clone()].concat();
        let media = test_harness::collect::media_from_mp4(
            &full,
            test_harness::collect::CollectMode::Seekable,
        )
        .expect("demux");
        let video = media
            .tracks
            .iter()
            .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
            .expect("video track");
        assert_eq!(video.samples[0].data.as_ref(), &seg_bytes[start..end]);
    }
}

#[test]
fn iframe_playlist_text_shape() {
    let (_trunk, origin, writer) = origin_fmp4();
    for i in 0..6u32 {
        let bytes = fixture_bytes("index0.m4s");
        let discontinuous = i == 0;
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(bytes),
                SegmentSeq::new(i + 1),
                Duration::from_secs(1),
                Instant::from_nanos(0),
                discontinuous,
            ))
            .expect("publish");
    }
    let media_text = playlist_text(&origin);
    let iframe_text = match iframe_playlist_text(&origin) {
        EgressResponse::Ready {
            body: hls_runtime::server::HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected iframe playlist, got {other:?}"),
    };
    let pm = MediaPlaylist::parse(&media_text, &test_harness::limits::hls()).expect("parse media");
    let pi =
        MediaPlaylist::parse(&iframe_text, &test_harness::limits::hls()).expect("parse iframe");
    assert!(pi.iframes_only);
    assert_eq!(pi.target_duration, pm.target_duration);
    assert_eq!(pi.msn, pm.msn);
    assert_eq!(pi.discontinuity_sequence, pm.discontinuity_sequence);
    for seg in &pi.segments {
        let br = seg.byte_range.as_ref().expect("byterange");
        assert_eq!(br.offset, Some(0));
        assert!(seg.map.is_some());
        assert!(seg.parts.is_empty());
    }
    // version >= 5
    assert!(pi.version >= 5, "version {} < 5", pi.version);
    // durations equal
    for (a, b) in pi.segments.iter().zip(
        pm.segments
            .iter()
            .skip(pm.segments.len().saturating_sub(pi.segments.len())),
    ) {
        assert_eq!(a.duration, b.duration);
    }
}

#[test]
fn iframe_audio_first_leading_skipped() {
    // Build an audio-first segment from real samples.
    let Some(data) = test_fixtures::require_bytes("ts/h264-aac.ts", "iframe") else {
        return;
    };
    let media = test_harness::collect::media_from_ts(&data).expect("demux");
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let init = build_init_segment(&specs, media.movie_timescale).expect("init");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
        .expect("audio");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
        .expect("video");
    let samples_n = 5usize.min(video.samples.len()).min(audio.samples.len());
    let frags = vec![
        FragmentTrackData::new(
            audio.track_id(),
            audio.start_decode_time,
            &audio.samples[..samples_n],
        ),
        FragmentTrackData::new(
            video.track_id(),
            video.start_decode_time,
            &video.samples[..samples_n],
        ),
    ];
    let seg_bytes = build_media_segment(1, &frags).expect("segment");

    let (trunk, origin, writer) = origin_fmp4();
    origin.set_init(Bytes::from(init.clone()));
    // leading audio-first segment
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(seg_bytes.clone()),
            SegmentSeq::new(1),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    // followed by a normal fixture segment
    let normal = fixture_bytes("index0.m4s");
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(normal),
            SegmentSeq::new(2),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    let _ = trunk;
    // playlist available (leading None skipped)
    let text = match iframe_playlist_text(&origin) {
        EgressResponse::Ready {
            body: hls_runtime::server::HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected iframe playlist, got {other:?}"),
    };
    let parsed = MediaPlaylist::parse(&text, &test_harness::limits::hls()).expect("parse");
    assert_eq!(parsed.segments.len(), 1);
    // EXT-X-MEDIA-SEQUENCE is the public MSN of the first ENTRY (sequence 2), not of the
    // first window segment (sequence 1, skipped): the media playlist lists both, so the
    // I-frame playlist's sequence is the media playlist's plus one.
    let media = MediaPlaylist::parse(&playlist_text(&origin), &test_harness::limits::hls())
        .expect("media parse");
    assert_eq!(media.segments.len(), 2);
    assert_eq!(
        parsed.msn,
        broadcast_hls::MediaSequence::new(media.msn.value() + 1)
    );
}

#[test]
fn iframe_audio_first_after_entry_not_found() {
    let Some(data) = test_fixtures::require_bytes("ts/h264-aac.ts", "iframe") else {
        return;
    };
    let media = test_harness::collect::media_from_ts(&data).expect("demux");
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let init = build_init_segment(&specs, media.movie_timescale).expect("init");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
        .expect("audio");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
        .expect("video");
    let samples_n = 5usize.min(video.samples.len()).min(audio.samples.len());
    let frags = vec![
        FragmentTrackData::new(
            audio.track_id(),
            audio.start_decode_time,
            &audio.samples[..samples_n],
        ),
        FragmentTrackData::new(
            video.track_id(),
            video.start_decode_time,
            &video.samples[..samples_n],
        ),
    ];
    let seg_bytes = build_media_segment(2, &frags).expect("segment");

    let (_trunk, origin, writer) = origin_fmp4();
    origin.set_init(Bytes::from(init));
    // entry first
    let normal = fixture_bytes("index0.m4s");
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(normal),
            SegmentSeq::new(1),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    // audio-first after entry
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(seg_bytes),
            SegmentSeq::new(2),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    assert_eq!(iframe_playlist_text(&origin), EgressResponse::NotFound);
}

/// A segment without any picture after the first entry (the time of a video
/// gap, #5267) is an entry without an I-frame, and the playlist stays.
#[test]
fn iframe_segment_without_pictures_after_entry_is_a_gap() {
    let Some(data) = test_fixtures::require_bytes("ts/h264-aac.ts", "iframe") else {
        return;
    };
    let media = test_harness::collect::media_from_ts(&data).expect("demux");
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let init = build_init_segment(&specs, media.movie_timescale).expect("init");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
        .expect("audio");
    let frags = vec![FragmentTrackData::new(
        audio.track_id(),
        audio.start_decode_time,
        &audio.samples[..5usize.min(audio.samples.len())],
    )];
    let sound_only = build_media_segment(2, &frags).expect("segment");

    let (_trunk, origin, writer) = origin_fmp4();
    origin.set_init(Bytes::from(init));
    let normal = fixture_bytes("index0.m4s");
    let segments = [normal.clone(), sound_only, Vec::new(), normal];
    for (seq, bytes) in (1u32..).zip(segments) {
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(bytes),
                SegmentSeq::new(seq),
                Duration::from_secs(1),
                Instant::from_nanos(0),
                false,
            ))
            .expect("publish");
    }
    let EgressResponse::Ready {
        body: hls_runtime::server::HlsBody::Playlist(text),
        ..
    } = iframe_playlist_text(&origin)
    else {
        panic!("the I-frame playlist is gone");
    };
    let parsed = MediaPlaylist::parse(&text, &test_harness::limits::hls()).expect("parse");
    let gaps: Vec<bool> = parsed.segments.iter().map(|s| s.gap).collect();
    assert_eq!(gaps, [false, true, true, false], "{text}");
    let ranges: Vec<bool> = parsed
        .segments
        .iter()
        .map(|s| s.byte_range.is_some())
        .collect();
    assert_eq!(ranges, [true, false, false, true], "{text}");
}

/// Segments without bytes in a row, first or last in the window: the
/// I-frame playlist keeps every segment after its first entry, marks the
/// same ones `EXT-X-GAP` as the media playlist, keeps each segment's own
/// sequence number (leading empty segments are dropped, as leading segments
/// without an I-frame are), and offers no byte range for them.
#[test]
fn iframe_playlist_keeps_every_empty_segment_as_a_gap() {
    let patterns: [&[bool]; 4] = [
        &[false, true, false],
        &[false, true, true, false],
        &[true, false, false],
        &[false, false, true, true],
    ];
    for pattern in patterns {
        let (_trunk, origin, writer) = origin_fmp4();
        for (seq, empty) in (1u32..).zip(pattern) {
            let bytes = if *empty {
                Vec::new()
            } else {
                fixture_bytes("index0.m4s")
            };
            writer
                .publish_segment(SegmentEntry::new(
                    Bytes::from(bytes),
                    SegmentSeq::new(seq),
                    Duration::from_secs(1),
                    Instant::from_nanos(0),
                    false,
                ))
                .expect("publish");
        }
        let EgressResponse::Ready {
            body: hls_runtime::server::HlsBody::Playlist(text),
            ..
        } = iframe_playlist_text(&origin)
        else {
            panic!("the I-frame playlist is gone for {pattern:?}");
        };
        let parsed = MediaPlaylist::parse(&text, &test_harness::limits::hls()).expect("parse");
        let media = MediaPlaylist::parse(&playlist_text(&origin), &test_harness::limits::hls())
            .expect("parse");
        let leading = pattern.iter().take_while(|empty| **empty).count();
        let gaps: Vec<bool> = parsed.segments.iter().map(|s| s.gap).collect();
        assert_eq!(gaps, pattern[leading..], "{text}");
        assert_eq!(
            parsed.msn.value(),
            media.msn.value() + leading as u64,
            "{text}"
        );
        for ((offset, segment), empty) in
            parsed.segments.iter().enumerate().zip(&pattern[leading..])
        {
            let number = parsed.msn.value() + offset as u64;
            assert!(segment.uri.contains(&format!("-{number}.")), "{text}");
            assert_eq!(segment.byte_range.is_none(), *empty, "{text}");
            assert_eq!(segment.duration.get(), 1.0, "{text}");
        }
    }
}

#[test]
fn iframe_nonsync_first_video_leading_skipped() {
    let Some(data) = test_fixtures::require_bytes("ts/h264-aac.ts", "iframe") else {
        return;
    };
    let media = test_harness::collect::media_from_ts(&data).expect("demux");
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let init = build_init_segment(&specs, media.movie_timescale).expect("init");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
        .expect("video");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
        .expect("audio");
    // start at a non-key sample
    let start = video
        .samples
        .iter()
        .position(|s| !s.flags.is_sync)
        .unwrap_or(1);
    let samples_n = 5usize;
    let end = (start + samples_n).min(video.samples.len());
    let frags = vec![
        FragmentTrackData::new(
            video.track_id(),
            video.start_decode_time,
            &video.samples[start..end],
        ),
        FragmentTrackData::new(
            audio.track_id(),
            audio.start_decode_time,
            &audio.samples[..samples_n.min(audio.samples.len())],
        ),
    ];
    let seg_bytes = build_media_segment(3, &frags).expect("segment");

    let (_trunk, origin, writer) = origin_fmp4();
    origin.set_init(Bytes::from(init));
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(seg_bytes),
            SegmentSeq::new(1),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    let normal = fixture_bytes("index0.m4s");
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(normal),
            SegmentSeq::new(2),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    let text = match iframe_playlist_text(&origin) {
        EgressResponse::Ready {
            body: hls_runtime::server::HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected iframe playlist, got {other:?}"),
    };
    let parsed = MediaPlaylist::parse(&text, &test_harness::limits::hls()).expect("parse");
    assert_eq!(parsed.segments.len(), 1);
}

#[test]
fn iframe_nonsync_first_video_after_entry_not_found() {
    let Some(data) = test_fixtures::require_bytes("ts/h264-aac.ts", "iframe") else {
        return;
    };
    let media = test_harness::collect::media_from_ts(&data).expect("demux");
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let init = build_init_segment(&specs, media.movie_timescale).expect("init");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
        .expect("video");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
        .expect("audio");
    let start = video
        .samples
        .iter()
        .position(|s| !s.flags.is_sync)
        .unwrap_or(1);
    let samples_n = 5usize;
    let end = (start + samples_n).min(video.samples.len());
    let frags = vec![
        FragmentTrackData::new(
            video.track_id(),
            video.start_decode_time,
            &video.samples[start..end],
        ),
        FragmentTrackData::new(
            audio.track_id(),
            audio.start_decode_time,
            &audio.samples[..samples_n.min(audio.samples.len())],
        ),
    ];
    let seg_bytes = build_media_segment(4, &frags).expect("segment");

    let (_trunk, origin, writer) = origin_fmp4();
    origin.set_init(Bytes::from(init));
    let normal = fixture_bytes("index0.m4s");
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(normal),
            SegmentSeq::new(1),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(seg_bytes),
            SegmentSeq::new(2),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    assert_eq!(iframe_playlist_text(&origin), EgressResponse::NotFound);
}

#[test]
fn iframe_part_without_msn_is_bad_request() {
    let (_trunk, origin, writer) = origin_fmp4();
    let bytes = fixture_bytes("index0.m4s");
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(bytes),
            SegmentSeq::new(1),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    let (now, policy) = patient();
    let resp = origin.resolve(
        HlsRequest::IFramePlaylist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery {
                hls_msn: None,
                hls_part: Some(0),
                hls_skip: None,
                hls_primary: None,
            },
            media_playlist_name: "media.m3u8".to_string(),
        },
        now,
        policy,
    );
    assert!(matches!(resp, EgressResponse::BadRequest { .. }));
}

#[test]
fn iframe_msn_with_part_is_served() {
    let (_trunk, origin, writer) = origin_fmp4();
    let bytes = fixture_bytes("index0.m4s");
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(bytes),
            SegmentSeq::new(1),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    let (now, policy) = patient();
    let resp = origin.resolve(
        HlsRequest::IFramePlaylist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery {
                hls_msn: Some(1),
                hls_part: Some(0),
                hls_skip: None,
                hls_primary: None,
            },
            media_playlist_name: "media.m3u8".to_string(),
        },
        now,
        policy,
    );
    assert!(matches!(resp, EgressResponse::Ready { .. }));
}

#[test]
fn iframe_ts_origin_not_found() {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(64))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.segment_writer().expect("writer");
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            trunk,
            core::time::Duration::from_secs(4),
            nz(4),
            7,
            test_harness::isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_container(Container::MpegTs),
    )
    .expect("origin");
    let bytes = fixture_bytes("index0.m4s");
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(bytes),
            SegmentSeq::new(1),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    assert_eq!(iframe_playlist_text(&origin), EgressResponse::NotFound);
}

#[test]
fn iframe_audio_only_not_found() {
    let (trunk, writer) = trunk_with();
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            trunk,
            core::time::Duration::from_secs(4),
            nz(4),
            7,
            test_harness::isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_low_latency(Duration::from_millis(500)),
    )
    .expect("origin");
    // no track specs -> no video track
    origin.set_track_specs(&[]).unwrap();
    let bytes = vec![0u8; 8];
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(bytes),
            SegmentSeq::new(1),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    assert_eq!(iframe_playlist_text(&origin), EgressResponse::NotFound);
}

#[test]
fn iframe_rendition_report_uses_configured_media_playlist_name() {
    let (trunk, origin, writer) = origin_fmp4();
    for i in 0..3u32 {
        let bytes = fixture_bytes(&format!("index{i}.m4s"));
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(bytes),
                SegmentSeq::new(i + 1),
                Duration::from_secs(1),
                Instant::from_nanos(0),
                false,
            ))
            .expect("publish");
    }
    let _ = trunk;

    let text = match origin.resolve(
        HlsRequest::IFramePlaylist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
            media_playlist_name: "live/main.m3u8".to_string(),
        },
        patient().0,
        patient().1,
    ) {
        EgressResponse::Ready {
            body: hls_runtime::server::HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected iframe playlist, got {other:?}"),
    };
    assert!(
        text.contains("#EXT-X-RENDITION-REPORT:URI=\"live/main.m3u8\""),
        "playlist: {text}"
    );
}

#[test]
fn iframe_rendition_report_defaults_to_media_m3u8() {
    let (trunk, origin, writer) = origin_fmp4();
    for i in 0..3u32 {
        let bytes = fixture_bytes(&format!("index{i}.m4s"));
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(bytes),
                SegmentSeq::new(i + 1),
                Duration::from_secs(1),
                Instant::from_nanos(0),
                false,
            ))
            .expect("publish");
    }
    let _ = trunk;

    let text = match origin.resolve(
        HlsRequest::IFramePlaylist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
            media_playlist_name: "media.m3u8".to_string(),
        },
        patient().0,
        patient().1,
    ) {
        EgressResponse::Ready {
            body: hls_runtime::server::HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected iframe playlist, got {other:?}"),
    };
    assert!(
        text.contains("#EXT-X-RENDITION-REPORT:URI=\"media.m3u8\""),
        "playlist: {text}"
    );
}

#[test]
fn a_bare_msn_iframe_reload_waits_for_a_segment_the_window_holds() {
    let (trunk, writer) = trunk_with();
    let publish = |seq: u32| {
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(fixture_bytes("index0.m4s")),
                SegmentSeq::new(seq),
                Duration::from_secs(1),
                Instant::from_nanos(0),
                false,
            ))
            .expect("publish");
    };
    publish(1);
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            Arc::clone(&trunk),
            core::time::Duration::from_secs(4),
            nz(4),
            7,
            test_harness::isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000),
    )
    .expect("origin");
    origin.set_init(Bytes::from(fixture_bytes("init.mp4")));
    let reload = |msn: u64| {
        let (now, policy) = patient();
        origin.resolve(
            HlsRequest::IFramePlaylist {
                track_id: DEFAULT_TRACK_ID,
                query: BlockingQuery {
                    hls_msn: Some(msn),
                    ..BlockingQuery::default()
                },
                media_playlist_name: "media.m3u8".to_string(),
            },
            now,
            policy,
        )
    };
    let before = reload(1);
    assert!(
        matches!(before, EgressResponse::Await { .. }),
        "segment 1 predates the origin: {before:?}"
    );
    publish(2);
    let after = reload(2);
    assert!(matches!(after, EgressResponse::Ready { .. }), "{after:?}");
}
