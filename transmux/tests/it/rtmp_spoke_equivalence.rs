//! The RTMP spoke is FLV carried over an RTMP chunk stream (Adobe FLV v10.1
//! Annex E §E.4.2 / §E.4.3, Adobe RTMP 1.0 §5.3): an Audio/Video message body
//! IS an FLV tag body. So *both* packaging paths must reproduce the same
//! [`Media`] IR:
//!
//! - FLV: [`FlvMuxStage`] → bytes → [`FlvDemux`]
//! - RTMP: [`FlvMuxStage`] → tags → RTMP messages → chunks → [`RtmpDemux`]
//!
//! The IR alone cannot see a dropped script (`onMetaData`) message — the
//! FLV demuxer lifts no track from it — so the chunk stream is also decoded
//! back to its messages and compared against the FLV tags the FLV path
//! writes, which is the only thing that would notice.

use broadcast_core::Parse;
use rtmp_runtime::chunk::ChunkAssembler;
use rtmp_runtime::message::{ChunkSize, MessageTypeId, ProtocolControl};
use test_harness::collect::Collected as Media;
use transmux::{FlvMuxStage, RtmpMuxStage};

const FIXTURES: &[&str] = &["flv/av.flv", "flv/aac-7-1.flv"];

const FLV_TAG_AUDIO: u8 = 8;
const FLV_TAG_VIDEO: u8 = 9;

/// Chunk sizes the spoke must round-trip: the §5.3 default, sizes that make
/// small messages span several chunks (1, 192), a size larger than any message
/// (4096), a U16-sized chunk, and the largest size the chunk writer adopts.
const CHUNK_SIZES: &[usize] = &[
    1,
    128,
    192,
    4096,
    65_536,
    test_harness::rtmp_chunk_limits().max_chunk_size as usize,
];

fn track_summary(media: &Media) -> Vec<(String, usize, Vec<usize>)> {
    media
        .tracks
        .iter()
        .map(|t| {
            (
                format!("{:?}", t.spec.config),
                t.samples.len(),
                t.samples.iter().map(|s| s.data.len()).collect(),
            )
        })
        .collect()
}

/// `(tag type, timestamp, body)` for every tag an FLV byte stream carries,
/// walked with `rtmp-runtime`'s strict tag walker (no hand-rolled framing).
fn flv_tags(flv: &[u8]) -> Vec<(u8, u32, Vec<u8>)> {
    let header = <rtmp_runtime::flv::FlvHeader<'_> as Parse>::parse(flv).expect("FLV header");
    rtmp_runtime::flv::tags(flv, &header)
        .map(|tag| tag.map(|tag| (tag.tag_type.to_byte(), tag.timestamp, tag.body.to_vec())))
        .collect::<Result<Vec<_>, _>>()
        .expect("FLV tags walk")
}

/// The same tags as the RTMP messages the chunk stream must carry.
fn messages_of(tags: &[(u8, u32, Vec<u8>)]) -> Vec<(MessageTypeId, u32, Vec<u8>)> {
    tags.iter()
        .map(|(tag_type, timestamp, body)| {
            let message_type_id = match *tag_type {
                FLV_TAG_AUDIO => MessageTypeId::Audio,
                FLV_TAG_VIDEO => MessageTypeId::Video,
                _ => MessageTypeId::DataAmf0,
            };
            (message_type_id, *timestamp, body.clone())
        })
        .collect()
}

/// The FLV `TagType` of a script-data (`onMetaData`) tag (§E.4.1).
const FLV_TAG_SCRIPT: u8 = 18;
fn sample_bytes(media: &Media) -> Vec<Vec<Vec<u8>>> {
    media
        .tracks
        .iter()
        .map(|t| t.samples.iter().map(|s| s.data.to_vec()).collect())
        .collect()
}

