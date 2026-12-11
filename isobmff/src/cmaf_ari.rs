//! CMAF Addressable Resource Index — ISO/IEC 23009-1:2026 Annex M.2.
//!
//! Transcription: `private/specs-verified/dash/23009-1-2026/annex-m-ari-track.md`,
//! line-preserved syntax in `annex-m-syntax-line-preserved.md`.
//!
//! | Structure | Type | Clause | Container |
//! |-----------|------|--------|-----------|
//! | [`CmafAriMetaDataSampleEntry`] | `cari` | M.2.1, M.2.2 | `stsd` |
//! | [`CmafAriConfigurationBox`] | `carc` | M.2.2 | `cari` |
//! | [`CmafAriSample`] (`CmafAriFormatStruct`) | sample | M.2.2, M.2.3 | `mdat` |
//!
//! Readings of the printed syntax, which is inconsistent with itself:
//!
//! * M.2.1 and the identifier table of clause 4 name the sample entry type
//!   `cari`, while the M.2.2 syntax line writes `MetaDataSampleEntry('carc')`
//!   and also gives `carc` to the configuration FullBox. A box cannot be told
//!   from its own child by type, so the entry is `cari` and the FullBox `carc`.
//! * `unsigned int(32) offset` lacks its semicolon and both loops of each
//!   structure reuse the index `i`; neither changes the layout, which is the
//!   one each loop bound and field width gives: per track 8 flag bits, 24
//!   reserved bits, `offset`, `size`, `num_quality_indicators` 32-bit
//!   `quality` values, `loss` plus 15 reserved bits, `num_prediction_pairs`
//!   and that many pairs.
//! * `quality_identifier` is a `string` (null-terminated UTF-8) in the syntax
//!   although M.2.3 calls it a registrable 4CC; the syntax is followed.
//!
//! A sample has no length or count of its own: its layout is the
//! configuration's, so [`CmafAriSample::parse_sample`] takes the
//! [`CmafAriConfigurationBox`]. A `carc` of a version or flags other than 0
//! is refused (M.2.2 defines version 0). Bytes after the last
//! record are refused. Reserved bits are kept as read so a rewrite is
//! byte-identical; a built structure writes them as zero.

use alloc::string::String;
use alloc::vec::Vec;

use broadcast_core::bits::{BitBuf, BitReader};
use broadcast_core::len::need_in;
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, full_box_body, take_c_string_terminated, write_c_string};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_OFFSET, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len,
    write_full_box_header,
};
use crate::error::{Error, Result};
use crate::meta_track::{
    SAMPLE_ENTRY_FIXED_LEN, SAMPLE_ENTRY_RESERVED_LEN, parse_sample_entry_base,
    write_sample_entry_base,
};

/// Four-CC of the CMAF ARI sample entry (`cari`, M.2.1).
pub const CARI: [u8; BOX_TYPE_SIZE] = *b"cari";
/// Four-CC of the CMAF ARI configuration box (`carc`, M.2.2).
pub const CARC: [u8; BOX_TYPE_SIZE] = *b"carc";

const U32_BITS: u32 = 32;
const U8_BITS: u32 = 8;
const NUM_TRACKS_BITS: u32 = 10;
const NUM_QUALITY_BITS: u32 = 10;
const CONFIG_RESERVED_BITS: u32 = 11;
const SAP_TYPE_BITS: u32 = 3;
const RECORD_RESERVED_BITS: u32 = 24;
const LOSS_RESERVED_BITS: u32 = 15;
const U32_LEN: usize = core::mem::size_of::<u32>();
/// `switching_set_identifier` plus the packed counts word.
const CONFIG_FIXED_LEN: usize = U32_LEN + U32_LEN;
/// Flags byte plus 24 reserved bits, `offset`, `size`.
const RECORD_FIXED_LEN: usize = U32_LEN * 3;
/// `loss`, 15 reserved bits and `num_prediction_pairs`.
const RECORD_TAIL_LEN: usize = 3;
const PAIR_LEN: usize = U32_LEN * 2;

