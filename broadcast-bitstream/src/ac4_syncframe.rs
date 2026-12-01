//! AC-4 sync frame transport format and the `ac4_dsi` timing fields — ETSI TS
//! 103 190-1 V1.4.1 Annex G (`ac4_syncframe`, `frame_size`, `crc_word`) and
//! Annex E (Table E.1 media time scale / `sample_delta`, Table E.4 `ac4_dsi`);
//! the transport-stream carriage that requires the sync frame is ETSI TS 101
//! 154 V2.10.1 §6.6.7 and §6.7.3
//! (`private/specs-md/etsi_ts_103_190_1_v01.04.01_ac4_part1.md`,
//! `private/specs-md/etsi_ts_101_154_v02.10.01_av_coding_in_dvb.md`).
//!
//! [`parse_syncframe`] and [`split_syncframes`] strip the sync framing from a
//! PES payload to the raw AC-4 frames; [`build_syncframe`] wraps one raw frame
//! with the `0xAC40` (no CRC) sync word. [`Ac4FrameTiming::from_dsi`] reads the
//! frame rate and base sampling frequency from the first bits of `ac4_dsi()`.
//! The AC-4 bitstream itself is not parsed.

use crate::bitreader::read_bits_checked as read_bits;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};
use broadcast_core::wire::Reader;

/// `sync_word` of a sync frame without a `crc_word` — Annex G.4.1.
pub const SYNC_WORD_NO_CRC: u16 = 0xAC40;
/// `sync_word` of a sync frame followed by a `crc_word` — Annex G.4.1.
pub const SYNC_WORD_CRC: u16 = 0xAC41;
/// Escape value of the 16-bit `frame_size`: a 24-bit `frame_size` follows — G.3.2.
const FRAME_SIZE_ESCAPE: u16 = 0xFFFF;
/// Width of `sync_word` and of the 16-bit `frame_size` in bytes.
const WORD_LEN: usize = 2;
/// Width of the extended 24-bit `frame_size` in bytes.
const EXTENDED_FRAME_SIZE_LEN: usize = 3;
/// Largest `frame_size` the 24-bit form carries.
const MAX_FRAME_SIZE: usize = 0x00FF_FFFF;
/// Generator polynomial `x^16 + x^15 + x^2 + 1` of the `crc_word` — G.4.2.
const CRC_POLYNOMIAL: u16 = 0x8005;
/// Top bit of the 16-bit CRC register.
const CRC_TOP_BIT: u16 = 0x8000;

/// One AC-4 sync frame located in a byte stream (Annex G.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ac4SyncFrame<'a> {
    raw: &'a [u8],
    crc: Option<u16>,
    total_len: usize,
    crc_valid: Option<bool>,
}

impl<'a> Ac4SyncFrame<'a> {
    /// The `raw_ac4_frame()` the sync frame encapsulates.
    #[must_use]
    pub fn raw_frame(&self) -> &'a [u8] {
        self.raw
    }

    /// The `crc_word` when the sync word is `0xAC41`, else `None`.
    #[must_use]
    pub fn crc_word(&self) -> Option<u16> {
        self.crc
    }

    /// Whether the transmitted `crc_word` matches the protected payload
    /// (G.4.2: the CRC over `frame_size`, `raw_ac4_frame()` and `crc_word` is
    /// zero); `None` when the frame carries no CRC.
    #[must_use]
    pub fn crc_valid(&self) -> Option<bool> {
        self.crc_valid
    }

    /// Bytes the whole sync frame occupies (sync word through `crc_word`).
    #[must_use]
    pub fn total_len(&self) -> usize {
        self.total_len
    }
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= u16::from(byte) << u8::BITS;
        for _ in 0..u8::BITS {
            crc = if crc & CRC_TOP_BIT != 0 {
                (crc << 1) ^ CRC_POLYNOMIAL
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// The header of a sync frame: its sync word and `frame_size` (Annex G.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ac4SyncHeader {
    has_crc: bool,
    header_len: usize,
    frame_size: usize,
}

impl Ac4SyncHeader {
    /// Read the header at the start of `data`.
    ///
    /// # Errors
    /// The sync word is neither `0xAC40` nor `0xAC41`, or `data` ends inside
    /// the header.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = Reader::at(data, 0);
        let sync = r.u16("AC-4 sync_word")?;
        let has_crc = match sync {
            SYNC_WORD_NO_CRC => false,
            SYNC_WORD_CRC => true,
            other => {
                return Err(Error::InvalidValue(InvalidValue {
                    field: "AC-4 sync_word",
                    value: u64::from(other),
                    reason: "not 0xAC40 or 0xAC41",
                }));
            }
        };
        let short = r.u16("AC-4 frame_size")?;
        if short == FRAME_SIZE_ESCAPE {
            let hi = r.u8("AC-4 frame_size")?;
            let lo = r.u16("AC-4 frame_size")?;
            Ok(Self {
                has_crc,
                header_len: WORD_LEN + WORD_LEN + EXTENDED_FRAME_SIZE_LEN,
                frame_size: (usize::from(hi) << u16::BITS) | usize::from(lo),
            })
        } else {
            Ok(Self {
                has_crc,
                header_len: WORD_LEN + WORD_LEN,
                frame_size: usize::from(short),
            })
        }
    }

    /// Bytes before the raw frame: sync word and `frame_size`.
    #[must_use]
    pub fn header_len(&self) -> usize {
        self.header_len
    }

    /// Whether a `crc_word` follows the raw frame.
    #[must_use]
    pub fn has_crc(&self) -> bool {
        self.has_crc
    }

    /// `frame_size`: the raw frame's length in bytes.
    #[must_use]
    pub fn frame_size(&self) -> usize {
        self.frame_size
    }

    /// Bytes the whole sync frame occupies.
    #[must_use]
    pub fn total_len(&self) -> usize {
        self.header_len + self.frame_size + if self.has_crc { WORD_LEN } else { 0 }
    }
}