/// The IR both spokes must reproduce. Taken from the fixture's own demux and
/// then put through one FLV mux/demux, because [`FlvMuxStage`] synthesises exactly
/// one `onMetaData` tag while a capture may carry several: the second demux
/// drops that script-only difference from the IR, so the comparison isolates
/// what the RTMP chunking round trip has to preserve.
fn normalised_media(bytes: &[u8]) -> Media {
    let media = test_harness::collect::media_from_flv(bytes).expect("fixture FLV → IR");
    let flv = crate::mux_bytes::mux_bytes(&mut FlvMuxStage::new(), &media);
    test_harness::collect::media_from_flv(&flv).expect("FLV → IR")
}

#[test]
fn the_rtmp_spoke_carries_the_same_media_as_the_flv_spoke() {
    for rel in FIXTURES {
        let bytes = test_fixtures::read(rel);
        let ground_truth = normalised_media(bytes.as_slice());
        assert!(
            !ground_truth.tracks.is_empty(),
            "{rel}: fixture must have at least one track"
        );
        let flv_bytes = crate::mux_bytes::mux_bytes(&mut FlvMuxStage::new(), &ground_truth);
        // A file's `onMetaData` states the stream's duration; a live RTMP
        // publish has none to state, so the script message's body is the live
        // body and everything else crosses unchanged (the media is what this
        // test compares).
        let tags = flv_tags(&flv_bytes);
        let specs: Vec<transmux::TrackSpec> =
            ground_truth.tracks.iter().map(|t| t.spec.clone()).collect();
        let live_meta = transmux::on_metadata_body(&specs, None, None, None).expect("live body");
        let mut expected: Vec<(MessageTypeId, u32, Vec<u8>)> =
            vec![(MessageTypeId::DataAmf0, 0, live_meta)];
        expected.extend(messages_of(
            &tags
                .into_iter()
                .filter(|(tag_type, ..)| *tag_type != FLV_TAG_SCRIPT)
                .collect::<Vec<_>>(),
        ));

        for &chunk_size in CHUNK_SIZES {
            let wire = crate::mux_bytes::mux_bytes(
                &mut RtmpMuxStage::with_chunk_size(chunk_size, test_harness::rtmp_chunk_limits()),
                &ground_truth,
            );
            assert!(
                !wire.is_empty(),
                "{rel}: the RTMP wire is non-empty at chunk size {chunk_size}"
            );
            let carried: Vec<(MessageTypeId, u32, Vec<u8>)> = {
                let mut assembler = ChunkAssembler::new(test_harness::rtmp_chunk_limits());
                assembler.feed(&wire);
                let mut out = Vec::new();
                while let Some(m) = assembler.next_message().unwrap_or_else(|e| {
                    panic!("{rel} at chunk size {chunk_size}: chunk stream: {e}")
                }) {
                    if m.message_type_id == MessageTypeId::SetChunkSize {
                        if let Some(ProtocolControl::SetChunkSize(size)) =
                            ProtocolControl::from_message(&m).expect("valid set chunk size")
                        {
                            assembler.compact();
                            assembler.set_chunk_size(size);
                        }
                        continue;
                    }
                    out.push((m.message_type_id, m.timestamp.millis(), m.payload));
                }
                out
            };
            assert_eq!(
                carried, expected,
                "{rel} at chunk size {chunk_size}: every FLV tag crosses as one message"
            );

            let rtmp_media = test_harness::collect::media_from_rtmp(&wire)
                .unwrap_or_else(|e| panic!("{rel} at chunk size {chunk_size}: RTMP → IR: {e}"));

            assert_eq!(
                track_summary(&rtmp_media),
                track_summary(&ground_truth),
                "{rel} at chunk size {chunk_size}: track/sample shape"
            );
            assert_eq!(
                sample_bytes(&rtmp_media),
                sample_bytes(&ground_truth),
                "{rel} at chunk size {chunk_size}: sample bytes"
            );
        }
    }
}

