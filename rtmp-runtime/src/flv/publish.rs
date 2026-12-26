//! The publish opening sequence: the messages a publisher sends before its
//! first frame (Adobe RTMP 1.0 §7.1.2, §7.1.4, §7.1.5; Adobe FLV v10.1
//! Annex E §E.4.1–§E.4.3).
//!
//! A decoder cannot start on frame data alone: it needs the stream description
//! (`@setDataFrame`/`onMetaData`) and each track's decoder configuration
//! (`avcC` for AVC, the `AudioSpecificConfig` for AAC) first. [`publish_open`]
//! is that ordered plan; [`write`](PublishMessage::write) turns one message
//! into the connection's wire bytes through the session's own chunk writer,
//! and the caller writes them in order. No socket, no clock.

use alloc::vec::Vec;

use crate::RtmpError;
use crate::chunk::Message;
use crate::flv::{
    AacPacketType, AudioFourCc, AudioPacketType, AudioTagHeader, AvMultitrackType, AvcPacketType,
    CodecId, ExAudioTag, ExAudioTrack, ExTrackId, ExTracks, ExVideoBody, ExVideoTag, ExVideoTrack,
    FrameType, OnMetadata, SoundFormat, SoundRate, SoundSize, VideoFourCc, VideoPacketType,
    VideoTagHeader,
};
use crate::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use crate::message::MessageTypeId;
use broadcast_core::Serialize;

/// One track a publish describes, as the opening messages state it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PublishTrack {
    /// An AVC video track: coded size and its `avcC`.
    Video {
        /// Coded picture width in pixels.
        width: u16,
        /// Coded picture height in pixels.
        height: u16,
        /// The `AVCDecoderConfigurationRecord` (`avcC`) bytes.
        avc_config: Vec<u8>,
    },
    /// An AAC audio track: its sample rate, channel count and its
    /// `AudioSpecificConfig`.
    Audio {
        /// Sample rate in Hz, as an `onMetaData` `audiosamplerate` states it.
        sample_rate: u32,
        /// Channel count; two or more is sent as `stereo`.
        channel_count: u16,
        /// The raw `AudioSpecificConfig` bytes.
        asc: Vec<u8>,
    },
    /// An MP3 audio track in the legacy layout (`SoundFormat` 2, Annex E
    /// §E.4.2): its sample rate and channel count; MP3 frames describe
    /// themselves, so it opens with no sequence header.
    Mp3 {
        /// Sample rate in Hz.
        sample_rate: u32,
        /// Channel count.
        channel_count: u16,
    },
    /// An Enhanced RTMP video track (E-RTMP v2 "Enhanced Video"): its codec
    /// FourCC, coded size and the configuration record its `SequenceStart`
    /// carries.
    EnhancedVideo {
        /// The codec.
        fourcc: VideoFourCc,
        /// Coded picture width in pixels.
        width: u16,
        /// Coded picture height in pixels.
        height: u16,
        /// The codec's configuration record (`hvcC`, `av1C`, `vpcC`, ...).
        config: Vec<u8>,
    },
    /// An Enhanced RTMP audio track (E-RTMP v2 "Enhanced Audio"): its codec
    /// FourCC, sample rate, channel count and the configuration its
    /// `SequenceStart` carries (none for AC-3, E-AC-3 and MP3, whose frames
    /// describe themselves).
    EnhancedAudio {
        /// The codec.
        fourcc: AudioFourCc,
        /// Sample rate in Hz.
        sample_rate: u32,
        /// Channel count.
        channel_count: u16,
        /// The codec's configuration (`OpusHead`, `fLaC` + STREAMINFO, the
        /// AAC `AudioSpecificConfig`), empty when the codec has none.
        config: Vec<u8>,
    },
}

impl PublishTrack {
    /// Whether this is a video track.
    #[must_use]
    pub fn is_video(&self) -> bool {
        matches!(self, Self::Video { .. } | Self::EnhancedVideo { .. })
    }