/// Parse the sync frame that starts at `data[0]`.
///
/// # Errors
/// The sync word is neither `0xAC40` nor `0xAC41`, or the frame is truncated.
pub fn parse_syncframe(data: &[u8]) -> Result<Ac4SyncFrame<'_>> {
    let header = Ac4SyncHeader::parse(data)?;
    let raw_start = header.header_len();
    let raw_end = raw_start + header.frame_size();
    let total_len = header.total_len();
    if data.len() < total_len {
        return Err(Error::BufferTooShort(BufferTooShort {
            what: "AC-4 sync frame",
            need: total_len,
            have: data.len(),
        }));
    }
    let (crc, crc_valid) = if header.has_crc() {
        let word = u16::from_be_bytes([data[raw_end], data[raw_end + 1]]);
        (Some(word), Some(crc16(&data[WORD_LEN..total_len]) == 0))
    } else {
        (None, None)
    };
    Ok(Ac4SyncFrame {
        raw: &data[raw_start..raw_end],
        crc,
        total_len,
        crc_valid,
    })
}

/// Split a PES payload into its sync frames, in order. Stops at the first byte
/// that does not start a complete sync frame (a truncated tail is not an
/// error: the frames before it are returned).
#[must_use]
pub fn split_syncframes(payload: &[u8]) -> Vec<Ac4SyncFrame<'_>> {
    let mut frames = Vec::new();
    let mut off = 0usize;
    while let Ok(frame) = parse_syncframe(&payload[off..]) {
        off += frame.total_len();
        frames.push(frame);
    }
    frames
}

/// Wrap one raw AC-4 frame in a sync frame with the `0xAC40` sync word (no
/// `crc_word`), using the 24-bit `frame_size` when the size reaches `0xFFFF`.
///
/// # Errors
/// `raw` is longer than the 24-bit `frame_size` can express.
pub fn build_syncframe(raw: &[u8]) -> Result<Vec<u8>> {
    if raw.len() > MAX_FRAME_SIZE {
        return Err(Error::InvalidValue(InvalidValue {
            field: "AC-4 frame_size",
            value: raw.len() as u64,
            reason: "exceeds the 24-bit frame_size",
        }));
    }
    let mut out = Vec::with_capacity(WORD_LEN + WORD_LEN + EXTENDED_FRAME_SIZE_LEN + raw.len());
    out.extend_from_slice(&SYNC_WORD_NO_CRC.to_be_bytes());
    match u16::try_from(raw.len()) {
        Ok(short) if short != FRAME_SIZE_ESCAPE => out.extend_from_slice(&short.to_be_bytes()),
        _ => {
            out.extend_from_slice(&FRAME_SIZE_ESCAPE.to_be_bytes());
            out.extend_from_slice(&(raw.len() as u32).to_be_bytes()[1..]);
        }
    }
    out.extend_from_slice(raw);
    Ok(out)
}