#[test]
fn the_default_chunk_size_is_the_rtmp_runtime_default() {
    assert_eq!(
        RtmpMuxStage::new(test_harness::rtmp_chunk_limits()).chunk_size,
        usize::try_from(rtmp_runtime::chunk::DEFAULT_CHUNK_SIZE.value())
            .expect("default chunk size fits"),
    );
}
/// The first message of a chunk stream, decoded incrementally (a Set Chunk
/// Size takes effect for the chunks that follow it within the same buffer).
fn first_message(wire: &[u8]) -> Option<rtmp_runtime::chunk::Message> {
    let mut assembler = ChunkAssembler::new(test_harness::rtmp_chunk_limits());
    assembler.feed(wire);
    assembler.next_message().expect("chunk stream parses")
}

#[test]
fn a_non_default_chunk_size_is_announced_in_band() {
    let bytes = test_fixtures::read(FIXTURES[0]);
    let media = normalised_media(bytes.as_slice());

    let wire = crate::mux_bytes::mux_bytes(
        &mut RtmpMuxStage::with_chunk_size(4096, test_harness::rtmp_chunk_limits()),
        &media,
    );
    let first = first_message(&wire).expect("a non-empty chunk stream");
    assert_eq!(
        first.message_type_id,
        MessageTypeId::SetChunkSize,
        "the stream opens by announcing its chunk size"
    );
    assert_eq!(
        ProtocolControl::from_message(&first).expect("valid protocol control"),
        Some(ProtocolControl::SetChunkSize(ChunkSize::new(4096).unwrap())),
        "the announced size is the one the muxer chunks at"
    );

    let default_wire = crate::mux_bytes::mux_bytes(
        &mut RtmpMuxStage::new(test_harness::rtmp_chunk_limits()),
        &media,
    );
    let default_first = first_message(&default_wire).expect("a non-empty chunk stream");
    assert_ne!(
        default_first.message_type_id,
        MessageTypeId::SetChunkSize,
        "at the §5.4.1 default there is nothing to announce"
    );
}

#[test]
fn the_largest_chunk_size_round_trips_through_the_demuxer() {
    let media = normalised_media(test_fixtures::read(FIXTURES[0]).as_slice());
    let wire = crate::mux_bytes::mux_bytes(
        &mut RtmpMuxStage::with_chunk_size(
            test_harness::rtmp_chunk_limits().max_chunk_size as usize,
            test_harness::rtmp_chunk_limits(),
        ),
        &media,
    );
    assert_eq!(
        ProtocolControl::from_message(&first_message(&wire).expect("a non-empty stream"))
            .expect("valid protocol control"),
        Some(ProtocolControl::SetChunkSize(
            ChunkSize::new(test_harness::rtmp_chunk_limits().max_chunk_size).unwrap()
        )),
        "the announced size is the maximum, not a clamped one"
    );
    let demuxed =
        test_harness::collect::media_from_rtmp(&wire).expect("a MAX_CHUNK_SIZE stream demuxes");
    assert_eq!(sample_bytes(&demuxed), sample_bytes(&media));
}

#[test]
fn a_chunk_size_above_the_maximum_is_rejected_not_announced() {
    let media = normalised_media(test_fixtures::read(FIXTURES[0]).as_slice());
    let too_large = test_harness::rtmp_chunk_limits().max_chunk_size as usize + 1;
    let err = crate::mux_bytes::mux_result(
        &mut RtmpMuxStage::with_chunk_size(too_large, test_harness::rtmp_chunk_limits()),
        &media,
    )
    .expect_err("a chunk size the writer would clamp must be an error");
    assert_eq!(
        err,
        transmux::rtmp::RtmpFlvError::ChunkSizeTooLarge { size: too_large }
    );
}

#[test]
fn a_zero_chunk_size_is_rejected() {
    let media = normalised_media(test_fixtures::read(FIXTURES[0]).as_slice());
    let err = crate::mux_bytes::mux_result(
        &mut RtmpMuxStage::with_chunk_size(0, test_harness::rtmp_chunk_limits()),
        &media,
    )
    .expect_err("a chunk size of 0 must be an error");
    assert_eq!(
        err,
        transmux::rtmp::RtmpFlvError::ChunkSizeTooLarge { size: 0 }
    );
}