    /// Whether this track opens in the legacy Annex E layout when it is the
    /// first of its media type (AVC and AAC).
    #[must_use]
    pub fn is_legacy(&self) -> bool {
        matches!(
            self,
            Self::Video { .. } | Self::Audio { .. } | Self::Mp3 { .. }
        )
    }

    /// The FourCC an E-RTMP message of this track names (`avc1`/`mp4a` for
    /// AVC/AAC), and whether it is a video codec.
    #[must_use]
    pub fn fourcc_bytes(&self) -> ([u8; FOURCC_LEN], bool) {
        match self.fourcc_and_record().0 {
            Ok(video) => (video.to_bytes(), true),
            Err(audio) => (audio.to_bytes(), false),
        }
    }

    /// The FourCC and configuration record this track opens an E-RTMP
    /// multitrack message with (a legacy AVC/AAC track uses `avc1`/`mp4a`),
    /// as a video or an audio codec.
    fn fourcc_and_record(&self) -> (Result<VideoFourCc, AudioFourCc>, &[u8]) {
        match self {
            Self::Video { avc_config, .. } => (Ok(VideoFourCc::Avc), avc_config),
            Self::EnhancedVideo { fourcc, config, .. } => (Ok(*fourcc), config),
            Self::Audio { asc, .. } => (Err(AudioFourCc::Aac), asc),
            Self::Mp3 { .. } => (Err(AudioFourCc::Mp3), &[]),
            Self::EnhancedAudio { fourcc, config, .. } => (Err(*fourcc), config),
        }
    }

    /// The `Metadata` video message carrying `info` for this track as track
    /// `track_id` ("Metadata Frame"), `None` for an audio track.
    fn color_info_message(
        &self,
        track_id: ExTrackId,
        info: &crate::flv::ColorInfo,
    ) -> Result<Option<Vec<u8>>, RtmpError> {
        let (Ok(fourcc), _) = self.fourcc_and_record() else {
            return Ok(None);
        };
        let mut body = Vec::new();
        for value in info.to_values() {
            body.extend_from_slice(&value.try_to_bytes()?);
        }
        let track = ExVideoTrack::new(fourcc, &body).with_track_id(track_id);
        let tag = if track_id == ExTrackId::DEFAULT {
            ExVideoTag::single(FrameType::VideoInfo, VideoPacketType::Metadata, track)
        } else {
            // A `Multitrack` message's packet type is `Multitrack`; a
            // `VideoInfo` frame type with it reads as a command frame, so the
            // ignored FrameType of a `Metadata` frame is a keyframe here ("the
            // FrameType flags ... should be ignored").
            ExVideoTag::new(
                FrameType::Keyframe,
                VideoPacketType::Metadata,
                ExVideoBody::Tracks(ExTracks::Multitrack {
                    multitrack_type: AvMultitrackType::OneTrack,
                    tracks: alloc::vec![track],
                }),
            )
        };
        Ok(Some(tag.try_to_bytes()?))
    }

