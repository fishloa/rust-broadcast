//! `stream_id` — identifies the elementary stream a PES packet belongs to
//! (ISO/IEC 13818-1 Table 2-22). Certain values carry no optional PES header.

/// 8-bit `stream_id` of a PES packet (ISO/IEC 13818-1 Table 2-22).
///
/// Build one from a wire byte with [`StreamId::new`] and read the byte back
/// with [`StreamId::get`]; the named `program_stream_map`/`padding_stream`/...
/// associated constants are the common values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct StreamId(u8);

// Special stream_ids that do NOT carry the optional PES header (the bytes after
// PES_packet_length are the payload directly) — ISO/IEC 13818-1 §2.4.3.6.
const PROGRAM_STREAM_MAP: u8 = 0xBC;
const PRIVATE_STREAM_1: u8 = 0xBD;
const PADDING_STREAM: u8 = 0xBE;
const PRIVATE_STREAM_2: u8 = 0xBF;
const ECM_STREAM: u8 = 0xF0;
const EMM_STREAM: u8 = 0xF1;
const DSMCC_STREAM: u8 = 0xF2;
const H222_1_TYPE_E: u8 = 0xF8;
const EXTENDED_STREAM_ID: u8 = 0xFD;
const PROGRAM_STREAM_DIRECTORY: u8 = 0xFF;

// ORDER: `stream_id_extension` values are a separate namespace from the `stream_id` constants above; ascending among themselves.
/// `stream_id_extension` of an AVS3 video PES (T/AI 109.6, as cited by ETSI TS
/// 101 154 V2.10.1 section 4.1.8 "Encoding"): the PES uses `stream_id = 0xFD`
/// ([`StreamId::EXTENDED_STREAM_ID`]) and this extension value.
pub const STREAM_ID_EXTENSION_AVS3_VIDEO: u8 = 0x41;
/// `stream_id_extension` of an AVS3-P3 audio PES: binary `100 1111` (T/AI 109.7
/// clause 8.1.2, ETSI TS 101 154 V2.10.1 section 4.1.8.35), with
/// `stream_id = 0xFD` and `stream_id_extension_flag = 0`.
pub const STREAM_ID_EXTENSION_AVS3_AUDIO: u8 = 0b100_1111;

impl StreamId {
    /// Wrap an 8-bit `stream_id` from the wire (any value is representable, as
    /// the field has no invalid bit pattern).
    #[must_use]
    pub const fn new(raw: u8) -> Self {
        Self(raw)
    }

    /// The raw 8-bit `stream_id`.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    /// `program_stream_map` (0xBC).
    pub const PROGRAM_STREAM_MAP: StreamId = StreamId::new(PROGRAM_STREAM_MAP);
    /// `private_stream_1` (0xBD): carries the optional PES header.
    pub const PRIVATE_STREAM_1: StreamId = StreamId::new(PRIVATE_STREAM_1);
    /// `padding_stream` (0xBE).
    pub const PADDING_STREAM: StreamId = StreamId::new(PADDING_STREAM);
    /// `private_stream_2` (0xBF).
    pub const PRIVATE_STREAM_2: StreamId = StreamId::new(PRIVATE_STREAM_2);
    /// `extended_stream_id` (0xFD, ISO/IEC 13818-1 Table 2-22): the real stream
    /// is identified by the `stream_id_extension` in the PES extension field.
    pub const EXTENDED_STREAM_ID: StreamId = StreamId::new(EXTENDED_STREAM_ID);

    /// True if this `stream_id` carries the optional PES header (flags +
    /// `PES_header_data_length` + PTS/DTS). False for the special streams whose
    /// `PES_packet_data_byte`s follow `PES_packet_length` directly.
    #[must_use]
    pub const fn has_optional_header(self) -> bool {
        !matches!(
            self.0,
            PROGRAM_STREAM_MAP
                | PADDING_STREAM
                | PRIVATE_STREAM_2
                | ECM_STREAM
                | EMM_STREAM
                | DSMCC_STREAM
                | H222_1_TYPE_E
                | PROGRAM_STREAM_DIRECTORY
        )
    }

    /// True for an audio stream (`110x xxxx`, 0xC0–0xDF).
    #[must_use]
    pub const fn is_audio(self) -> bool {
        self.0 & 0xE0 == 0xC0
    }

    /// True for a video stream (`1110 xxxx`, 0xE0–0xEF).
    #[must_use]
    pub const fn is_video(self) -> bool {
        self.0 & 0xF0 == 0xE0
    }

    /// True for `padding_stream` (`0xBE`, ISO/IEC 13818-1 Table 2-22): a PES
    /// packet of stuffing bytes that carries no elementary-stream data
    /// (§2.4.3.7, Table 2-21).
    #[must_use]
    pub const fn is_padding_stream(self) -> bool {
        self.0 == PADDING_STREAM
    }

    /// Whether `PES_packet_length = 0` (unbounded) may be written for this
    /// stream. ISO/IEC 13818-1 §2.4.3.7 permits the unbounded form only in a
    /// transport stream; this crate has no stream context, so it offers it
    /// for video (`0xE0`–`0xEF`) — the one case a muxer needs it for, since a
    /// video access unit regularly exceeds the 16-bit length.
    #[must_use]
    pub const fn unbounded_length_allowed(self) -> bool {
        self.is_video()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification() {
        assert!(StreamId::new(0xC0).is_audio());
        assert!(StreamId::new(0xE0).is_video());
        assert!(StreamId::new(0xE0).has_optional_header());
        assert!(StreamId::new(0xBD).has_optional_header()); // private_stream_1 does
        assert!(!StreamId::PADDING_STREAM.has_optional_header());
        assert!(StreamId::PADDING_STREAM.is_padding_stream());
        assert!(StreamId::new(0xBE).is_padding_stream());
        assert!(!StreamId::PRIVATE_STREAM_1.is_padding_stream());
        assert!(!StreamId::new(0xE0).is_padding_stream());
        assert!(!StreamId::PROGRAM_STREAM_MAP.has_optional_header());
        assert!(!StreamId::new(0xFF).has_optional_header());
        // 0xFD extended_stream_id carries the optional header (and the extension).
        assert!(StreamId::EXTENDED_STREAM_ID.has_optional_header());
        assert_eq!(StreamId::EXTENDED_STREAM_ID, StreamId::new(0xFD));
        assert_eq!(STREAM_ID_EXTENSION_AVS3_VIDEO, 0x41);
        assert_eq!(STREAM_ID_EXTENSION_AVS3_AUDIO, 0x4F);
    }

    #[test]
    fn the_raw_id_is_only_reachable_through_new_and_get() {
        assert_eq!(StreamId::new(0xE0).get(), 0xE0);
        assert_eq!(StreamId::PROGRAM_STREAM_MAP.get(), 0xBC);
        assert_eq!(StreamId::EXTENDED_STREAM_ID.get(), 0xFD);
        assert_ne!(StreamId::new(0xE0), StreamId::new(0xC0));
    }
}