fn read(reader: &mut BitReader<'_>, n: u32, what: &'static str) -> Result<u64> {
    reader
        .read_bits(n, what)
        .map_err(|e| e.into_error::<Error>())
}

fn read_u32(reader: &mut BitReader<'_>, what: &'static str) -> Result<u32> {
    u32::try_from(read(reader, U32_BITS, what)?).map_err(|_| Error::InvalidInput(what))
}

fn read_flag(reader: &mut BitReader<'_>, what: &'static str) -> Result<bool> {
    reader.read_bool(what).map_err(|e| e.into_error::<Error>())
}

fn write(buf: &mut BitBuf, value: u64, n: u32, what: &'static str) -> Result<()> {
    buf.write_bits(value, n, what)
        .map_err(|e| e.into_error::<Error>())
}

fn write_flag(buf: &mut BitBuf, value: bool, what: &'static str) -> Result<()> {
    write(buf, u64::from(value), 1, what)
}

/// CMAF Addressable Resource Index Configuration Box (`carc`) — M.2.2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CmafAriConfigurationBox {
    switching_set_identifier: u32,
    edrap_allowed: bool,
    reserved: u16,
    track_ids: Vec<u32>,
    quality_identifiers: Vec<String>,
}

impl CmafAriConfigurationBox {
    /// A configuration indexing `track_ids` in sample order, with no quality
    /// identifier and EDRAP not allowed.
    #[must_use]
    pub fn new(switching_set_identifier: u32, track_ids: Vec<u32>) -> Self {
        Self {
            switching_set_identifier,
            edrap_allowed: false,
            reserved: 0,
            track_ids,
            quality_identifiers: Vec::new(),
        }
    }

    /// Set the quality identifiers (Table M.1 names some).
    #[must_use]
    pub fn with_quality_identifiers(mut self, ids: Vec<String>) -> Self {
        self.quality_identifiers = ids;
        self
    }

    /// Set `edrap_allowed_flag`.
    #[must_use]
    pub const fn with_edrap_allowed(mut self, allowed: bool) -> Self {
        self.edrap_allowed = allowed;
        self
    }

    /// `switching_set_identifier`.
    #[must_use]
    pub const fn switching_set_identifier(&self) -> u32 {
        self.switching_set_identifier
    }

    /// `edrap_allowed_flag`.
    #[must_use]
    pub const fn edrap_allowed(&self) -> bool {
        self.edrap_allowed
    }

    /// The `track_id`s, in the order every sample lists its records.
    #[must_use]
    pub fn track_ids(&self) -> &[u32] {
        &self.track_ids
    }

    /// The `quality_identifier`s, in the order of each record's `quality`.
    #[must_use]
    pub fn quality_identifiers(&self) -> &[String] {
        &self.quality_identifiers
    }

    fn body_len(&self) -> usize {
        CONFIG_FIXED_LEN
            + self.track_ids.len() * U32_LEN
            + self
                .quality_identifiers
                .iter()
                .map(|q| q.len() + 1)
                .sum::<usize>()
    }
}