    /// This track's decoder-configuration tag body at timestamp 0 as the
    /// track `track_id` of its media type, or none for a codec whose frames
    /// carry their own configuration. Track 0 is the single-track form; any
    /// other is an E-RTMP `OneTrack` multitrack message ("Multitrack
    /// Streaming via Enhanced RTMP").
    fn sequence_header(
        &self,
        track_id: ExTrackId,
    ) -> Result<Option<(MessageTypeId, Vec<u8>)>, RtmpError> {
        if track_id != ExTrackId::DEFAULT {
            let (codec, record) = self.fourcc_and_record();
            return match codec {
                Ok(fourcc) => {
                    let tag = ExVideoTag::new(
                        FrameType::Keyframe,
                        VideoPacketType::SequenceStart,
                        ExVideoBody::Tracks(ExTracks::Multitrack {
                            multitrack_type: AvMultitrackType::OneTrack,
                            tracks: alloc::vec![
                                ExVideoTrack::new(fourcc, record).with_track_id(track_id)
                            ],
                        }),
                    );
                    Ok(Some((MessageTypeId::Video, tag.try_to_bytes()?)))
                }
                Err(_) if record.is_empty() => Ok(None),
                Err(fourcc) => {
                    let tag = ExAudioTag::new(
                        AudioPacketType::SequenceStart,
                        ExTracks::Multitrack {
                            multitrack_type: AvMultitrackType::OneTrack,
                            tracks: alloc::vec![
                                ExAudioTrack::new(fourcc, record).with_track_id(track_id)
                            ],
                        },
                    );
                    Ok(Some((MessageTypeId::Audio, tag.try_to_bytes()?)))
                }
            };
        }
        match self {
            Self::Video { avc_config, .. } => {
                let mut header = VideoTagHeader::new(
                    FrameType::Keyframe,
                    CodecId::Avc,
                    Some(AvcPacketType::SequenceHeader),
                    Some(0),
                );
                header.data = avc_config;
                Ok(Some((MessageTypeId::Video, header.to_bytes()?)))
            }
            Self::Audio {
                channel_count, asc, ..
            } => {
                let mut header = AudioTagHeader::new(
                    SoundFormat::Aac,
                    SoundRate::Khz44,
                    SoundSize::Bits16,
                    AudioTagHeader::sound_type_for_channels(*channel_count),
                    Some(AacPacketType::SequenceHeader),
                );
                header.data = asc;
                Ok(Some((MessageTypeId::Audio, header.to_bytes()?)))
            }
            Self::EnhancedVideo { fourcc, config, .. } => {
                let tag = ExVideoTag::single(
                    FrameType::Keyframe,
                    VideoPacketType::SequenceStart,
                    ExVideoTrack::new(*fourcc, config),
                );
                Ok(Some((MessageTypeId::Video, tag.try_to_bytes()?)))
            }
            Self::Mp3 { .. } => Ok(None),
            Self::EnhancedAudio { fourcc, config, .. } => {
                if config.is_empty() {
                    return Ok(None);
                }
                let tag = ExAudioTag::single(
                    AudioPacketType::SequenceStart,
                    ExAudioTrack::new(*fourcc, config),
                );
                Ok(Some((MessageTypeId::Audio, tag.try_to_bytes()?)))
            }
        }
    }
}

/// The ordered messages a publisher sends between `publish` and its first
/// frame: the `@setDataFrame`/`onMetaData` stream description, then every
/// track's sequence header, each at timestamp 0.
///
/// The metadata message states [`OnMetadata`]'s properties in the publisher's
/// RTMP form ([`OnMetadata::publish_body`]), where an FLV file writes
/// [`OnMetadata::script_body`]; a live stream gives
/// no duration, because there is no length to claim.
///
/// # Errors
/// [`RtmpError::Malformed`] when `tracks` holds no track, and
/// [`RtmpError::FieldOverflow`] when a property key
/// exceeds its AMF0 length prefix.
pub fn publish_open(tracks: &[PublishTrack]) -> Result<Vec<PublishMessage>, RtmpError> {
    publish_open_with_color(tracks, &[])
}