/// `ac4_dsi_version`, `bitstream_version`, `fs_index` and `frame_rate_index`
/// are the first 15 bits of `ac4_dsi()` — Table E.4.
const DSI_VERSION_BITS: usize = 3;
const DSI_BITSTREAM_VERSION_BITS: usize = 7;
const DSI_FS_INDEX_BITS: usize = 1;
const DSI_FRAME_RATE_INDEX_BITS: usize = 4;
/// `fs_index` meaning a 44.1 kHz base sampling frequency (clause 4.3.3.2.5).
const FS_INDEX_44100: u8 = 0;
/// `frame_rate_index` 13: the native 2 048-sample frame — Table E.1.
const FRAME_RATE_INDEX_NATIVE: u8 = 13;
/// `sample_delta` of the native 2 048-sample frame — Table E.1.
const NATIVE_SAMPLE_DELTA: u32 = 2048;
const BASE_44100: u32 = 44_100;
const BASE_48000: u32 = 48_000;
/// Media time scale Table E.1 offers for 29.97, 59.94 and 119.88 frame rates
/// as the one whose `sample_delta` is constant.
const TIMESCALE_240K: u32 = 240_000;

/// Media time scale and per-frame `sample_delta` of an AC-4 track — Table E.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ac4FrameTiming {
    bitstream_version: u8,
    fs_index: u8,
    frame_rate_index: u8,
    timescale: u32,
    sample_delta: u32,
}

impl Ac4FrameTiming {
    /// Read the timing from the leading fields of `ac4_dsi()`.
    ///
    /// # Errors
    /// The DSI is shorter than its first fields, or the (`fs_index`,
    /// `frame_rate_index`) pair is a reserved one in Table E.1.
    pub fn from_dsi(dsi: &[u8]) -> Result<Self> {
        let mut pos = 0usize;
        let _ = read_bits(dsi, &mut pos, DSI_VERSION_BITS, "ac4_dsi_version")?;
        let bitstream_version = read_bits(
            dsi,
            &mut pos,
            DSI_BITSTREAM_VERSION_BITS,
            "bitstream_version",
        )? as u8;
        let fs_index = read_bits(dsi, &mut pos, DSI_FS_INDEX_BITS, "fs_index")? as u8;
        let frame_rate_index =
            read_bits(dsi, &mut pos, DSI_FRAME_RATE_INDEX_BITS, "frame_rate_index")? as u8;
        let (timescale, sample_delta) =
            timing_row(fs_index, frame_rate_index).ok_or(Error::InvalidValue(InvalidValue {
                field: "frame_rate_index",
                value: u64::from(frame_rate_index),
                reason: "reserved in Table E.1 for this fs_index",
            }))?;
        Ok(Self {
            bitstream_version,
            fs_index,
            frame_rate_index,
            timescale,
            sample_delta,
        })
    }

    /// `bitstream_version` (clause 4.3.3.2.1).
    #[must_use]
    pub fn bitstream_version(&self) -> u8 {
        self.bitstream_version
    }

    /// `fs_index` (clause 4.3.3.2.5).
    #[must_use]
    pub fn fs_index(&self) -> u8 {
        self.fs_index
    }

    /// `frame_rate_index` (clause 4.3.3.2.6).
    #[must_use]
    pub fn frame_rate_index(&self) -> u8 {
        self.frame_rate_index
    }

    /// The media time scale of Table E.1, in units per second.
    #[must_use]
    pub fn timescale(&self) -> u32 {
        self.timescale
    }

    /// One frame's duration in [`timescale`](Self::timescale) units.
    #[must_use]
    pub fn sample_delta(&self) -> u32 {
        self.sample_delta
    }

    /// The base sampling frequency `fs_index` names, in Hz.
    #[must_use]
    pub fn base_sampling_frequency(&self) -> u32 {
        if self.fs_index == FS_INDEX_44100 {
            BASE_44100
        } else {
            BASE_48000
        }
    }
}