impl<'a> Parse<'a> for CmafAriConfigurationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &CARC, "carc")?;
        if version != 0 || flags != 0 {
            return Err(Error::InvalidInput("carc version or flags other than 0"));
        }
        need_in(body, CONFIG_FIXED_LEN, "carc")?;
        let mut bits = BitReader::new(&body[..CONFIG_FIXED_LEN]);
        let switching_set_identifier = read_u32(&mut bits, "carc switching_set_identifier")?;
        let num_tracks = read(&mut bits, NUM_TRACKS_BITS, "carc num_tracks")?;
        let num_quality = read(&mut bits, NUM_QUALITY_BITS, "carc num_quality_indicators")?;
        let edrap_allowed = read_flag(&mut bits, "carc edrap_allowed_flag")?;
        let reserved = u16::try_from(read(&mut bits, CONFIG_RESERVED_BITS, "carc reserved")?)
            .map_err(|_| Error::InvalidInput("carc reserved"))?;
        let mut reader = Reader::at(body, CONFIG_FIXED_LEN);
        let track_ids = (0..num_tracks)
            .map(|_| reader.u32("carc track_id"))
            .collect::<core::result::Result<Vec<_>, _>>()?;
        let mut quality_identifiers = Vec::new();
        for _ in 0..num_quality {
            let (raw, terminated) =
                take_c_string_terminated(&mut reader, "carc quality_identifier")?;
            if !terminated {
                return Err(Error::invalid_string(
                    "carc quality_identifier",
                    "missing NUL terminator",
                ));
            }
            quality_identifiers.push(
                String::from_utf8(raw)
                    .map_err(|_| Error::invalid_string("carc quality_identifier", "not UTF-8"))?,
            );
        }
        if reader.remaining() != 0 {
            return Err(Error::InvalidInput("carc trailing bytes"));
        }
        Ok(Self {
            switching_set_identifier,
            edrap_allowed,
            reserved,
            track_ids,
            quality_identifiers,
        })
    }
}

impl Serialize for CmafAriConfigurationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        broadcast_core::len::need_out(buf, need, "carc")?;
        let mut cursor = write_full_box_header(buf, &CARC, need, 0, 0, false)?;
        let mut bits = BitBuf::new();
        write(
            &mut bits,
            u64::from(self.switching_set_identifier),
            U32_BITS,
            "carc switching_set_identifier",
        )?;
        write(
            &mut bits,
            self.track_ids.len() as u64,
            NUM_TRACKS_BITS,
            "carc num_tracks",
        )?;
        write(
            &mut bits,
            self.quality_identifiers.len() as u64,
            NUM_QUALITY_BITS,
            "carc num_quality_indicators",
        )?;
        write_flag(&mut bits, self.edrap_allowed, "carc edrap_allowed_flag")?;
        write(
            &mut bits,
            u64::from(self.reserved),
            CONFIG_RESERVED_BITS,
            "carc reserved",
        )?;
        for id in &self.track_ids {
            write(&mut bits, u64::from(*id), U32_BITS, "carc track_id")?;
        }
        let fixed = bits.into_vec();
        buf[cursor..cursor + fixed.len()].copy_from_slice(&fixed);
        cursor += fixed.len();
        for q in &self.quality_identifiers {
            cursor += write_c_string(buf, cursor, q.as_bytes())?;
        }
        Ok(cursor)
    }
}

/// CMAF ARI Metadata Sample Entry (`cari`) — M.2.1, M.2.2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CmafAriMetaDataSampleEntry {
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    configuration: CmafAriConfigurationBox,
    other_boxes: Vec<OpaqueBox>,
}

impl CmafAriMetaDataSampleEntry {
    /// An entry around its configuration, data reference index 1.
    #[must_use]
    pub fn new(configuration: CmafAriConfigurationBox) -> Self {
        Self {
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            configuration,
            other_boxes: Vec::new(),
        }
    }

    /// The entry's `data_reference_index` (ISO/IEC 14496-12:2026 §8.5.2.2).
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// The `carc` configuration.
    #[must_use]
    pub const fn configuration(&self) -> &CmafAriConfigurationBox {
        &self.configuration
    }

    /// Child boxes the model does not type, in wire order.
    #[must_use]
    pub fn other_boxes(&self) -> &[OpaqueBox] {
        &self.other_boxes
    }
}

impl<'a> Parse<'a> for CmafAriMetaDataSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE, "cari")?;
        if bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != CARI {
            return Err(Error::InvalidInput("cari"));
        }
        let (reserved, data_reference_index, rest) = parse_sample_entry_base(bytes, "cari")?;
        let mut configuration = None;
        let mut other_boxes = Vec::new();
        for child in crate::box_types::BoxIter::new(rest) {
            let child = child?;
            if child.four_cc() == CARC && configuration.is_none() {
                configuration = Some(CmafAriConfigurationBox::parse(child.bytes)?);
            } else {
                other_boxes.push(crate::box_support::opaque_child(&child));
            }
        }
        Ok(Self {
            reserved,
            data_reference_index,
            configuration: configuration.ok_or(Error::InvalidInput("cari without a carc box"))?,
            other_boxes,
        })
    }
}