/// The FLV tags [`FlvMuxStage`] wrote for `media`, walked with `rtmp-runtime`'s
/// strict tag walker (no hand-rolled framing here), as `(tag type, body)`.
fn flv_mux_tags(media: &Media) -> Vec<(u8, Vec<u8>)> {
    let flv = crate::mux_bytes::mux_bytes(&mut FlvMuxStage::new(), media);
    let header = <rtmp_runtime::flv::FlvHeader<'_> as Parse>::parse(&flv).expect("FLV header");
    rtmp_runtime::flv::tags(&flv, &header)
        .map(|tag| tag.map(|tag| (tag.tag_type.to_byte(), tag.body.to_vec())))
        .collect::<Result<Vec<_>, _>>()
        .expect("FLV tags walk")
}

/// Bytes of the coded sample [`media_with_video_sample`] carries: enough that
/// all three of the AVC config tag, the data tag and the sample tag stay short
/// of the probe's own size, so one extra byte is one extra message byte.
const MEDIUM_SAMPLE_LEN: usize = 1024;

/// The body length of the longest message for a [`MEDIUM_SAMPLE_LEN`] sample,
/// after checking the message grows byte for byte with the sample: `FlvMuxStage`
/// writes a fixed AVC config tag, a data tag and the one video tag, so only
/// the video tag tracks `sample_len`.
fn longest_message_at_medium_sample() -> usize {
    let small = largest_message_body(&media_with_video_sample(MEDIUM_SAMPLE_LEN));
    let larger = largest_message_body(&media_with_video_sample(MEDIUM_SAMPLE_LEN + 7));
    assert_eq!(
        larger - small,
        7,
        "the longest message grows byte for byte with the sample"
    );
    small
}

/// A [`Media`] carrying the fixture's AVC config and one video sample of
/// `sample_len` bytes.
fn media_with_video_sample(sample_len: usize) -> Media {
    let source = test_harness::collect::media_from_flv(test_fixtures::read(FIXTURES[0]).as_slice())
        .expect("fixture FLV → IR");
    let video = source
        .tracks
        .iter()
        .find(|t| matches!(t.config(), transmux::ir::CodecConfig::Avc { .. }))
        .expect("fixture carries a video track");
    let spec = video.spec.clone();
    let sample = transmux::Sample::new(vec![0u8; sample_len], Some(0), Some(0), None, true)
        .expect("valid timing");
    let track = test_harness::collect::CollectedTrack::new(spec.clone(), vec![sample]);
    Media::new(vec![track], spec.timescale)
}

/// The longest message body [`FlvMuxStage`] writes for one video sample of
/// `sample_len` bytes.
fn largest_message_body(media: &Media) -> usize {
    flv_mux_tags(media)
        .iter()
        .map(|(_, body)| body.len())
        .max()
        .expect("the FLV mux writes at least one tag")
}

#[test]
fn a_message_the_demuxer_would_reject_is_refused() {
    let max = test_harness::rtmp_chunk_limits().max_message_len as usize;
    let probe = longest_message_at_medium_sample();
    let at_max = media_with_video_sample(MEDIUM_SAMPLE_LEN + (max - probe));
    assert_eq!(
        largest_message_body(&at_max),
        max,
        "a body of exactly the limit"
    );
    let over = media_with_video_sample(MEDIUM_SAMPLE_LEN + (max - probe) + 1);
    assert_eq!(
        largest_message_body(&over),
        max + 1,
        "one byte over the limit"
    );

    let err = crate::mux_bytes::mux_result(
        &mut RtmpMuxStage::new(test_harness::rtmp_chunk_limits()),
        &over,
    )
    .expect_err("a message over MAX_MESSAGE_LEN must not be framed");
    assert_eq!(
        err,
        transmux::rtmp::RtmpFlvError::MessageTooLarge { len: max + 1, max }
    );
}