fn timing_row(fs_index: u8, frame_rate_index: u8) -> Option<(u32, u32)> {
    if fs_index == FS_INDEX_44100 {
        return (frame_rate_index == FRAME_RATE_INDEX_NATIVE)
            .then_some((BASE_44100, NATIVE_SAMPLE_DELTA));
    }
    Some(match frame_rate_index {
        0 => (BASE_48000, 2002),
        1 => (BASE_48000, 2000),
        2 => (BASE_48000, 1920),
        3 => (TIMESCALE_240K, 8008),
        4 => (BASE_48000, 1600),
        5 => (BASE_48000, 1001),
        6 => (BASE_48000, 1000),
        7 => (BASE_48000, 960),
        8 => (TIMESCALE_240K, 4004),
        9 => (BASE_48000, 800),
        10 => (BASE_48000, 480),
        11 => (TIMESCALE_240K, 2002),
        12 => (BASE_48000, 400),
        FRAME_RATE_INDEX_NATIVE => (BASE_48000, NATIVE_SAMPLE_DELTA),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAC4_ORACLE: &str = "20a401400000001fffffffe0010ff88000004200000250100000030080";

    #[test]
    fn real_ac4_stream_splits_and_rewraps_to_the_same_raw_frames() {
        let es = test_fixtures::read("ts/ac4/ac4-channel.ac4");
        let frames = split_syncframes(&es);
        assert_eq!(frames.len(), 88);
        let consumed: usize = frames.iter().map(Ac4SyncFrame::total_len).sum();
        assert_eq!(consumed, es.len(), "the file is whole sync frames");
        for f in &frames {
            assert_eq!(f.crc_word(), None);
            let rewrapped = build_syncframe(f.raw_frame()).unwrap();
            let again = parse_syncframe(&rewrapped).unwrap();
            assert_eq!(again.raw_frame(), f.raw_frame());
            assert!(rewrapped.len() < f.total_len(), "canonical short size form");
        }
    }

    #[test]
    fn extended_frame_size_round_trips() {
        let raw = alloc::vec![0x5Au8; 0x1_0001];
        let wrapped = build_syncframe(&raw).unwrap();
        assert_eq!(&wrapped[..4], &[0xAC, 0x40, 0xFF, 0xFF]);
        let parsed = parse_syncframe(&wrapped).unwrap();
        assert_eq!(parsed.raw_frame(), raw.as_slice());
        assert_eq!(parsed.total_len(), wrapped.len());
    }

    #[test]
    fn size_0xffff_takes_the_extended_form() {
        let raw = alloc::vec![1u8; 0xFFFF];
        let wrapped = build_syncframe(&raw).unwrap();
        assert_eq!(&wrapped[2..7], &[0xFF, 0xFF, 0x00, 0xFF, 0xFF]);
        assert_eq!(parse_syncframe(&wrapped).unwrap().raw_frame().len(), 0xFFFF);
    }

    #[test]
    fn crc_variant_is_checked() {
        let raw = [1u8, 2, 3, 4, 5];
        let mut body = Vec::new();
        body.extend_from_slice(&(raw.len() as u16).to_be_bytes());
        body.extend_from_slice(&raw);
        let crc = crc16(&body);
        let mut frame = SYNC_WORD_CRC.to_be_bytes().to_vec();
        frame.extend_from_slice(&body);
        frame.extend_from_slice(&crc.to_be_bytes());
        let parsed = parse_syncframe(&frame).unwrap();
        assert_eq!(parsed.crc_valid(), Some(true));
        assert_eq!(parsed.raw_frame(), raw);
        let last = frame.len() - 1;
        frame[last] ^= 1;
        assert_eq!(parse_syncframe(&frame).unwrap().crc_valid(), Some(false));
    }

    #[test]
    fn rejects_bad_sync_and_truncation() {
        assert!(parse_syncframe(&[0xAC, 0x42, 0, 0]).is_err());
        let mut wrapped = build_syncframe(&[9u8; 10]).unwrap();
        wrapped.pop();
        assert!(parse_syncframe(&wrapped).is_err());
        assert!(split_syncframes(&wrapped).is_empty());
    }

    #[test]
    fn timing_from_the_real_dac4_oracle() {
        let dsi = test_fixtures::hex_bytes(DAC4_ORACLE);
        let t = Ac4FrameTiming::from_dsi(&dsi).unwrap();
        assert_eq!(t.bitstream_version(), 2);
        assert_eq!(t.fs_index(), 1);
        assert_eq!(t.frame_rate_index(), 2);
        assert_eq!((t.timescale(), t.sample_delta()), (48_000, 1920));
        assert_eq!(t.base_sampling_frequency(), 48_000);
    }

    #[test]
    fn reserved_rate_indices_are_refused() {
        assert!(Ac4FrameTiming::from_dsi(&[0x00, 0x3C]).is_err());
        assert!(Ac4FrameTiming::from_dsi(&[0x00, 0x00]).is_err());
        assert!(Ac4FrameTiming::from_dsi(&[0x00]).is_err());
    }

    #[test]
    fn native_rate_on_44k_is_accepted() {
        let t = Ac4FrameTiming::from_dsi(&[0x00, 0x1A]).unwrap();
        assert_eq!((t.timescale(), t.sample_delta()), (44_100, 2048));
        assert_eq!(t.base_sampling_frequency(), 44_100);
    }
}