impl Serialize for CmafAriMetaDataSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + SAMPLE_ENTRY_FIXED_LEN
                + self.configuration.serialized_len()
                + self
                    .other_boxes
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut cursor =
            write_sample_entry_base(buf, &CARI, need, &self.reserved, self.data_reference_index)?;
        cursor += self.configuration.serialize_into(&mut buf[cursor..])?;
        for child in &self.other_boxes {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

/// One `prediction_min_window` / `predicted_max_bitrate` pair (M.2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AriPredictionPair {
    /// `prediction_min_window`: a minimum buffer time with the MPD's
    /// `@minBufferTime` semantics, in milliseconds as written.
    pub prediction_min_window: u32,
    /// `predicted_max_bitrate`: a bandwidth with the MPD's `@bandwidth`
    /// semantics, in bits per second, holding for that window.
    pub predicted_max_bitrate: u32,
}

impl AriPredictionPair {
    /// A pair.
    #[must_use]
    pub const fn new(prediction_min_window: u32, predicted_max_bitrate: u32) -> Self {
        Self {
            prediction_min_window,
            predicted_max_bitrate,
        }
    }
}

/// One track's record of a [`CmafAriSample`]: the CMAF chunk of that track
/// at the sample's time (M.2.3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AriTrackChunk {
    segment_start: bool,
    marker: bool,
    sap_type: u8,
    emsg: bool,
    prft: bool,
    sap_is_edrap: bool,
    flags_reserved: u32,
    offset: u32,
    size: u32,
    qualities: Vec<u32>,
    loss: bool,
    loss_reserved: u16,
    prediction_pairs: Vec<AriPredictionPair>,
}

impl AriTrackChunk {
    /// A record of a chunk at `offset` from its segment start, `size` bytes
    /// long, every flag clear.
    #[must_use]
    pub fn new(offset: u32, size: u32) -> Self {
        Self {
            offset,
            size,
            ..Self::default()
        }
    }

    /// Set `segment_start_flag`.
    #[must_use]
    pub const fn with_segment_start(mut self, v: bool) -> Self {
        self.segment_start = v;
        self
    }

    /// Set `marker` (the chunk carries a `styp`).
    #[must_use]
    pub const fn with_marker(mut self, v: bool) -> Self {
        self.marker = v;
        self
    }

    /// Set `SAP_type` (three bits on the wire).
    #[must_use]
    pub const fn with_sap_type(mut self, v: u8) -> Self {
        self.sap_type = v;
        self
    }

    /// Set `emsg_flag`.
    #[must_use]
    pub const fn with_emsg(mut self, v: bool) -> Self {
        self.emsg = v;
        self
    }

    /// Set `prft_flag`.
    #[must_use]
    pub const fn with_prft(mut self, v: bool) -> Self {
        self.prft = v;
        self
    }

    /// Set `sap_is_edrap_flag`.
    #[must_use]
    pub const fn with_sap_is_edrap(mut self, v: bool) -> Self {
        self.sap_is_edrap = v;
        self
    }

    /// Set the `quality` values, one per configured quality identifier.
    #[must_use]
    pub fn with_qualities(mut self, v: Vec<u32>) -> Self {
        self.qualities = v;
        self
    }

    /// Set `loss`.
    #[must_use]
    pub const fn with_loss(mut self, v: bool) -> Self {
        self.loss = v;
        self
    }

    /// Set the prediction pairs.
    #[must_use]
    pub fn with_prediction_pairs(mut self, v: Vec<AriPredictionPair>) -> Self {
        self.prediction_pairs = v;
        self
    }

    /// `segment_start_flag`: the chunk starts a segment.
    #[must_use]
    pub const fn segment_start(&self) -> bool {
        self.segment_start
    }