/// The messages an RTMP chunk stream carries, every Set Chunk Size applied in
/// turn (`(message type id, body length)`): a chunk stream can carry several
/// messages, so a whole-buffer demux is not how a receiver consumes it.
fn carried_messages(wire: &[u8]) -> Vec<(MessageTypeId, usize)> {
    let mut assembler = ChunkAssembler::new(test_harness::rtmp_chunk_limits());
    assembler.feed(wire);
    let mut out = Vec::new();
    while let Some(message) = assembler.next_message().expect("chunk stream parses") {
        if message.message_type_id == MessageTypeId::SetChunkSize {
            if let Some(ProtocolControl::SetChunkSize(size)) =
                ProtocolControl::from_message(&message).expect("valid set chunk size")
            {
                assembler.compact();
                assembler.set_chunk_size(size);
            }
            continue;
        }
        out.push((message.message_type_id, message.payload.len()));
    }
    out
}

#[test]
fn a_message_at_the_maximum_round_trips() {
    let max = test_harness::rtmp_chunk_limits().max_message_len as usize;
    let probe = longest_message_at_medium_sample();
    let media = media_with_video_sample(MEDIUM_SAMPLE_LEN + (max - probe));
    let expected = flv_mux_tags(&media);
    let wire = crate::mux_bytes::mux_bytes(
        &mut RtmpMuxStage::new(test_harness::rtmp_chunk_limits()),
        &media,
    );
    let video_len = expected
        .iter()
        .map(|(_, body)| body.len())
        .max()
        .expect("at least one tag");
    assert_eq!(video_len, max, "the video tag body is exactly the limit");
    // The file's `onMetaData` carries the duration a live publish has none of;
    // every media tag crosses at exactly its own length.
    let specs: Vec<transmux::TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let live_meta = transmux::on_metadata_body(&specs, None, None, None).expect("live body");
    let mut want: Vec<(MessageTypeId, usize)> = vec![(MessageTypeId::DataAmf0, live_meta.len())];
    want.extend(
        expected
            .iter()
            .filter(|(tag_type, _)| *tag_type != FLV_TAG_SCRIPT)
            .map(|(tag_type, body)| {
                let message_type_id = match *tag_type {
                    FLV_TAG_AUDIO => MessageTypeId::Audio,
                    FLV_TAG_VIDEO => MessageTypeId::Video,
                    _ => MessageTypeId::DataAmf0,
                };
                (message_type_id, body.len())
            }),
    );
    assert_eq!(
        carried_messages(&wire),
        want,
        "every media FLV tag crosses as one message at exactly its own length"
    );
}

#[test]
fn a_set_chunk_size_with_the_reserved_bit_set_is_rejected() {
    // RTMP 1.0 §5.4.1 requires the reserved top bit to be zero. rtmp-runtime
    // refuses the message (it does not mask the bit), so the demux fails loudly
    // instead of streaming on.
    let mut writer = rtmp_runtime::chunk::ChunkWriter::new();
    let wire = writer
        .write(&rtmp_runtime::chunk::Message {
            chunk_stream_id: rtmp_runtime::ids::ChunkStreamId::new(2),
            timestamp: rtmp_runtime::ids::Timestamp::ZERO,
            message_type_id: MessageTypeId::SetChunkSize,
            message_stream_id: rtmp_runtime::ids::MessageStreamId::new(0),
            payload: RESERVED_BIT_CHUNK_SIZE.to_be_bytes().to_vec(),
        })
        .expect("the chunk writer frames the hostile control message");
    assert!(matches!(
        test_harness::collect::media_from_rtmp(&wire),
        Err(transmux::rtmp::RtmpFlvError::Rtmp(
            rtmp_runtime::RtmpError::ChunkSizeOutOfRange { value }
        )) if value == RESERVED_BIT_CHUNK_SIZE
    ));
}

/// A Set Chunk Size of 4096 with the reserved top bit set.
const RESERVED_BIT_CHUNK_SIZE: u32 = 0x8000_1000;