/// [`publish_open`], each video track followed by the `Metadata` frame of
/// its `colorInfo` when `colors` (indexed like `tracks`; a missing entry is
/// none) states one: "the metadata MUST be sent prior to the video sequence
/// [...] that it affects" ("Metadata Frame"), so it goes out before the
/// first frame. The message is a [`PublishMessage::SequenceHeader`] of the
/// video type, the one shape a message before the first frame takes.
///
/// # Errors
/// As [`publish_open`].
pub fn publish_open_with_color(
    tracks: &[PublishTrack],
    colors: &[Option<crate::flv::ColorInfo>],
) -> Result<Vec<PublishMessage>, RtmpError> {
    let metadata = OnMetadata::new(tracks, None)?;
    let mut plan = Vec::with_capacity(tracks.len() + 1);
    plan.push(PublishMessage::Metadata(metadata.publish_body()?));
    for (index, (track, track_id)) in tracks.iter().zip(track_ids(tracks)).enumerate() {
        if let Some((message_type_id, body)) = track.sequence_header(track_id)? {
            plan.push(PublishMessage::SequenceHeader {
                message_type_id,
                body,
            });
        }
        if let Some(Some(info)) = colors.get(index)
            && let Some(body) = track.color_info_message(track_id, info)?
        {
            plan.push(PublishMessage::SequenceHeader {
                message_type_id: MessageTypeId::Video,
                body,
            });
        }
    }
    Ok(plan)
}

/// The multitrack id of each of `tracks`: the n-th track of a media type is
/// track n - 1, so the first video and the first audio track are the
/// default tracks ("Multitrack Media Message Guidelines").
#[must_use]
pub fn track_ids(tracks: &[PublishTrack]) -> Vec<ExTrackId> {
    let (mut video, mut audio) = (0u8, 0u8);
    tracks
        .iter()
        .map(|track| {
            let next = if track.is_video() {
                &mut video
            } else {
                &mut audio
            };
            let id = ExTrackId::new(*next);
            *next = next.saturating_add(1);
            id
        })
        .collect()
}

/// One message of the opening plan (RTMP §7.1.2, §7.1.4, §7.1.5).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum PublishMessage {
    /// The Data-AMF0 message payload a publisher sends (§7.1.2):
    /// `@setDataFrame`, `onMetaData` and the properties
    /// ([`OnMetadata::publish_body`]), ready to frame and write.
    Metadata(Vec<u8>),
    /// One track's AVC/AAC sequence header at timestamp 0.
    SequenceHeader {
        /// Audio (8) or video (9).
        message_type_id: MessageTypeId,
        /// The FLV tag body.
        body: Vec<u8>,
    },
}

impl PublishMessage {
    /// This message's RTMP message type.
    #[must_use]
    pub fn message_type(&self) -> MessageTypeId {
        match self {
            Self::Metadata(_) => MessageTypeId::DataAmf0,
            Self::SequenceHeader {
                message_type_id, ..
            } => *message_type_id,
        }
    }

    /// This message as one chunk-stream message at timestamp 0, ready for
    /// [`crate::chunk::ChunkWriter::write`].
    ///
    /// An Audio(8)/Video(9) message carries the FLV tag body as written
    /// (§7.1.4, §7.1.5), and a Data-AMF0(18) message the publisher's
    /// `@setDataFrame` payload (§7.1.2).
    #[must_use]
    pub fn to_message(&self) -> Message {
        let payload = match self {
            Self::Metadata(body) | Self::SequenceHeader { body, .. } => body.clone(),
        };
        Message {
            chunk_stream_id: ChunkStreamId::new(PAYLOAD_CHUNK_STREAM_ID),
            timestamp: Timestamp::ZERO,
            message_type_id: self.message_type(),
            message_stream_id: MessageStreamId::new(DEFAULT_STREAM_ID),
            payload,
        }
    }
}

/// Byte width of a FourCC.
const FOURCC_LEN: usize = 4;

/// Chunk stream id the publish opening messages travel on: the payload stream's
/// (audio, data), which is also where [`crate::client::ClientSession::send_audio`]
/// and [`crate::client::ClientSession::send_metadata`] put theirs, so a receiver
/// sees one continuing chunk-stream state.
const PAYLOAD_CHUNK_STREAM_ID: u32 = 4;
/// Message stream id a publish uses before `createStream` answers (the id the
/// session's own `send_*` fall back to).
const DEFAULT_STREAM_ID: u32 = 1;