    /// `marker`: the chunk includes at least one `styp`.
    #[must_use]
    pub const fn marker(&self) -> bool {
        self.marker
    }

    /// `SAP_type` of the sample the chunk starts with; 0 is unspecified.
    #[must_use]
    pub const fn sap_type(&self) -> u8 {
        self.sap_type
    }

    /// `emsg_flag`.
    #[must_use]
    pub const fn emsg(&self) -> bool {
        self.emsg
    }

    /// `prft_flag`.
    #[must_use]
    pub const fn prft(&self) -> bool {
        self.prft
    }

    /// `sap_is_edrap_flag`.
    #[must_use]
    pub const fn sap_is_edrap(&self) -> bool {
        self.sap_is_edrap
    }

    /// `offset` of the chunk from the start of its segment.
    #[must_use]
    pub const fn offset(&self) -> u32 {
        self.offset
    }

    /// `size` of the chunk in bytes.
    #[must_use]
    pub const fn size(&self) -> u32 {
        self.size
    }

    /// The `quality` values in configuration order. Each is an unsigned
    /// integer unless its quality scheme defines another type.
    #[must_use]
    pub fn qualities(&self) -> &[u32] {
        &self.qualities
    }

    /// `loss`: the chunk's media data is lost.
    #[must_use]
    pub const fn loss(&self) -> bool {
        self.loss
    }

    /// The prediction pairs.
    #[must_use]
    pub fn prediction_pairs(&self) -> &[AriPredictionPair] {
        &self.prediction_pairs
    }

    fn wire_len(&self) -> usize {
        RECORD_FIXED_LEN
            + self.qualities.len() * U32_LEN
            + RECORD_TAIL_LEN
            + self.prediction_pairs.len() * PAIR_LEN
    }

    fn read(bits: &mut BitReader<'_>, num_quality: usize) -> Result<Self> {
        let segment_start = read_flag(bits, "ari segment_start_flag")?;
        let marker = read_flag(bits, "ari marker")?;
        let sap_type = u8::try_from(read(bits, SAP_TYPE_BITS, "ari SAP_type")?)
            .map_err(|_| Error::InvalidInput("ari SAP_type"))?;
        let emsg = read_flag(bits, "ari emsg_flag")?;
        let prft = read_flag(bits, "ari prft_flag")?;
        let sap_is_edrap = read_flag(bits, "ari sap_is_edrap_flag")?;
        let flags_reserved = u32::try_from(read(bits, RECORD_RESERVED_BITS, "ari reserved")?)
            .map_err(|_| Error::InvalidInput("ari reserved"))?;
        let offset = read_u32(bits, "ari offset")?;
        let size = read_u32(bits, "ari size")?;
        let qualities = (0..num_quality)
            .map(|_| read_u32(bits, "ari quality"))
            .collect::<Result<Vec<_>>>()?;
        let loss = read_flag(bits, "ari loss")?;
        let loss_reserved = u16::try_from(read(bits, LOSS_RESERVED_BITS, "ari reserved")?)
            .map_err(|_| Error::InvalidInput("ari reserved"))?;
        let pairs = read(bits, U8_BITS, "ari num_prediction_pairs")?;
        let prediction_pairs = (0..pairs)
            .map(|_| {
                Ok(AriPredictionPair::new(
                    read_u32(bits, "ari prediction_min_window")?,
                    read_u32(bits, "ari predicted_max_bitrate")?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            segment_start,
            marker,
            sap_type,
            emsg,
            prft,
            sap_is_edrap,
            flags_reserved,
            offset,
            size,
            qualities,
            loss,
            loss_reserved,
            prediction_pairs,
        })
    }

    fn write(&self, bits: &mut BitBuf) -> Result<()> {
        write_flag(bits, self.segment_start, "ari segment_start_flag")?;
        write_flag(bits, self.marker, "ari marker")?;
        write(
            bits,
            u64::from(self.sap_type),
            SAP_TYPE_BITS,
            "ari SAP_type",
        )?;
        write_flag(bits, self.emsg, "ari emsg_flag")?;
        write_flag(bits, self.prft, "ari prft_flag")?;
        write_flag(bits, self.sap_is_edrap, "ari sap_is_edrap_flag")?;
        write(
            bits,
            u64::from(self.flags_reserved),
            RECORD_RESERVED_BITS,
            "ari reserved",
        )?;
        write(bits, u64::from(self.offset), U32_BITS, "ari offset")?;
        write(bits, u64::from(self.size), U32_BITS, "ari size")?;
        for q in &self.qualities {
            write(bits, u64::from(*q), U32_BITS, "ari quality")?;
        }
        write_flag(bits, self.loss, "ari loss")?;
        write(
            bits,
            u64::from(self.loss_reserved),
            LOSS_RESERVED_BITS,
            "ari reserved",
        )?;
        write(
            bits,
            self.prediction_pairs.len() as u64,
            U8_BITS,
            "ari num_prediction_pairs",
        )?;
        for p in &self.prediction_pairs {
            write(
                bits,
                u64::from(p.prediction_min_window),
                U32_BITS,
                "ari prediction_min_window",
            )?;
            write(
                bits,
                u64::from(p.predicted_max_bitrate),
                U32_BITS,
                "ari predicted_max_bitrate",
            )?;
        }
        Ok(())
    }
}

/// One ARI sample (`CmafAriFormatStruct`, M.2.2): a record per configured
/// track, in the configuration's `track_id` order, for the CMAF chunks whose
/// `baseMediaDecodeTime` equals the sample time (M.2.1).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CmafAriSample {
    chunks: Vec<AriTrackChunk>,
}

impl CmafAriSample {
    /// A sample from its records, in configuration track order.
    #[must_use]
    pub fn new(chunks: Vec<AriTrackChunk>) -> Self {
        Self { chunks }
    }

    /// The records, in configuration track order.
    #[must_use]
    pub fn chunks(&self) -> &[AriTrackChunk] {
        &self.chunks
    }

    /// The record of `track_id` under `config`.
    #[must_use]
    pub fn chunk_of(
        &self,
        config: &CmafAriConfigurationBox,
        track_id: u32,
    ) -> Option<&AriTrackChunk> {
        let at = config.track_ids.iter().position(|t| *t == track_id)?;
        self.chunks.get(at)
    }

    /// Whether this sample has the layout `config` describes: one record per
    /// track and one `quality` per quality identifier in each record.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] naming the count that differs.
    pub fn check_against(&self, config: &CmafAriConfigurationBox) -> Result<()> {
        if self.chunks.len() != config.track_ids.len() {
            return Err(Error::InvalidInput("ari sample record count != num_tracks"));
        }
        if self
            .chunks
            .iter()
            .any(|c| c.qualities.len() != config.quality_identifiers.len())
        {
            return Err(Error::InvalidInput(
                "ari quality count != num_quality_indicators",
            ));
        }
        Ok(())
    }
}

impl CmafAriSample {
    /// Parse a sample laid out by `config` (its track and quality counts).
    ///
    /// # Errors
    /// [`Error`] for a short sample or bytes after its last record.
    pub fn parse_sample(bytes: &[u8], config: &CmafAriConfigurationBox) -> Result<Self> {
        let mut bits = BitReader::new(bytes);
        let chunks = config
            .track_ids
            .iter()
            .map(|_| AriTrackChunk::read(&mut bits, config.quality_identifiers.len()))
            .collect::<Result<Vec<_>>>()?;
        if bits.bits_remaining() != 0 {
            return Err(Error::InvalidInput("ari sample trailing bytes"));
        }
        Ok(Self { chunks })
    }
}

impl Serialize for CmafAriSample {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.chunks.iter().map(AriTrackChunk::wire_len).sum()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        broadcast_core::len::need_out(buf, need, "ari sample")?;
        let mut bits = BitBuf::new();
        for c in &self.chunks {
            c.write(&mut bits)?;
        }
        let bytes = bits.into_vec();
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}
