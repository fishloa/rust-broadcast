use super::support::*;
use super::*;

// Ac3SampleEntry (ac-3) — ETSI TS 102 366 §F.3
// ---------------------------------------------------------------------------

/// AC-3 audio sample entry (`ac-3`) — ETSI TS 102 366 §F.3.
///
/// Same AudioSampleEntry fixed fields as [`Mp4aSampleEntry`], then a `dac3`
/// config box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Ac3SampleEntry {
    /// The SampleEntry `reserved[6]` bytes (§8.5.2.2), written back verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// `entry_version`: 0 for a plain `AudioSampleEntry` (§12.2.3), 1 for an
    /// [`AudioSampleEntryV1`] (§12.2.3.2) whose real rate lives in a
    /// [`SamplingRateBox`] among `config_boxes`, or any other value a
    /// QuickTime sound description carried.
    ///
    /// Stored and written back **verbatim** — the field used to be re-derived
    /// as 0-or-1 on serialize, which silently rewrote a QuickTime v2 (`02 00`)
    /// entry as v0 on any parse -> serialize round trip.
    pub entry_version: u16,
    /// The six bytes following `entry_version` in the fixed 8-byte block
    /// (QuickTime's `revision_level` + `vendor`, ISO/IEC 14496-12:2026's
    /// `reserved[3]`). Written back verbatim so a real file round-trips.
    pub reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    /// The one-based index of the data reference entry locating this sample's media data.
    pub data_reference_index: u16,
    /// The number of audio channels declared by the sample entry.
    pub channelcount: u16,
    /// The sample size in bits declared by the sample entry; 16 is the usual PCM size.
    pub samplesize: u16,
    /// The `pre_defined` + `reserved` pair (ISO/IEC 14496-12:2026 §12.2.3) — or, in
    /// a QuickTime sound description, `compression_ID` + `packet_size`.
    /// QuickTime's VBR marker is `compression_ID = -2` (`ff fe`), so this is
    /// not always zero and must survive a round trip.
    pub compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    /// The sampling rate as a 16.16 fixed-point value; an `srat` box carries rates that do not fit.
    pub samplerate: u32,
    /// The QuickTime version 1/2 extension, when the entry carries one.
    pub quicktime: Option<QuickTimeSound>,
    /// The codec configuration boxes after the fixed sample-entry fields, in wire order.
    pub config_boxes: Vec<OpaqueBox>,
    /// Bytes after the last complete child, kept verbatim.
    pub trailing: Vec<u8>,
}

impl Serialize for Ac3SampleEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        audio_sample_entry_serialized_len(&self.quicktime, &self.config_boxes, &self.trailing)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: b"ac-3",
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.compression_id_and_packet_size,
                samplerate: self.samplerate,
                quicktime: &self.quicktime,
                config_boxes: &self.config_boxes,
                trailing: &self.trailing,
            },
        )
    }
}

// ---------------------------------------------------------------------------
// Ec3SampleEntry (ec-3) — ETSI TS 102 366 §F.5
// ---------------------------------------------------------------------------

/// E-AC-3 audio sample entry (`ec-3`) — ETSI TS 102 366 §F.5.
///
/// Same AudioSampleEntry fixed fields as [`Mp4aSampleEntry`], then a `dec3`
/// config box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Ec3SampleEntry {
    /// The SampleEntry `reserved[6]` bytes (§8.5.2.2), written back verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// `entry_version`: 0 for a plain `AudioSampleEntry` (§12.2.3), 1 for an
    /// [`AudioSampleEntryV1`] (§12.2.3.2) whose real rate lives in a
    /// [`SamplingRateBox`] among `config_boxes`, or any other value a
    /// QuickTime sound description carried.
    ///
    /// Stored and written back **verbatim** — the field used to be re-derived
    /// as 0-or-1 on serialize, which silently rewrote a QuickTime v2 (`02 00`)
    /// entry as v0 on any parse -> serialize round trip.
    pub entry_version: u16,
    /// The six bytes following `entry_version` in the fixed 8-byte block
    /// (QuickTime's `revision_level` + `vendor`, ISO/IEC 14496-12:2026's
    /// `reserved[3]`). Written back verbatim so a real file round-trips.
    pub reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    /// The one-based index of the data reference entry locating this sample's media data.
    pub data_reference_index: u16,
    /// The number of audio channels declared by the sample entry.
    pub channelcount: u16,
    /// The sample size in bits declared by the sample entry; 16 is the usual PCM size.
    pub samplesize: u16,
    /// The `pre_defined` + `reserved` pair (ISO/IEC 14496-12:2026 §12.2.3) — or, in
    /// a QuickTime sound description, `compression_ID` + `packet_size`.
    /// QuickTime's VBR marker is `compression_ID = -2` (`ff fe`), so this is
    /// not always zero and must survive a round trip.
    pub compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    /// The sampling rate as a 16.16 fixed-point value; an `srat` box carries rates that do not fit.
    pub samplerate: u32,
    /// The QuickTime version 1/2 extension, when the entry carries one.
    pub quicktime: Option<QuickTimeSound>,
    /// The codec configuration boxes after the fixed sample-entry fields, in wire order.
    pub config_boxes: Vec<OpaqueBox>,
    /// Bytes after the last complete child, kept verbatim.
    pub trailing: Vec<u8>,
}

impl Serialize for Ec3SampleEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        audio_sample_entry_serialized_len(&self.quicktime, &self.config_boxes, &self.trailing)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: b"ec-3",
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.compression_id_and_packet_size,
                samplerate: self.samplerate,
                quicktime: &self.quicktime,
                config_boxes: &self.config_boxes,
                trailing: &self.trailing,
            },
        )
    }
}

// ---------------------------------------------------------------------------
// OpusSampleEntry (Opus) / FlacSampleEntry (fLaC) / Ac4SampleEntry (ac-4)
// ---------------------------------------------------------------------------

/// Opus audio sample entry (`Opus`) — Opus-in-ISOBMFF §4.3.2.
///
/// Same AudioSampleEntry fixed fields as [`Mp4aSampleEntry`], then a `dOps` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct OpusSampleEntry {
    /// The SampleEntry `reserved[6]` bytes (§8.5.2.2), written back verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// `entry_version`: 0 for a plain `AudioSampleEntry` (§12.2.3), 1 for an
    /// [`AudioSampleEntryV1`] (§12.2.3.2) whose real rate lives in a
    /// [`SamplingRateBox`] among `config_boxes`, or any other value a
    /// QuickTime sound description carried.
    ///
    /// Stored and written back **verbatim** — the field used to be re-derived
    /// as 0-or-1 on serialize, which silently rewrote a QuickTime v2 (`02 00`)
    /// entry as v0 on any parse -> serialize round trip.
    pub entry_version: u16,
    /// The six bytes following `entry_version` in the fixed 8-byte block
    /// (QuickTime's `revision_level` + `vendor`, ISO/IEC 14496-12:2026's
    /// `reserved[3]`). Written back verbatim so a real file round-trips.
    pub reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    /// The one-based index of the data reference entry locating this sample's media data. (ISO/IEC 14496-12:2026 §4.3.2.)
    pub data_reference_index: u16,
    /// The number of audio channels declared by the sample entry. (ISO/IEC 14496-12:2026 §4.3.2.)
    pub channelcount: u16,
    /// The sample size in bits declared by the sample entry; 16 is the usual PCM size. (ISO/IEC 14496-12:2026 §4.3.2.)
    pub samplesize: u16,
    /// The `pre_defined` + `reserved` pair (ISO/IEC 14496-12:2026 §12.2.3) — or, in
    /// a QuickTime sound description, `compression_ID` + `packet_size`.
    /// QuickTime's VBR marker is `compression_ID = -2` (`ff fe`), so this is
    /// not always zero and must survive a round trip.
    pub compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    /// The sampling rate as a 16.16 fixed-point value; an `srat` box carries rates that do not fit. (ISO/IEC 14496-12:2026 §4.3.2.)
    pub samplerate: u32,
    /// The QuickTime version 1/2 extension, when the entry carries one.
    pub quicktime: Option<QuickTimeSound>,
    /// The codec configuration boxes after the fixed sample-entry fields, in wire order. (ISO/IEC 14496-12:2026 §4.3.2.)
    pub config_boxes: Vec<OpaqueBox>,
    /// Bytes after the last complete child, kept verbatim.
    pub trailing: Vec<u8>,
}

impl Serialize for OpusSampleEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        audio_sample_entry_serialized_len(&self.quicktime, &self.config_boxes, &self.trailing)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: b"Opus",
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.compression_id_and_packet_size,
                samplerate: self.samplerate,
                quicktime: &self.quicktime,
                config_boxes: &self.config_boxes,
                trailing: &self.trailing,
            },
        )
    }
}

impl<'a> Parse<'a> for OpusSampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let e = parse_audio_sample_entry(bytes, "Opus")?;
        Ok(Self {
            reserved: e.reserved,
            entry_version: e.entry_version,
            reserved_1: e.reserved_1,
            data_reference_index: e.data_reference_index,
            channelcount: e.channelcount,
            samplesize: e.samplesize,
            compression_id_and_packet_size: e.compression_id_and_packet_size,
            samplerate: e.samplerate,
            quicktime: e.quicktime,
            config_boxes: e.config_boxes,
            trailing: e.trailing,
        })
    }
}

/// FLAC audio sample entry (`fLaC`) — FLAC-in-ISOBMFF.
///
/// Same AudioSampleEntry fixed fields as [`Mp4aSampleEntry`], then a `dfLa` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct FlacSampleEntry {
    /// The SampleEntry `reserved[6]` bytes (§8.5.2.2), written back verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// `entry_version`: 0 for a plain `AudioSampleEntry` (§12.2.3), 1 for an
    /// [`AudioSampleEntryV1`] (§12.2.3.2) whose real rate lives in a
    /// [`SamplingRateBox`] among `config_boxes`, or any other value a
    /// QuickTime sound description carried.
    ///
    /// Stored and written back **verbatim** — the field used to be re-derived
    /// as 0-or-1 on serialize, which silently rewrote a QuickTime v2 (`02 00`)
    /// entry as v0 on any parse -> serialize round trip.
    pub entry_version: u16,
    /// The six bytes following `entry_version` in the fixed 8-byte block
    /// (QuickTime's `revision_level` + `vendor`, ISO/IEC 14496-12:2026's
    /// `reserved[3]`). Written back verbatim so a real file round-trips.
    pub reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    /// The one-based index of the data reference entry locating this sample's media data.
    pub data_reference_index: u16,
    /// The number of audio channels declared by the sample entry.
    pub channelcount: u16,
    /// The sample size in bits declared by the sample entry; 16 is the usual PCM size.
    pub samplesize: u16,
    /// The `pre_defined` + `reserved` pair (ISO/IEC 14496-12:2026 §12.2.3) — or, in
    /// a QuickTime sound description, `compression_ID` + `packet_size`.
    /// QuickTime's VBR marker is `compression_ID = -2` (`ff fe`), so this is
    /// not always zero and must survive a round trip.
    pub compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    /// The sampling rate as a 16.16 fixed-point value; an `srat` box carries rates that do not fit.
    pub samplerate: u32,
    /// The QuickTime version 1/2 extension, when the entry carries one.
    pub quicktime: Option<QuickTimeSound>,
    /// The codec configuration boxes after the fixed sample-entry fields, in wire order.
    pub config_boxes: Vec<OpaqueBox>,
    /// Bytes after the last complete child, kept verbatim.
    pub trailing: Vec<u8>,
}

impl Serialize for FlacSampleEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        audio_sample_entry_serialized_len(&self.quicktime, &self.config_boxes, &self.trailing)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: b"fLaC",
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.compression_id_and_packet_size,
                samplerate: self.samplerate,
                quicktime: &self.quicktime,
                config_boxes: &self.config_boxes,
                trailing: &self.trailing,
            },
        )
    }
}

impl<'a> Parse<'a> for FlacSampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let e = parse_audio_sample_entry(bytes, "fLaC")?;
        Ok(Self {
            reserved: e.reserved,
            entry_version: e.entry_version,
            reserved_1: e.reserved_1,
            data_reference_index: e.data_reference_index,
            channelcount: e.channelcount,
            samplesize: e.samplesize,
            compression_id_and_packet_size: e.compression_id_and_packet_size,
            samplerate: e.samplerate,
            quicktime: e.quicktime,
            config_boxes: e.config_boxes,
            trailing: e.trailing,
        })
    }
}

/// AC-4 audio sample entry (`ac-4`) — ETSI TS 103 190-2 §E.4.
///
/// Same AudioSampleEntry fixed fields as [`Mp4aSampleEntry`], then a `dac4` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Ac4SampleEntry {
    /// The SampleEntry `reserved[6]` bytes (§8.5.2.2), written back verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// `entry_version`: 0 for a plain `AudioSampleEntry` (§12.2.3), 1 for an
    /// [`AudioSampleEntryV1`] (§12.2.3.2) whose real rate lives in a
    /// [`SamplingRateBox`] among `config_boxes`, or any other value a
    /// QuickTime sound description carried.
    ///
    /// Stored and written back **verbatim** — the field used to be re-derived
    /// as 0-or-1 on serialize, which silently rewrote a QuickTime v2 (`02 00`)
    /// entry as v0 on any parse -> serialize round trip.
    pub entry_version: u16,
    /// The six bytes following `entry_version` in the fixed 8-byte block
    /// (QuickTime's `revision_level` + `vendor`, ISO/IEC 14496-12:2026's
    /// `reserved[3]`). Written back verbatim so a real file round-trips.
    pub reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    /// The one-based index of the data reference entry locating this sample's media data.
    pub data_reference_index: u16,
    /// The number of audio channels declared by the sample entry.
    pub channelcount: u16,
    /// The sample size in bits declared by the sample entry; 16 is the usual PCM size.
    pub samplesize: u16,
    /// The `pre_defined` + `reserved` pair (ISO/IEC 14496-12:2026 §12.2.3) — or, in
    /// a QuickTime sound description, `compression_ID` + `packet_size`.
    /// QuickTime's VBR marker is `compression_ID = -2` (`ff fe`), so this is
    /// not always zero and must survive a round trip.
    pub compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    /// The sampling rate as a 16.16 fixed-point value; an `srat` box carries rates that do not fit.
    pub samplerate: u32,
    /// The QuickTime version 1/2 extension, when the entry carries one.
    pub quicktime: Option<QuickTimeSound>,
    /// The codec configuration boxes after the fixed sample-entry fields, in wire order.
    pub config_boxes: Vec<OpaqueBox>,
    /// Bytes after the last complete child, kept verbatim.
    pub trailing: Vec<u8>,
}

impl Serialize for Ac4SampleEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        audio_sample_entry_serialized_len(&self.quicktime, &self.config_boxes, &self.trailing)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: b"ac-4",
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.compression_id_and_packet_size,
                samplerate: self.samplerate,
                quicktime: &self.quicktime,
                config_boxes: &self.config_boxes,
                trailing: &self.trailing,
            },
        )
    }
}

impl<'a> Parse<'a> for Ac4SampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let e = parse_audio_sample_entry(bytes, "ac-4")?;
        Ok(Self {
            reserved: e.reserved,
            entry_version: e.entry_version,
            reserved_1: e.reserved_1,
            data_reference_index: e.data_reference_index,
            channelcount: e.channelcount,
            samplesize: e.samplesize,
            compression_id_and_packet_size: e.compression_id_and_packet_size,
            samplerate: e.samplerate,
            quicktime: e.quicktime,
            config_boxes: e.config_boxes,
            trailing: e.trailing,
        })
    }
}

// ---------------------------------------------------------------------------
// DtsSampleEntry (dtsc / dtsh / dtsl / dtse) — ETSI TS 102 114 §E.2
// ---------------------------------------------------------------------------

/// DTS audio sample entry (`dtsc`, `dtsh`, `dtsl`, `dtse`) — ETSI TS 102 114 §E.2.
///
/// Same AudioSampleEntry fixed fields as [`Mp4aSampleEntry`], then a `ddts` box
/// carrying the [`crate::dts::DtsSpecificBox`].  The `codec_type` field records
/// which of the four DTS FourCCs (`dtsc`/`dtsh`/`dtsl`/`dtse`) was parsed or built.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DtsSampleEntry {
    /// The SampleEntry `reserved[6]` bytes (§8.5.2.2), written back verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// The FourCC of this sample entry — one of `dtsc`, `dtsh`, `dtsl`, `dtse`.
    pub codec_type: [u8; BOX_TYPE_SIZE],
    /// `entry_version`: 0 for a plain `AudioSampleEntry` (§12.2.3), 1 for an
    /// [`AudioSampleEntryV1`] (§12.2.3.2) whose real rate lives in a
    /// [`SamplingRateBox`] among `config_boxes`, or any other value a
    /// QuickTime sound description carried.
    ///
    /// Stored and written back **verbatim** — the field used to be re-derived
    /// as 0-or-1 on serialize, which silently rewrote a QuickTime v2 (`02 00`)
    /// entry as v0 on any parse -> serialize round trip.
    pub entry_version: u16,
    /// The six bytes following `entry_version` in the fixed 8-byte block
    /// (QuickTime's `revision_level` + `vendor`, ISO/IEC 14496-12:2026's
    /// `reserved[3]`). Written back verbatim so a real file round-trips.
    pub reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    /// The one-based index of the data reference entry locating this sample's media data.
    pub data_reference_index: u16,
    /// The number of audio channels declared by the sample entry.
    pub channelcount: u16,
    /// The sample size in bits declared by the sample entry; 16 is the usual PCM size.
    pub samplesize: u16,
    /// The `pre_defined` + `reserved` pair (ISO/IEC 14496-12:2026 §12.2.3) — or, in
    /// a QuickTime sound description, `compression_ID` + `packet_size`.
    /// QuickTime's VBR marker is `compression_ID = -2` (`ff fe`), so this is
    /// not always zero and must survive a round trip.
    pub compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    /// The sampling rate as a 16.16 fixed-point value; an `srat` box carries rates that do not fit.
    pub samplerate: u32,
    /// Config and any extra child boxes (typically one `ddts`).
    pub quicktime: Option<QuickTimeSound>,
    /// The codec configuration boxes after the fixed sample-entry fields, in wire order.
    pub config_boxes: Vec<OpaqueBox>,
    /// Bytes after the last complete child, kept verbatim.
    pub trailing: Vec<u8>,
}

impl Serialize for DtsSampleEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        audio_sample_entry_serialized_len(&self.quicktime, &self.config_boxes, &self.trailing)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: &self.codec_type,
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.compression_id_and_packet_size,
                samplerate: self.samplerate,
                quicktime: &self.quicktime,
                config_boxes: &self.config_boxes,
                trailing: &self.trailing,
            },
        )
    }
}

impl<'a> Parse<'a> for DtsSampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(bytes, BOX_HEADER_MIN_SIZE, "DtsSampleEntry")?;
        let mut codec_type = [0u8; BOX_TYPE_SIZE];
        codec_type.copy_from_slice(&bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
        let e = parse_audio_sample_entry(bytes, "DtsSampleEntry")?;
        Ok(Self {
            codec_type,
            reserved: e.reserved,
            entry_version: e.entry_version,
            reserved_1: e.reserved_1,
            data_reference_index: e.data_reference_index,
            channelcount: e.channelcount,
            samplesize: e.samplesize,
            compression_id_and_packet_size: e.compression_id_and_packet_size,
            samplerate: e.samplerate,
            quicktime: e.quicktime,
            config_boxes: e.config_boxes,
            trailing: e.trailing,
        })
    }
}

// ---------------------------------------------------------------------------
// MhaSampleEntry (mha1 / mha2 / mhm1 / mhm2) — ISO/IEC 23008-3 §20
// ---------------------------------------------------------------------------

/// MPEG-H 3D Audio sample entry (`mha1`, `mha2`, `mhm1`, `mhm2`) — ISO/IEC 23008-3 §20.
///
/// Same AudioSampleEntry fixed fields as [`Mp4aSampleEntry`], then an `mhaC` box
/// (mandatory for `mha1`/`mha2`; optional for `mhm1`/`mhm2`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MhaSampleEntry {
    /// The SampleEntry `reserved[6]` bytes (§8.5.2.2), written back verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// The FourCC of this sample entry — one of `mha1`, `mha2`, `mhm1`, `mhm2`.
    pub codec_type: [u8; BOX_TYPE_SIZE],
    /// `entry_version`: 0 for a plain `AudioSampleEntry` (§12.2.3), 1 for an
    /// [`AudioSampleEntryV1`] (§12.2.3.2) whose real rate lives in a
    /// [`SamplingRateBox`] among `config_boxes`, or any other value a
    /// QuickTime sound description carried.
    ///
    /// Stored and written back **verbatim** — the field used to be re-derived
    /// as 0-or-1 on serialize, which silently rewrote a QuickTime v2 (`02 00`)
    /// entry as v0 on any parse -> serialize round trip.
    pub entry_version: u16,
    /// The six bytes following `entry_version` in the fixed 8-byte block
    /// (QuickTime's `revision_level` + `vendor`, ISO/IEC 14496-12:2026's
    /// `reserved[3]`). Written back verbatim so a real file round-trips.
    pub reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    /// The one-based index of the data reference entry locating this sample's media data. (ISO/IEC 14496-12:2026 §20.)
    pub data_reference_index: u16,
    /// The number of audio channels declared by the sample entry. (ISO/IEC 14496-12:2026 §20.)
    pub channelcount: u16,
    /// The sample size in bits declared by the sample entry; 16 is the usual PCM size. (ISO/IEC 14496-12:2026 §20.)
    pub samplesize: u16,
    /// The `pre_defined` + `reserved` pair (ISO/IEC 14496-12:2026 §12.2.3) — or, in
    /// a QuickTime sound description, `compression_ID` + `packet_size`.
    /// QuickTime's VBR marker is `compression_ID = -2` (`ff fe`), so this is
    /// not always zero and must survive a round trip.
    pub compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    /// The sampling rate as a 16.16 fixed-point value; an `srat` box carries rates that do not fit. (ISO/IEC 14496-12:2026 §20.)
    pub samplerate: u32,
    /// Config and any extra child boxes (typically one `mhaC`).
    pub quicktime: Option<QuickTimeSound>,
    /// The codec configuration boxes after the fixed sample-entry fields, in wire order. (ISO/IEC 14496-12:2026 §20.)
    pub config_boxes: Vec<OpaqueBox>,
    /// Bytes after the last complete child, kept verbatim.
    pub trailing: Vec<u8>,
}

impl Serialize for MhaSampleEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        audio_sample_entry_serialized_len(&self.quicktime, &self.config_boxes, &self.trailing)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: &self.codec_type,
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.compression_id_and_packet_size,
                samplerate: self.samplerate,
                quicktime: &self.quicktime,
                config_boxes: &self.config_boxes,
                trailing: &self.trailing,
            },
        )
    }
}

impl<'a> Parse<'a> for MhaSampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(bytes, BOX_HEADER_MIN_SIZE, "MhaSampleEntry")?;
        let mut codec_type = [0u8; BOX_TYPE_SIZE];
        codec_type.copy_from_slice(&bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
        let e = parse_audio_sample_entry(bytes, "MhaSampleEntry")?;
        Ok(Self {
            codec_type,
            reserved: e.reserved,
            entry_version: e.entry_version,
            reserved_1: e.reserved_1,
            data_reference_index: e.data_reference_index,
            channelcount: e.channelcount,
            samplesize: e.samplesize,
            compression_id_and_packet_size: e.compression_id_and_packet_size,
            samplerate: e.samplerate,
            quicktime: e.quicktime,
            config_boxes: e.config_boxes,
            trailing: e.trailing,
        })
    }
}

// ---------------------------------------------------------------------------
// Shared audio sample entry parse/serialize helpers
// ---------------------------------------------------------------------------

/// Fixed bytes of an audio sample entry body after the box header (§12.2.3.2).
pub(super) const AUDIO_SAMPLE_ENTRY_FIXED_LEN: usize = crate::quicktime::sound::V0_FIXED_LEN;

/// The protected visual sample entry type (§13.4.1).
pub(super) const ENCV: [u8; BOX_TYPE_SIZE] = *b"encv";
/// The protected audio sample entry type (§13.4.1).
pub(super) const ENCA: [u8; BOX_TYPE_SIZE] = *b"enca";

/// Offset of `data_reference_index` in an audio sample entry body (§12.2.3.2).
pub(super) const AUDIO_SAMPLE_ENTRY_DATA_REFERENCE_INDEX_OFFSET: usize = 6;
/// Offset of `entry_version` in an audio sample entry body (§12.2.3.2).
pub(super) const AUDIO_SAMPLE_ENTRY_ENTRY_VERSION_OFFSET: usize = 8;
/// Offset of `reserved[3]` in an audio sample entry body (§12.2.3.2).
pub(super) const AUDIO_SAMPLE_ENTRY_RESERVED_OFFSET: usize = 10;
/// Offset of `channelcount` in an audio sample entry body (§12.2.3.2).
pub(super) const AUDIO_SAMPLE_ENTRY_CHANNELCOUNT_OFFSET: usize = 16;
/// Offset of `samplesize` in an audio sample entry body (§12.2.3.2).
pub(super) const AUDIO_SAMPLE_ENTRY_SAMPLESIZE_OFFSET: usize = 18;
/// Offset of `pre_defined`/`reserved` in an audio sample entry body (§12.2.3.2).
pub(super) const AUDIO_SAMPLE_ENTRY_COMPRESSION_OFFSET: usize = 20;
/// Offset of `samplerate` in an audio sample entry body (§12.2.3.2).
pub(super) const AUDIO_SAMPLE_ENTRY_SAMPLERATE_OFFSET: usize = 24;

/// Parse an AudioSampleEntry-derived box (28-byte fixed prefix + config boxes).
///
/// The fixed fields parsed out of an audio sample entry, plus its config
/// children.
///
/// `entry_version` is 0 for a plain `AudioSampleEntry`, 1 for an
/// `AudioSampleEntryV1` (ISO/IEC 14496-12:2026 §12.2.3.2)
/// or any other value a QuickTime sound description carried; every form shares
/// the 28-byte fixed layout. Every field is preserved verbatim, including the
/// ones this crate does not interpret (QuickTime's `revision_level`/`vendor`
/// and `compression_ID`/`packet_size`), so a real file round-trips
/// byte-exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub(crate) struct ParsedAudioSampleEntry {
    pub(crate) reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    pub(crate) entry_version: u16,
    pub(crate) reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    pub(crate) data_reference_index: u16,
    pub(crate) channelcount: u16,
    pub(crate) samplesize: u16,
    pub(crate) compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    pub(crate) samplerate: u32,
    pub(crate) quicktime: Option<QuickTimeSound>,
    pub(crate) config_boxes: Vec<OpaqueBox>,
    pub(crate) trailing: Vec<u8>,
}

impl ParsedAudioSampleEntry {
    /// Bytes of the fixed part before the children: the ISO audio fields
    /// plus any QuickTime version 1/2 extension.
    pub(crate) fn fixed_len(&self) -> usize {
        crate::quicktime::sound::fixed_len(&self.quicktime)
    }
}

pub(crate) fn parse_audio_sample_entry(
    bytes: &[u8],
    what: &'static str,
) -> Result<ParsedAudioSampleEntry> {
    let body = crate::box_types::box_body(bytes, AUDIO_SAMPLE_ENTRY_FIXED_LEN, what)?;
    let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
    reserved.copy_from_slice(&body[..SAMPLE_ENTRY_RESERVED_LEN]);
    let entry_version =
        Reader::at(body, AUDIO_SAMPLE_ENTRY_ENTRY_VERSION_OFFSET).u16("entry_version")?;
    let mut reserved_1 = [0u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN];
    reserved_1.copy_from_slice(
        &body[AUDIO_SAMPLE_ENTRY_RESERVED_OFFSET
            ..AUDIO_SAMPLE_ENTRY_RESERVED_OFFSET + AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    );
    let dri = Reader::at(body, AUDIO_SAMPLE_ENTRY_DATA_REFERENCE_INDEX_OFFSET).u16("dri")?;
    let chan = Reader::at(body, AUDIO_SAMPLE_ENTRY_CHANNELCOUNT_OFFSET).u16("chan")?;
    let samp_sz = Reader::at(body, AUDIO_SAMPLE_ENTRY_SAMPLESIZE_OFFSET).u16("samp_sz")?;
    let mut compression_id_and_packet_size = [0u8; core::mem::size_of::<u32>()];
    compression_id_and_packet_size.copy_from_slice(
        &body[AUDIO_SAMPLE_ENTRY_COMPRESSION_OFFSET
            ..AUDIO_SAMPLE_ENTRY_COMPRESSION_OFFSET + core::mem::size_of::<u32>()],
    );
    let sr = Reader::at(body, AUDIO_SAMPLE_ENTRY_SAMPLERATE_OFFSET).u32("sr")?;
    let (quicktime, children_at) = crate::quicktime::sound::parse_extension(bytes, body)?;

    let (config_boxes, trailing) =
        crate::box_support::capture_children(body.get(children_at..).unwrap_or(&[])).into_parts();
    Ok(ParsedAudioSampleEntry {
        reserved,
        entry_version,
        reserved_1,
        data_reference_index: dri,
        channelcount: chan,
        samplesize: samp_sz,
        compression_id_and_packet_size,
        samplerate: sr,
        quicktime,
        config_boxes,
        trailing,
    })
}

impl<'a> Parse<'a> for Ac3SampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let e = parse_audio_sample_entry(bytes, "ac-3")?;
        Ok(Self {
            reserved: e.reserved,
            entry_version: e.entry_version,
            reserved_1: e.reserved_1,
            data_reference_index: e.data_reference_index,
            channelcount: e.channelcount,
            samplesize: e.samplesize,
            compression_id_and_packet_size: e.compression_id_and_packet_size,
            samplerate: e.samplerate,
            quicktime: e.quicktime,
            config_boxes: e.config_boxes,
            trailing: e.trailing,
        })
    }
}

impl<'a> Parse<'a> for Ec3SampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let e = parse_audio_sample_entry(bytes, "ec-3")?;
        Ok(Self {
            reserved: e.reserved,
            entry_version: e.entry_version,
            reserved_1: e.reserved_1,
            data_reference_index: e.data_reference_index,
            channelcount: e.channelcount,
            samplesize: e.samplesize,
            compression_id_and_packet_size: e.compression_id_and_packet_size,
            samplerate: e.samplerate,
            quicktime: e.quicktime,
            config_boxes: e.config_boxes,
            trailing: e.trailing,
        })
    }
}

pub(crate) fn audio_sample_entry_serialized_len(
    quicktime: &Option<QuickTimeSound>,
    config_boxes: &[OpaqueBox],
    trailing: &[u8],
) -> usize {
    let mut n = BOX_HEADER_MIN_SIZE + crate::quicktime::sound::fixed_len(quicktime);
    for c in config_boxes {
        n += c.serialized_len();
    }
    n += trailing.len();
    crate::box_types::box_len(n)
}

/// The shared fixed fields of an audio sample entry, grouped so the writer
/// stays within the argument-count lint.
pub(crate) struct AudioSampleEntryFields<'a> {
    pub(crate) fourcc: &'a [u8; BOX_TYPE_SIZE],
    pub(crate) reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    pub(crate) entry_version: u16,
    pub(crate) reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    pub(crate) data_reference_index: u16,
    pub(crate) channelcount: u16,
    pub(crate) samplesize: u16,
    pub(crate) compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    pub(crate) samplerate: u32,
    pub(crate) quicktime: &'a Option<QuickTimeSound>,
    pub(crate) config_boxes: &'a [OpaqueBox],
    pub(crate) trailing: &'a [u8],
}

pub(crate) fn serialize_audio_sample_entry(
    buf: &mut [u8],
    f: AudioSampleEntryFields<'_>,
) -> Result<usize> {
    let config_boxes = f.config_boxes;
    let need = audio_sample_entry_serialized_len(f.quicktime, config_boxes, f.trailing);
    need_out(buf, need, "serialize_audio_sample_entry")?;
    let mut c = 0usize;
    c += crate::box_types::write_box_header(buf, f.fourcc, need)?;
    // SampleEntry: `reserved[6]` (written from the parsed value: a QuickTime
    // writer may carry its own bytes there) + data_reference_index(2).
    let u16_len = core::mem::size_of::<u16>();
    buf[c..c + SAMPLE_ENTRY_RESERVED_LEN].copy_from_slice(&f.reserved);
    c += SAMPLE_ENTRY_RESERVED_LEN;
    buf[c..c + u16_len].copy_from_slice(&f.data_reference_index.to_be_bytes());
    c += u16_len;
    // The 8-byte block: `entry_version` (0 for a plain AudioSampleEntry
    // §12.2.3, 1 for an AudioSampleEntryV1 §12.2.3.2, or whatever a QuickTime
    // sound description carried) followed by 6 bytes that are
    // `reserved[3]`/`revision_level`+`vendor`. Both are written back verbatim:
    // re-deriving them rewrote a QuickTime entry as v0 on re-serialize.
    buf[c..c + u16_len].copy_from_slice(&f.entry_version.to_be_bytes());
    let reserved_at = c + u16_len;
    buf[reserved_at..reserved_at + AUDIO_SAMPLE_ENTRY_RESERVED_LEN].copy_from_slice(&f.reserved_1);
    c += u16_len + AUDIO_SAMPLE_ENTRY_RESERVED_LEN;
    match f.quicktime {
        Some(extension @ QuickTimeSound::V2(_)) => {
            c += crate::quicktime::sound::write_extension(&mut buf[c..], extension)?;
        }
        extension => {
            write_audio_fixed_fields(buf, &mut c, &f);
            if let Some(extension) = extension {
                c += crate::quicktime::sound::write_extension(&mut buf[c..], extension)?;
            }
        }
    }
    for cb in config_boxes {
        c += cb.serialize_into(&mut buf[c..])?;
    }
    buf[c..c + f.trailing.len()].copy_from_slice(f.trailing);
    c += f.trailing.len();
    Ok(c)
}

/// Write the 12 bytes of ISO `AudioSampleEntry` fields that precede the
/// version 1 extension or the children of a version 0 entry (§12.2.3).
pub(super) fn write_audio_fixed_fields(
    buf: &mut [u8],
    c: &mut usize,
    f: &AudioSampleEntryFields<'_>,
) {
    let u16_len = core::mem::size_of::<u16>();
    let u32_len = core::mem::size_of::<u32>();
    buf[*c..*c + u16_len].copy_from_slice(&f.channelcount.to_be_bytes());
    *c += u16_len;
    buf[*c..*c + u16_len].copy_from_slice(&f.samplesize.to_be_bytes());
    *c += u16_len;
    // `pre_defined`(16) + `reserved`(16) — QuickTime's `compression_ID` +
    // `packet_size`. Written from the parsed value, not zeroed: QuickTime marks
    // VBR audio with `compression_ID = -2`, so zeroing would corrupt it.
    buf[*c..*c + u32_len].copy_from_slice(&f.compression_id_and_packet_size);
    *c += u32_len;
    buf[*c..*c + u32_len].copy_from_slice(&f.samplerate.to_be_bytes());
    *c += u32_len;
}

// ---------------------------------------------------------------------------
// Mp4aSampleEntry (existing — refactored to use helpers)
// ---------------------------------------------------------------------------

impl<'a> Parse<'a> for Mp4aSampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        // bytes is a full box with 8-byte header; fields start at bytes[8]
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + AUDIO_SAMPLE_ENTRY_FIXED_LEN,
            "mp4a",
        )?;
        let mut codec_type = [0u8; BOX_TYPE_SIZE];
        codec_type.copy_from_slice(&bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
        let e = parse_audio_sample_entry(bytes, "mp4a")?;
        Ok(Self {
            codec_type,
            reserved: e.reserved,
            entry_version: e.entry_version,
            reserved_1: e.reserved_1,
            data_reference_index: e.data_reference_index,
            channelcount: e.channelcount,
            samplesize: e.samplesize,
            compression_id_and_packet_size: e.compression_id_and_packet_size,
            samplerate: e.samplerate,
            quicktime: e.quicktime,
            config_boxes: e.config_boxes,
            trailing: e.trailing,
        })
    }
}

impl Serialize for Mp4aSampleEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        audio_sample_entry_serialized_len(&self.quicktime, &self.config_boxes, &self.trailing)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Mp4aSampleEntry")?;
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: &self.codec_type,
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.compression_id_and_packet_size,
                samplerate: self.samplerate,
                quicktime: &self.quicktime,
                config_boxes: &self.config_boxes,
                trailing: &self.trailing,
            },
        )
    }
}

impl Mp4aSampleEntry {
    /// The `wave` atom among this entry's config children, when present.
    #[must_use]
    pub fn wave(&self) -> Option<crate::quicktime::WaveAtom> {
        crate::quicktime::sound::wave_of(&self.config_boxes)
    }

    /// The entry's elementary stream descriptor, whether it sits beside the
    /// fixed fields or inside a `wave` atom.
    #[must_use]
    pub fn esds(&self) -> Option<crate::mp4esds::EsdsBox> {
        crate::quicktime::sound::esds_of(&self.config_boxes)
    }
}

/// Describes one sample entry in an stsd box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SampleEntryVariant {
    /// An AVC video sample entry (`avc1`); its `avcC` holds the decoder configuration.
    Avc1(Box<crate::sample_entries::AVCSampleEntry>),
    /// An HEVC video sample entry (`hvc1`/`hev1`); its `hvcC` holds the decoder configuration.
    Hevc1(crate::sample_entries::HEVCSampleEntry),
    /// AVC parameter set stream entry (`avcp`) — ISO/IEC 14496-15:2017 §5.4.3.1.
    /// It parses and serializes; the IR has no track kind for it, so a demux
    /// still reports it as an unsupported sample entry.
    AvcParameterSet(Box<crate::avc_parameter_set::AVCParameterSampleEntry>),
    /// H.266/VVC sample entry (`vvc1`/`vvi1`) — VVC sample entries, evidence-grounded (`private/specs-verified/de-facto/isobmff/nal-video-isobmff.md`).
    /// The `codec_type` field on [`crate::sample_entries::VVCSampleEntry`]
    /// records which FourCC was parsed.
    Vvc(Box<crate::sample_entries::VVCSampleEntry>),
    /// MPEG visual sample entry (`mp4v`, esds-bearing) — used for MPEG-2 video
    /// (H.262). ISO/IEC 14496-14 §5.6.
    Mp4v(Box<crate::sample_entries::Mp4vSampleEntry>),
    /// An AV1 sample entry (`av01`), carrying its `av1C` configuration box.
    Av01(Box<crate::av1::Av1SampleEntry>),
    /// A VP9 sample entry (`vp09`), carrying its `vpcC` configuration box.
    Vp09(Box<crate::vp9::Vp9SampleEntry>),
    /// An audio sample entry (`mp4a`), typically AAC with an `esds` configuration.
    Mp4a(Box<Mp4aSampleEntry>),
    /// An AC-3 audio sample entry (`ac-3`) with a `dac3` configuration box (ETSI TS 102 366 F.3).
    Ac3(Box<Ac3SampleEntry>),
    /// An E-AC-3 audio sample entry (`ec-3`) with a `dec3` configuration box (ETSI TS 102 366 F.5).
    Ec3(Box<Ec3SampleEntry>),
    /// ISO/IEC 14496-30 TTML/IMSC XML subtitle sample entry (`stpp`).
    Stpp(Box<crate::subtitle_entries::XmlSubtitleSampleEntry>),
    /// ISO/IEC 14496-30 WebVTT subtitle sample entry (`wvtt`).
    Wvtt(Box<crate::subtitle_entries::WvttSampleEntry>),
    /// An AC-4 audio sample entry (`ac-4`) with a `dac4` configuration box (ETSI TS 103 190-2 E.4).
    Ac4(Box<Ac4SampleEntry>),
    /// An Opus audio sample entry (`Opus`) with a `dOps` configuration box.
    Opus(Box<OpusSampleEntry>),
    /// A FLAC audio sample entry (`fLaC`) with a `dfLa` configuration box.
    Flac(Box<FlacSampleEntry>),
    /// Apple Lossless audio sample entry (`alac`), carrying the codec's magic
    /// cookie directly or inside a QuickTime `wave` atom.
    Alac(Box<crate::alac::AlacSampleEntry>),
    /// MPEG-H 3D Audio sample entry (`mha1`, `mha2`, `mhm1`, or `mhm2`) —
    /// ISO/IEC 23008-3 §20.  The `codec_type` field on [`MhaSampleEntry`]
    /// records which FourCC was parsed.
    Mha(Box<MhaSampleEntry>),
    /// DTS audio sample entry (`dtsc`, `dtsh`, `dtsl`, or `dtse`) —
    /// ETSI TS 102 114 §E.2.  The `codec_type` field on [`DtsSampleEntry`]
    /// records which FourCC was parsed.
    Dts(Box<DtsSampleEntry>),
    /// QuickTime timecode sample entry (`tmcd`).
    Tmcd(Box<crate::quicktime::TimecodeEntry>),
    /// QuickTime closed-caption sample entry (`c608`).
    ClosedCaption(Box<crate::subtitle_entries::ClosedCaptionSampleEntry>),
    /// XML timed-metadata sample entry (`metx`) —
    /// ISO/IEC 14496-12:2026 §12.3.3.
    Metx(Box<crate::meta_track::XmlMetaDataSampleEntry>),
    /// Text metadata (`mett`) or simple text (`stxt`) sample entry —
    /// §12.3.3, §12.5.3. The entry's `codec_type` records which.
    Text(Box<crate::meta_track::TextMetaDataSampleEntry>),
    /// URI metadata sample entry (`urim`) — §12.3.3.
    Urim(Box<crate::meta_track::UriMetaDataSampleEntry>),
    /// CMAF Addressable Resource Index sample entry (`cari`) — ISO/IEC
    /// 23009-1:2026 M.2.
    Cari(Box<crate::cmaf_ari::CmafAriMetaDataSampleEntry>),
    /// Boxed metadata sample entry (`mebx`) — §12.8.4.1.
    Mebx(Box<crate::meta_track::BoxedMetaDataSampleEntry>),
    /// Region-track sample entry (`rgan`) —
    /// ISO/IEC 23008-12:2025 11.4.2.2.2.
    Rgan(Box<crate::region::RegionSampleEntry>),
    /// A QuickTime-only sound sample entry (`lpcm`, `in24`, `sowt`, …).
    QuickTimeSound(Box<crate::quicktime::SoundEntry>),
    /// A QuickTime-only video sample entry (`apch`, `SVQ1`, `jpeg`, …), whose
    /// codec code the entry records.
    QuickTimeVideo(Box<crate::quicktime::QuickTimeVideoEntry>),
    /// A 3GPP audio sample entry (`samr`, `sawb`, `sawp`, `sevs`) —
    /// 3GPP TS 26.244 §6.5, §6.9, §6.14.
    ThreeGppAudio(Box<crate::threegpp::ThreeGppAudioEntry>),
    /// The H.263 sample entry (`s263`) — 3GPP TS 26.244 §6.6.
    ThreeGppH263(Box<crate::threegpp::H263SampleEntry>),
    /// The CVO sample entry (`3gvo`) — 3GPP TS 26.244 §6.11.
    ThreeGppCvo(Box<crate::threegpp::CvoSampleEntry>),
    /// A 3GPP metadata sample entry (`3glo`, `3gor`) —
    /// 3GPP TS 26.244 §6.12, §6.13.
    ThreeGppMetadata(Box<crate::threegpp::ThreeGppSimpleEntry>),
    /// A restricted video sample entry (`resv`) — ISO/IEC 14496-12:2026
    /// §13.5.2.
    RestrictedVideo(Box<crate::scheme::RestrictedVideoSampleEntry>),
    /// A restricted audio sample entry (`resa`) — §13.5.2.
    RestrictedAudio(Box<crate::scheme::RestrictedAudioSampleEntry>),
    /// A text subtitle sample entry (`sbtt`) — §12.6.3.
    Sbtt(Box<crate::subtitle_entries::TextSubtitleSampleEntry>),
    /// A protected or incomplete entry whose base adds no typed field
    /// (`encf`/`encm`/`encp`/`encs`/`enc3`, `icps`/`icph`/`icpp`/`icpm`/`icp3`/`icpv`)
    /// — §13.4.2, §13.6.2.
    Transform(Box<crate::transform::TransformSampleEntry>),
    /// The incomplete audio entry (`icpa`) — §13.6.2.
    IncompleteAudio(Box<crate::transform::IncompleteAudioSampleEntry>),
    /// The JPEG image sequence entry (`mjpg`) — ISO/IEC 23008-12:2025 H.3.3.
    Mjpeg(Box<crate::image_sequence::MjpegSampleEntry>),
    /// A NAL-unit video entry (`mvc1`…, `svc1`, `mvd1`…, `a3d1`…, `hvc2`, …)
    /// — ISO/IEC 14496-15:2017 clauses 5, 6, 8, 9, 10 and F.
    NaluVideo(Box<crate::nalu_sample_entry::NaluVideoSampleEntry>),
    /// The MPEG-4 generic sample entry (`mp4s`) for a stream that is neither
    /// visual nor audio — ISO/IEC 14496-14:2003 §5.6.
    Mp4s(Box<crate::mp4esds::Mp4sSampleEntry>),
    /// The MPEG-4 audio enhancement-layer entry (`m4ae`) — ISO/IEC 14496-14:2020
    /// §6.7: an audio entry that depends on the track its `dpnd` reference names.
    Mp4AudioEnhancement(Box<crate::mp4esds::Mp4AudioEnhancementSampleEntry>),
    /// An RTP/SRTP/RTCP, MPEG-2 TS or FD hint sample entry (§9.1.2, §9.2.3,
    /// §9.3.3, §9.4.1–9.4.4).
    Hint(Box<crate::hint::HintSampleEntry>),
    /// A DVB index track entry (`ixse` or `mlix`) — ETSI TS 102 833 V1.2.1
    /// 5.3.3.2.
    DvbIndex(Box<crate::dvb_file::DvbIndexSampleEntry>),
    /// An uncompressed video entry (`uncv`) — ISO/IEC 23001-17 4.2
    /// (read from the DIS w22011; see `uncv`).
    Uncv(Box<crate::uncv::UncompressedVideoSampleEntry>),
    /// A 3GPP2 speech entry (`sevc`, `secb`, `secw`, `sqcp`, `ssmv`, `svmr`)
    /// — 3GPP2 C.S0050-B §8.4.3 to §8.4.8.
    ThreeGpp2Speech(Box<crate::threegpp2::SpeechSampleEntry>),
    /// The DIMS scene entry (`dims`) — 3GPP TS 26.142 §7.2.5.
    Dims(Box<crate::dims::DimsSampleEntry>),
    /// The 3GPP timed text entry (`tx3g`) — 3GPP TS 26.245 §5.16.
    TimedText(Box<crate::timed_text::TextSampleEntry>),
    /// The VP8 sample entry (`vp08`) — VP Codec ISO Media File Format Binding v1.0.
    Vp08(Box<crate::vp_codec::Vp8SampleEntry>),
    /// The FFV1 sample entry (`FFV1`) — de facto, RFC 9043 section 4.3.3.2.
    Ffv1(Box<crate::ffv1::Ffv1SampleEntry>),
    /// The VC-1 sample entry (`vc-1`) — SMPTE RP 2025-2007 section 6.
    Vc1(Box<crate::vc1::Vc1SampleEntry>),
    /// The IAMF sample entry (`iamf`) — AOMedia IAMF v2.0.0.
    Iamf(Box<crate::iamf::IaSampleEntry>),
    /// A DTS-UHD sample entry (`dtsx`, `dtsy`) — ETSI TS 103 491 B.2.2.2.
    DtsUhd(Box<crate::dts_uhd::DtsUhdSampleEntry>),
    /// The Dolby TrueHD sample entry (`mlpa`).
    Mlp(Box<crate::truehd::MlpSampleEntry>),
    /// An uncompressed PCM sample entry (`ipcm`, `fpcm`) — ISO/IEC 23003-5 5.1.
    Pcm(Box<crate::pcm::PcmSampleEntry>),
    /// The event message sample entry (`evte`) — ISO/IEC 23001-18 7.2.
    EventMessage(Box<crate::event_track::EventMessageSampleEntry>),
    /// The G.719 audio sample entry (`g719`) — ITU-T G.719 Annex A.3 (spec-only).
    G719(Box<crate::g719::G719SampleEntry>),
    /// The Audio Vivid audio sample entry (`av3a`) — T/AI 109.7 5.1.3.2 (spec-only).
    Av3a(Box<crate::avs3_audio::Av3aSampleEntry>),
    /// An AVS2/AVS3 video sample entry (`avs3`, `lav3`, `avst`, `lav2`).
    AvsVideo(Box<crate::avs3::AvsVideoSampleEntry>),
    /// A sample entry this crate does not model, held as an opaque box for a byte-exact rewrite.
    Unknown(OpaqueBox),
}

impl SampleEntryVariant {
    /// The sample entry's unmodelled child boxes, when this is an audio entry
    /// that carries them.
    #[must_use]
    pub fn audio_config_boxes(&self) -> Option<&[OpaqueBox]> {
        match self {
            Self::Mp4a(e) => Some(&e.config_boxes),
            Self::G719(e) => Some(e.config_boxes()),
            Self::Av3a(e) => Some(e.config_boxes()),
            Self::Ac3(e) => Some(&e.config_boxes),
            Self::Ec3(e) => Some(&e.config_boxes),
            Self::Ac4(e) => Some(&e.config_boxes),
            Self::Opus(e) => Some(&e.config_boxes),
            Self::Flac(e) => Some(&e.config_boxes),
            Self::Mha(e) => Some(&e.config_boxes),
            Self::Dts(e) => Some(&e.config_boxes),
            Self::QuickTimeSound(e) => Some(&e.config_boxes),
            _ => None,
        }
    }

    /// Bytes of this entry's fixed part, the box header excluded: where its
    /// child boxes start in the body. Each entry type reports its own, so a
    /// QuickTime version 1/2 sound description and an entry with string
    /// fields are measured from what was parsed.
    #[must_use]
    pub fn fixed_len(&self) -> usize {
        let visual = crate::sample_entries::VisualSampleEntryFields::serialized_len();
        let plain = crate::meta_track::SAMPLE_ENTRY_FIXED_LEN;
        let sound = crate::quicktime::sound::fixed_len;
        match self {
            Self::Avc1(_)
            | Self::Hevc1(_)
            | Self::AvcParameterSet(_)
            | Self::Vvc(_)
            | Self::Mp4v(_)
            | Self::Av01(_)
            | Self::Vp09(_)
            | Self::QuickTimeVideo(_)
            | Self::ThreeGppH263(_)
            | Self::RestrictedVideo(_)
            | Self::Mjpeg(_)
            | Self::NaluVideo(_)
            | Self::Uncv(_)
            | Self::Vp08(_)
            | Self::Ffv1(_)
            | Self::Vc1(_)
            | Self::AvsVideo(_) => visual,
            Self::Mp4a(entry) => sound(&entry.quicktime),
            Self::Ac3(entry) => sound(&entry.quicktime),
            Self::Ec3(entry) => sound(&entry.quicktime),
            Self::Ac4(entry) => sound(&entry.quicktime),
            Self::Opus(entry) => sound(&entry.quicktime),
            Self::Flac(entry) => sound(&entry.quicktime),
            Self::Mha(entry) => sound(&entry.quicktime),
            Self::Dts(entry) => sound(&entry.quicktime),
            Self::QuickTimeSound(entry) => sound(&entry.quicktime),
            Self::Alac(entry) => entry.fixed_len(),
            Self::ThreeGppAudio(entry) => entry.fixed_len(),
            Self::RestrictedAudio(entry) => entry.fixed_len(),
            Self::IncompleteAudio(entry) => entry.fixed_len(),
            Self::Mp4AudioEnhancement(entry) => entry.fixed_len(),
            Self::ThreeGpp2Speech(entry) => entry.fixed_len(),
            Self::Iamf(entry) => entry.fixed_len(),
            Self::DtsUhd(entry) => entry.fixed_len(),
            Self::G719(entry) => entry.fixed_len(),
            Self::Av3a(entry) => entry.fixed_len(),
            Self::Mlp(entry) => entry.fixed_len(),
            Self::Pcm(entry) => entry.fixed_len(),
            Self::Stpp(entry) => entry.fixed_len(),
            Self::Sbtt(entry) => entry.fixed_len(),
            Self::Metx(entry) => entry.fixed_len(),
            Self::Text(entry) => entry.fixed_len(),
            Self::Tmcd(entry) => entry.fixed_len(),
            Self::TimedText(entry) => entry.fixed_len(),
            Self::Hint(entry) => entry.fixed_len(),
            Self::DvbIndex(entry) => entry.fixed_len(),
            Self::ThreeGppCvo(entry) => entry.fixed_len(),
            Self::Transform(entry) => entry.base().fixed_len(),
            Self::Wvtt(_)
            | Self::ClosedCaption(_)
            | Self::Urim(_)
            | Self::Cari(_)
            | Self::Mebx(_)
            | Self::Rgan(_)
            | Self::ThreeGppMetadata(_)
            | Self::Mp4s(_)
            | Self::Dims(_)
            | Self::EventMessage(_)
            | Self::Unknown(_) => plain,
        }
    }

    /// The fixed-part length of an entry no typed form parsed, by four-CC: a
    /// protected, restricted or incomplete entry keeps the class it replaced
    /// (§13.4.1, §13.5.2 Table 14, §13.6.2), anything else the plain
    /// SampleEntry base.
    #[must_use]
    pub(crate) fn untyped_fixed_len(fourcc: &[u8; BOX_TYPE_SIZE]) -> usize {
        match *fourcc {
            crate::scheme::RESV | crate::transform::ICPV | ENCV => {
                crate::sample_entries::VisualSampleEntryFields::serialized_len()
            }
            crate::scheme::RESA | crate::transform::ICPA | ENCA => {
                crate::quicktime::sound::V0_FIXED_LEN
            }
            _ => crate::meta_track::SAMPLE_ENTRY_FIXED_LEN,
        }
    }

    /// The channel layout (`chnl`) this audio sample entry carries, when
    /// present.
    #[must_use]
    pub fn channel_layout(&self) -> Option<crate::audio_boxes::ChannelLayoutBox> {
        let child = self
            .audio_config_boxes()?
            .iter()
            .find(|child| child.box_type == crate::audio_boxes::CHNL)?;
        crate::audio_boxes::ChannelLayoutBox::parse_body(&child.data).ok()
    }

    /// The QuickTime audio channel layout atom (`chan`) this audio sample entry
    /// carries, when present and well formed.
    #[must_use]
    pub fn quicktime_channel_layout(&self) -> Option<crate::quicktime::AudioChannelLayoutAtom> {
        self.audio_config_boxes()?
            .iter()
            .find_map(crate::quicktime::AudioChannelLayoutAtom::from_child)?
            .ok()
    }

    /// The visual entry's child boxes after the fixed fields and the codec
    /// configuration, for the entries that keep them verbatim.
    #[must_use]
    pub fn visual_extension_boxes(&self) -> Option<&[OpaqueBox]> {
        match self {
            Self::Avc1(e) => Some(&e.extra_boxes),
            Self::Hevc1(e) => Some(&e.extra_boxes),
            Self::Vvc(e) => Some(&e.extra_boxes),
            Self::NaluVideo(e) => Some(e.children()),
            Self::QuickTimeVideo(e) => Some(e.children()),
            _ => None,
        }
    }

    /// The Apple video extended usage box (`vexu`) this visual entry carries,
    /// when present; an error when it does not follow its syntax.
    pub fn video_extended_usage(&self) -> Option<Result<crate::quicktime::VideoExtendedUsageBox>> {
        self.visual_extension_boxes()?
            .iter()
            .find_map(crate::quicktime::VideoExtendedUsageBox::from_child)
    }

    /// The Apple horizontal field of view box (`hfov`) this visual entry
    /// carries, when present; an error when it does not follow its syntax.
    pub fn horizontal_field_of_view(
        &self,
    ) -> Option<Result<crate::quicktime::HorizontalFieldOfViewBox>> {
        self.visual_extension_boxes()?
            .iter()
            .find_map(crate::quicktime::HorizontalFieldOfViewBox::from_child)
    }

    /// The out-of-stream downmix instructions (`dmix`) this audio sample entry
    /// carries, parsed against the entry's base channel count.
    #[must_use]
    pub fn downmix_instructions(
        &self,
        base_channel_count: u8,
    ) -> Option<crate::audio_boxes::DownMixInstructionsBox> {
        let child = self
            .audio_config_boxes()?
            .iter()
            .find(|child| child.box_type == crate::audio_boxes::DMIX)?;
        crate::audio_boxes::DownMixInstructionsBox::parse_body_with_base_channel_count(
            &child.data,
            base_channel_count,
        )
        .ok()
    }

    /// The `stsd` version this entry requires.
    ///
    /// An `AudioSampleEntryV1` (`entry_version == 1`) is valid only inside an
    /// `stsd` with `version == 1` (ISO/IEC 14496-12:2026 §12.2.3.2).
    /// Every other entry uses the version-0 form (§8.5.2).
    pub fn required_stsd_version(&self) -> u8 {
        let entry_version = match self {
            SampleEntryVariant::Mp4a(e) => e.entry_version,
            SampleEntryVariant::Ac3(e) => e.entry_version,
            SampleEntryVariant::Ec3(e) => e.entry_version,
            SampleEntryVariant::Opus(e) => e.entry_version,
            SampleEntryVariant::Flac(e) => e.entry_version,
            SampleEntryVariant::Ac4(e) => e.entry_version,
            SampleEntryVariant::Mha(e) => e.entry_version,
            SampleEntryVariant::Dts(e) => e.entry_version,
            _ => 0,
        };
        if entry_version == AudioSampleEntryV1::ENTRY_VERSION {
            AudioSampleEntryV1::STSD_VERSION
        } else {
            0
        }
    }
}

impl Serialize for SampleEntryVariant {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        match self {
            SampleEntryVariant::Avc1(a) => a.serialized_len(),
            SampleEntryVariant::Hevc1(h) => h.serialized_len(),
            SampleEntryVariant::AvcParameterSet(p) => p.serialized_len(),
            SampleEntryVariant::Vvc(v) => v.serialized_len(),
            SampleEntryVariant::Mp4v(m) => m.serialized_len(),
            SampleEntryVariant::Av01(a) => a.serialized_len(),
            SampleEntryVariant::Vp09(v) => v.serialized_len(),
            SampleEntryVariant::Mp4a(m) => m.serialized_len(),
            SampleEntryVariant::Ac3(a) => a.serialized_len(),
            SampleEntryVariant::Ec3(e) => e.serialized_len(),
            SampleEntryVariant::Stpp(s) => s.serialized_len(),
            SampleEntryVariant::Wvtt(w) => w.serialized_len(),
            SampleEntryVariant::Ac4(a) => a.serialized_len(),
            SampleEntryVariant::Opus(o) => o.serialized_len(),
            SampleEntryVariant::Flac(f) => f.serialized_len(),
            SampleEntryVariant::Alac(a) => a.serialized_len(),
            SampleEntryVariant::Mha(m) => m.serialized_len(),
            SampleEntryVariant::Dts(d) => d.serialized_len(),
            SampleEntryVariant::Tmcd(e) => e.serialized_len(),
            SampleEntryVariant::ClosedCaption(e) => e.serialized_len(),
            SampleEntryVariant::Metx(e) => e.serialized_len(),
            SampleEntryVariant::Rgan(e) => e.serialized_len(),
            SampleEntryVariant::Text(e) => e.serialized_len(),
            SampleEntryVariant::Urim(e) => e.serialized_len(),
            SampleEntryVariant::Cari(e) => e.serialized_len(),
            SampleEntryVariant::Mebx(e) => e.serialized_len(),
            SampleEntryVariant::QuickTimeSound(e) => e.serialized_len(),
            SampleEntryVariant::QuickTimeVideo(e) => e.serialized_len(),
            SampleEntryVariant::ThreeGppAudio(e) => e.serialized_len(),
            SampleEntryVariant::ThreeGppH263(e) => e.serialized_len(),
            SampleEntryVariant::ThreeGppCvo(e) => e.serialized_len(),
            SampleEntryVariant::ThreeGppMetadata(e) => e.serialized_len(),
            SampleEntryVariant::RestrictedVideo(e) => e.serialized_len(),
            SampleEntryVariant::RestrictedAudio(e) => e.serialized_len(),
            SampleEntryVariant::Sbtt(e) => e.serialized_len(),
            SampleEntryVariant::Transform(e) => e.serialized_len(),
            SampleEntryVariant::IncompleteAudio(e) => e.serialized_len(),
            SampleEntryVariant::Mjpeg(e) => e.serialized_len(),
            SampleEntryVariant::NaluVideo(e) => e.serialized_len(),
            SampleEntryVariant::Mp4s(e) => e.serialized_len(),
            SampleEntryVariant::DvbIndex(e) => e.serialized_len(),
            SampleEntryVariant::Uncv(e) => e.serialized_len(),
            SampleEntryVariant::ThreeGpp2Speech(e) => e.serialized_len(),
            SampleEntryVariant::Dims(e) => e.serialized_len(),
            SampleEntryVariant::TimedText(e) => e.serialized_len(),
            SampleEntryVariant::Vp08(e) => e.serialized_len(),
            SampleEntryVariant::Ffv1(e) => e.serialized_len(),
            SampleEntryVariant::Vc1(e) => e.serialized_len(),
            SampleEntryVariant::Iamf(e) => e.serialized_len(),
            SampleEntryVariant::DtsUhd(e) => e.serialized_len(),
            SampleEntryVariant::Mlp(e) => e.serialized_len(),
            SampleEntryVariant::Pcm(e) => e.serialized_len(),
            SampleEntryVariant::EventMessage(e) => e.serialized_len(),
            SampleEntryVariant::G719(e) => e.serialized_len(),
            SampleEntryVariant::Av3a(e) => e.serialized_len(),
            SampleEntryVariant::AvsVideo(e) => e.serialized_len(),
            SampleEntryVariant::Mp4AudioEnhancement(e) => e.serialized_len(),
            SampleEntryVariant::Hint(e) => e.serialized_len(),
            SampleEntryVariant::Unknown(u) => u.serialized_len(),
        }
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            SampleEntryVariant::Avc1(a) => a.serialize_into(buf),
            SampleEntryVariant::Hevc1(h) => h.serialize_into(buf),
            SampleEntryVariant::AvcParameterSet(p) => p.serialize_into(buf),
            SampleEntryVariant::Vvc(v) => v.serialize_into(buf),
            SampleEntryVariant::Mp4v(m) => m.serialize_into(buf),
            SampleEntryVariant::Av01(a) => a.serialize_into(buf),
            SampleEntryVariant::Vp09(v) => v.serialize_into(buf),
            SampleEntryVariant::Mp4a(m) => m.serialize_into(buf),
            SampleEntryVariant::Ac3(a) => a.serialize_into(buf),
            SampleEntryVariant::Ec3(e) => e.serialize_into(buf),
            SampleEntryVariant::Stpp(s) => s.serialize_into(buf),
            SampleEntryVariant::Wvtt(w) => w.serialize_into(buf),
            SampleEntryVariant::Ac4(a) => a.serialize_into(buf),
            SampleEntryVariant::Opus(o) => o.serialize_into(buf),
            SampleEntryVariant::Flac(f) => f.serialize_into(buf),
            SampleEntryVariant::Alac(a) => a.serialize_into(buf),
            SampleEntryVariant::Mha(m) => m.serialize_into(buf),
            SampleEntryVariant::Dts(d) => d.serialize_into(buf),
            SampleEntryVariant::Tmcd(e) => e.serialize_into(buf),
            SampleEntryVariant::ClosedCaption(e) => e.serialize_into(buf),
            SampleEntryVariant::Metx(e) => e.serialize_into(buf),
            SampleEntryVariant::Rgan(e) => e.serialize_into(buf),
            SampleEntryVariant::Text(e) => e.serialize_into(buf),
            SampleEntryVariant::Urim(e) => e.serialize_into(buf),
            SampleEntryVariant::Cari(e) => e.serialize_into(buf),
            SampleEntryVariant::Mebx(e) => e.serialize_into(buf),
            SampleEntryVariant::QuickTimeSound(e) => e.serialize_into(buf),
            SampleEntryVariant::QuickTimeVideo(e) => e.serialize_into(buf),
            SampleEntryVariant::ThreeGppAudio(e) => e.serialize_into(buf),
            SampleEntryVariant::ThreeGppH263(e) => e.serialize_into(buf),
            SampleEntryVariant::ThreeGppCvo(e) => e.serialize_into(buf),
            SampleEntryVariant::ThreeGppMetadata(e) => e.serialize_into(buf),
            SampleEntryVariant::RestrictedVideo(e) => e.serialize_into(buf),
            SampleEntryVariant::RestrictedAudio(e) => e.serialize_into(buf),
            SampleEntryVariant::Sbtt(e) => e.serialize_into(buf),
            SampleEntryVariant::Transform(e) => e.serialize_into(buf),
            SampleEntryVariant::IncompleteAudio(e) => e.serialize_into(buf),
            SampleEntryVariant::Mjpeg(e) => e.serialize_into(buf),
            SampleEntryVariant::NaluVideo(e) => e.serialize_into(buf),
            SampleEntryVariant::Mp4s(e) => e.serialize_into(buf),
            SampleEntryVariant::DvbIndex(e) => e.serialize_into(buf),
            SampleEntryVariant::Uncv(e) => e.serialize_into(buf),
            SampleEntryVariant::ThreeGpp2Speech(e) => e.serialize_into(buf),
            SampleEntryVariant::Dims(e) => e.serialize_into(buf),
            SampleEntryVariant::TimedText(e) => e.serialize_into(buf),
            SampleEntryVariant::Vp08(e) => e.serialize_into(buf),
            SampleEntryVariant::Ffv1(e) => e.serialize_into(buf),
            SampleEntryVariant::Vc1(e) => e.serialize_into(buf),
            SampleEntryVariant::Iamf(e) => e.serialize_into(buf),
            SampleEntryVariant::DtsUhd(e) => e.serialize_into(buf),
            SampleEntryVariant::Mlp(e) => e.serialize_into(buf),
            SampleEntryVariant::Pcm(e) => e.serialize_into(buf),
            SampleEntryVariant::EventMessage(e) => e.serialize_into(buf),
            SampleEntryVariant::G719(e) => e.serialize_into(buf),
            SampleEntryVariant::Av3a(e) => e.serialize_into(buf),
            SampleEntryVariant::AvsVideo(e) => e.serialize_into(buf),
            SampleEntryVariant::Mp4AudioEnhancement(e) => e.serialize_into(buf),
            SampleEntryVariant::Hint(e) => e.serialize_into(buf),
            SampleEntryVariant::Unknown(u) => Ok(u.serialize_into(buf)?),
        }
    }
}

/// Four-CC of the Sample Description Box (`stsd`, ISO/IEC 14496-12:2026 §8.5.2).
pub const STSD: [u8; 4] = *b"stsd";

/// Sample Description Box (`stsd`) — §8.5.2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleDescriptionBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.5.2.)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.5.2.)
    pub flags: u32,
    /// The table entries in wire order, one per described run, sample, chunk or reference. (ISO/IEC 14496-12:2026 §8.5.2.)
    pub entries: Vec<SampleEntryVariant>,
    /// Bytes after the last entry the count declares (§8.5.2.2), carried
    /// verbatim so a rewrite is exact. Not a field of the box.
    trailing: Vec<u8>,
}

impl SampleDescriptionBox {
    /// An `stsd` of `entries` with no bytes past the declared table.
    #[must_use]
    pub fn new(version: u8, flags: u32, entries: Vec<SampleEntryVariant>) -> Self {
        Self {
            version,
            flags,
            entries,
            trailing: Vec::new(),
        }
    }

    /// The bytes after the last declared entry, in wire order.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Keep bytes the declared entry table does not account for.
    #[must_use]
    pub fn with_trailing(mut self, trailing: Vec<u8>) -> Self {
        self.trailing = trailing;
        self
    }
}

/// Parse one `stsd` entry's bytes into its typed variant.
///
/// The permissive reader uses this to tell a known four-CC that fails to parse
/// from one this crate has no typed form for.
/// Parse one sample entry's box bytes into its typed variant (§8.5.2,
/// ISO/IEC 14496-15:2017 sample entries).
pub fn sample_entry_variant(box_bytes: &[u8]) -> Result<SampleEntryVariant> {
    // A typed entry's serialiser writes the compact header form. An entry the
    // source stated with `size == 0` (§4.2) cannot be represented that way, so
    // it stays opaque and keeps its own header.
    if let Ok(header) = crate::box_types::BoxHeader::parse(box_bytes) {
        if header.size == 0 {
            let mut opaque = OpaqueBox::new(
                header.box_type.get(),
                box_bytes
                    .get(header.header_size()..)
                    .unwrap_or_default()
                    .to_vec(),
            );
            opaque.to_end = true;
            return Ok(SampleEntryVariant::Unknown(opaque));
        }
        if usize::try_from(header.size)
            .ok()
            .is_some_and(|size| size > box_bytes.len())
        {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    usize::try_from(header.size).unwrap_or(usize::MAX),
                    box_bytes.len(),
                    "sample entry",
                ),
            ));
        }
    }
    let codec = &box_bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE];
    Ok(match codec {
        b"avc1" | b"avc3" | b"avc2" | b"avc4" | b"dva1" | b"dvav" => {
            SampleEntryVariant::Avc1(Box::new(crate::sample_entries::AVCSampleEntry::bare_parse(
                box_bytes,
            )?))
        }
        b"avcp" => SampleEntryVariant::AvcParameterSet(Box::new(
            crate::avc_parameter_set::AVCParameterSampleEntry::bare_parse(box_bytes)?,
        )),
        b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => SampleEntryVariant::Hevc1(
            crate::sample_entries::HEVCSampleEntry::bare_parse(box_bytes)?,
        ),
        b"vvc1" | b"vvi1" => SampleEntryVariant::Vvc(Box::new(
            crate::sample_entries::VVCSampleEntry::bare_parse(box_bytes)?,
        )),
        b"mp4v" => SampleEntryVariant::Mp4v(Box::new(
            crate::sample_entries::Mp4vSampleEntry::bare_parse(box_bytes)?,
        )),
        b"mp4a" | b"enca" => SampleEntryVariant::Mp4a(Box::new(Mp4aSampleEntry::parse(box_bytes)?)),
        b"mp4s" => SampleEntryVariant::Mp4s(Box::new(crate::mp4esds::Mp4sSampleEntry::parse_box(
            box_bytes,
        )?)),
        b"vp08" => {
            SampleEntryVariant::Vp08(Box::new(crate::vp_codec::Vp8SampleEntry::parse(box_bytes)?))
        }
        b"FFV1" => {
            SampleEntryVariant::Ffv1(Box::new(crate::ffv1::Ffv1SampleEntry::parse(box_bytes)?))
        }
        b"vc-1" => SampleEntryVariant::Vc1(Box::new(crate::vc1::Vc1SampleEntry::parse(box_bytes)?)),
        b"iamf" => {
            SampleEntryVariant::Iamf(Box::new(crate::iamf::IaSampleEntry::parse(box_bytes)?))
        }
        b"dtsx" | b"dtsy" => SampleEntryVariant::DtsUhd(Box::new(
            crate::dts_uhd::DtsUhdSampleEntry::parse(box_bytes)?,
        )),
        b"mlpa" => {
            SampleEntryVariant::Mlp(Box::new(crate::truehd::MlpSampleEntry::parse(box_bytes)?))
        }
        b"ipcm" | b"fpcm" => {
            SampleEntryVariant::Pcm(Box::new(crate::pcm::PcmSampleEntry::parse(box_bytes)?))
        }
        // Spec-only entries: one a writer got slightly wrong stays opaque
        // rather than taking the whole `stsd` down with it.
        b"g719" => match crate::g719::G719SampleEntry::parse(box_bytes) {
            Ok(entry) => SampleEntryVariant::G719(Box::new(entry)),
            Err(_) => opaque_sample_entry(box_bytes, codec)?,
        },
        b"av3a" => match crate::avs3_audio::Av3aSampleEntry::parse(box_bytes) {
            Ok(entry) => SampleEntryVariant::Av3a(Box::new(entry)),
            Err(_) => opaque_sample_entry(box_bytes, codec)?,
        },
        b"avs3" | b"lav3" | b"avst" | b"lav2" => {
            match crate::avs3::AvsVideoSampleEntry::parse_entry(box_bytes) {
                Ok(entry) => SampleEntryVariant::AvsVideo(Box::new(entry)),
                Err(_) => opaque_sample_entry(box_bytes, codec)?,
            }
        }
        b"evte" => SampleEntryVariant::EventMessage(Box::new(
            crate::event_track::EventMessageSampleEntry::parse(box_bytes)?,
        )),
        b"uncv" => SampleEntryVariant::Uncv(Box::new(
            crate::uncv::UncompressedVideoSampleEntry::parse_box(box_bytes)?,
        )),
        b"sevc" | b"secb" | b"secw" | b"sqcp" | b"ssmv" | b"svmr" => {
            SampleEntryVariant::ThreeGpp2Speech(Box::new(
                crate::threegpp2::SpeechSampleEntry::parse_box(box_bytes)?,
            ))
        }
        b"tx3g" => SampleEntryVariant::TimedText(Box::new(
            crate::timed_text::TextSampleEntry::parse_box(box_bytes)?,
        )),
        b"dims" => SampleEntryVariant::Dims(Box::new(crate::dims::DimsSampleEntry::parse_box(
            box_bytes,
        )?)),
        b"ixse" | b"mlix" => SampleEntryVariant::DvbIndex(Box::new(
            crate::dvb_file::DvbIndexSampleEntry::parse_box(box_bytes)?,
        )),
        b"m4ae" => SampleEntryVariant::Mp4AudioEnhancement(Box::new(
            crate::mp4esds::Mp4AudioEnhancementSampleEntry::parse_box(box_bytes)?,
        )),
        b"ac-3" => SampleEntryVariant::Ac3(Box::new(Ac3SampleEntry::parse(box_bytes)?)),
        b"ec-3" => SampleEntryVariant::Ec3(Box::new(Ec3SampleEntry::parse(box_bytes)?)),
        b"stpp" | b"encu" => SampleEntryVariant::Stpp(Box::new(
            crate::subtitle_entries::XmlSubtitleSampleEntry::bare_parse(box_bytes)?,
        )),
        b"wvtt" => SampleEntryVariant::Wvtt(Box::new(
            crate::subtitle_entries::WvttSampleEntry::bare_parse(box_bytes)?,
        )),
        b"av01" | b"dav1" => SampleEntryVariant::Av01(Box::new(
            crate::av1::Av1SampleEntry::parse_entry(box_bytes)?,
        )),
        b"vp09" => SampleEntryVariant::Vp09(Box::new(crate::vp9::Vp9SampleEntry::parse_entry(
            box_bytes,
        )?)),
        b"ac-4" => SampleEntryVariant::Ac4(Box::new(Ac4SampleEntry::parse(box_bytes)?)),
        b"Opus" => SampleEntryVariant::Opus(Box::new(OpusSampleEntry::parse(box_bytes)?)),
        b"fLaC" => SampleEntryVariant::Flac(Box::new(FlacSampleEntry::parse(box_bytes)?)),
        b"alac" => {
            SampleEntryVariant::Alac(Box::new(crate::alac::AlacSampleEntry::parse(box_bytes)?))
        }
        b"mha1" | b"mha2" | b"mhm1" | b"mhm2" => {
            SampleEntryVariant::Mha(Box::new(MhaSampleEntry::parse(box_bytes)?))
        }
        b"dtsc" | b"dtsh" | b"dtsl" | b"dtse" => {
            SampleEntryVariant::Dts(Box::new(DtsSampleEntry::parse(box_bytes)?))
        }
        b"tmcd" => {
            SampleEntryVariant::Tmcd(Box::new(crate::quicktime::TimecodeEntry::parse(box_bytes)?))
        }
        b"c608" | b"c708" => SampleEntryVariant::ClosedCaption(Box::new(
            crate::subtitle_entries::ClosedCaptionSampleEntry::parse_box(box_bytes)?,
        )),
        b"metx" => SampleEntryVariant::Metx(Box::new(
            crate::meta_track::XmlMetaDataSampleEntry::parse_box(box_bytes)?,
        )),
        b"mett" | b"stxt" | b"enct" | b"icpt" => SampleEntryVariant::Text(Box::new(
            crate::meta_track::TextMetaDataSampleEntry::parse_box(box_bytes)?,
        )),
        b"urim" => SampleEntryVariant::Urim(Box::new(
            crate::meta_track::UriMetaDataSampleEntry::parse_box(box_bytes)?,
        )),
        b"cari" => SampleEntryVariant::Cari(Box::new(
            <crate::cmaf_ari::CmafAriMetaDataSampleEntry as broadcast_core::Parse>::parse(
                box_bytes,
            )?,
        )),
        b"mebx" => SampleEntryVariant::Mebx(Box::new(
            crate::meta_track::BoxedMetaDataSampleEntry::parse_box(box_bytes)?,
        )),
        b"rgan" => SampleEntryVariant::Rgan(Box::new(crate::region::RegionSampleEntry::parse_box(
            box_bytes,
        )?)),
        b"lpcm" | b"in24" | b"in32" | b"sowt" | b"twos" | b"raw " | b"fl32" | b"fl64" | b"ima4"
        | b"MAC3 " | b"MAC6 " | b"ulaw" | b"alaw" | b"NONE" | b"QDM2" | b"QDMC" | b"Qclp"
        | b"agsm" | b"vdva" => SampleEntryVariant::QuickTimeSound(Box::new(
            crate::quicktime::SoundEntry::parse(box_bytes)?,
        )),
        b"PNTG" | b"SVQ1" | b"SVQ3" | b"WRLE" | b"ap4h" | b"ap4x" | b"apch" | b"apcn" | b"apco"
        | b"apcs" | b"aprh" | b"aprn" | b"civd" | b"dvh5" | b"dvh6" | b"dvhp" | b"dvi "
        | b"flic" | b"gif " | b"h261" | b"h263" | b"jpeg" | b"mjpa" | b"mjpb" | b"png "
        | b"rle " | b"rpza" | b"tga " | b"tiff" | b"2vuy" | b"yuv2" | b"v308" | b"v408"
        | b"v216" | b"v410" | b"v210" => SampleEntryVariant::QuickTimeVideo(Box::new(
            crate::quicktime::QuickTimeVideoEntry::parse_box(box_bytes)?,
        )),
        b"samr" | b"sawb" | b"sawp" | b"sevs" => SampleEntryVariant::ThreeGppAudio(Box::new(
            crate::threegpp::ThreeGppAudioEntry::parse_box(box_bytes)?,
        )),
        b"s263" => SampleEntryVariant::ThreeGppH263(Box::new(
            crate::threegpp::H263SampleEntry::parse_box(box_bytes)?,
        )),
        b"3gvo" => SampleEntryVariant::ThreeGppCvo(Box::new(
            crate::threegpp::CvoSampleEntry::parse_box(box_bytes)?,
        )),
        b"3glo" | b"3gor" => SampleEntryVariant::ThreeGppMetadata(Box::new(
            crate::threegpp::ThreeGppSimpleEntry::parse_box(box_bytes)?,
        )),
        b"resv" => SampleEntryVariant::RestrictedVideo(Box::new(
            crate::scheme::RestrictedVideoSampleEntry::parse_box(box_bytes)?,
        )),
        b"resa" => SampleEntryVariant::RestrictedAudio(Box::new(
            crate::scheme::RestrictedAudioSampleEntry::parse_box(box_bytes)?,
        )),
        b"sbtt" => SampleEntryVariant::Sbtt(Box::new(
            crate::subtitle_entries::TextSubtitleSampleEntry::parse_box(box_bytes)?,
        )),
        b"encf" | b"encm" | b"encp" | b"encs" | b"enc3" | b"icps" | b"icph" | b"icpp" | b"icpm"
        | b"icp3" | b"icpv" => SampleEntryVariant::Transform(Box::new(
            crate::transform::TransformSampleEntry::parse_box(box_bytes)?,
        )),
        b"icpa" => SampleEntryVariant::IncompleteAudio(Box::new(
            crate::transform::IncompleteAudioSampleEntry::parse_box(box_bytes)?,
        )),
        b"mjpg" => SampleEntryVariant::Mjpeg(Box::new(
            crate::image_sequence::MjpegSampleEntry::parse_box(box_bytes)?,
        )),
        b"mvc1" | b"mvc2" | b"mvc3" | b"mvc4" | b"svc1" | b"svc2" | b"svcM" | b"mvd1" | b"mvd2"
        | b"mvd3" | b"mvd4" | b"a3d1" | b"a3d2" | b"a3d3" | b"a3d4" | b"hvc2" | b"hev2"
        | b"hvt1" | b"lhv1" | b"lht1" | b"hvc3" | b"hev3" | b"hvt2" | b"hvt3" | b"lhe1"
        | b"evc1" | b"evm1" | b"evs1" | b"evs2" | b"vvs1" | b"vvcN" => {
            SampleEntryVariant::NaluVideo(Box::new(
                crate::nalu_sample_entry::NaluVideoSampleEntry::parse_box(box_bytes)?,
            ))
        }
        b"rtp " | b"srtp" | b"rrtp" | b"rsrp" | b"rtcp" | b"stcp" | b"prtp" | b"rm2t" | b"sm2t"
        | b"pm2t" | b"fdp " => SampleEntryVariant::Hint(Box::new(
            crate::hint::HintSampleEntry::parse_box(box_bytes)?,
        )),
        _ => opaque_sample_entry(box_bytes, codec)?,
    })
}

/// A sample entry kept as its own bytes, header form included.
pub(super) fn opaque_sample_entry(box_bytes: &[u8], codec: &[u8]) -> Result<SampleEntryVariant> {
    let mut c4 = [0u8; BOX_TYPE_SIZE];
    c4.copy_from_slice(&codec[..BOX_TYPE_SIZE.min(codec.len())]);
    let item = crate::box_types::parse_box(box_bytes)?.0;
    let mut opaque = OpaqueBox::new(c4, item.payload().to_vec());
    opaque.to_end = item.to_end();
    opaque.largesize = item.has_largesize();
    Ok(SampleEntryVariant::Unknown(opaque))
}

impl<'a> Parse<'a> for SampleDescriptionBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(bytes, FLAT_TABLE_HEADER_LEN, "stsd")?;
        let ver = bytes[FLAT_TABLE_VERSION_OFFSET];
        let flags = Reader::at(bytes, FLAT_TABLE_FLAGS_OFFSET).u24("flags")?;
        let count = Reader::at(bytes, FLAT_TABLE_COUNT_OFFSET).u32("count")? as usize;
        check_entry_count(
            bytes.len().saturating_sub(FLAT_TABLE_HEADER_LEN),
            BOX_HEADER_MIN_SIZE,
            count,
            "SampleDescriptionBox.entry_count",
        )?;
        let mut entries = Vec::with_capacity(bounded_entry_count(
            bytes.len().saturating_sub(FLAT_TABLE_HEADER_LEN),
            BOX_HEADER_MIN_SIZE,
            count,
        ));
        let mut rest = &bytes[FLAT_TABLE_HEADER_LEN..];
        for _ in 0..count {
            let (item, used) = crate::box_types::parse_box(rest)?;
            entries.push(sample_entry_variant(item.bytes)?);
            rest = &rest[used..];
        }
        // A count smaller than the bytes present leaves the rest unaccounted
        // for; the table a reader needs is complete, so the bytes are carried.
        let trailing = rest.to_vec();
        Ok(Self {
            version: ver,
            flags,
            entries,
            trailing,
        })
    }
}

impl Serialize for SampleDescriptionBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>();
        for e in &self.entries {
            n += e.serialized_len();
        }
        crate::box_types::box_len(n + self.trailing.len())
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleDescriptionBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"stsd",
            need,
            self.version,
            self.flags,
            false,
        )?;
        let entry_count = broadcast_core::len::fit_u32(self.entries.len(), "entry_count")?;
        let u32_len = core::mem::size_of::<u32>();
        buf[c..c + u32_len].copy_from_slice(&entry_count.to_be_bytes());
        c += u32_len;
        for e in &self.entries {
            c += e.serialize_into(&mut buf[c..])?;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(c + self.trailing.len())
    }
}

// ---------------------------------------------------------------------------
// stbl children that we preserve as opaque (stss, sgpd, sbgp)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Helper: parse a list of child boxes from container body and return typed
// variants via an enum.  Used by the container types below.
// ---------------------------------------------------------------------------

/// A single child within an stbl container.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum StblChild {
    /// A sample description box (`stsd`), listing the sample entries available to this track.
    Stsd(SampleDescriptionBox),
    /// A time-to-sample box (`stts`), mapping runs of samples to decode-time deltas.
    Stts(crate::timing::TimeToSampleBox),
    /// A composition offset box (`ctts`), mapping runs of samples to composition offsets.
    Ctts(crate::timing::CompositionOffsetBox),
    /// A sample-to-chunk box (`stsc`), mapping runs of chunks to sample counts and descriptions.
    Stsc(SampleToChunkBox),
    /// A sample size box (`stsz`) with one size per sample or a uniform size.
    Stsz(SampleSizeBox),
    /// A compact sample size box (`stz2`) with 4-, 8- or 16-bit size fields.
    Stz2(CompactSampleSizeBox),
    /// A sample dependency type box (`sdtp`), holding one dependency byte per sample.
    Sdtp(SampleDependencyTypeBox),
    /// A 32-bit chunk offset box (`stco`), holding the file offset of each chunk.
    Stco(ChunkOffsetBox),
    /// A 64-bit chunk offset box (`co64`), holding the file offset of each chunk.
    Co64(ChunkLargeOffsetBox),
    /// A sync sample box (`stss`), listing the one-based indices of random-access samples.
    Stss(SyncSampleBox),
    /// QuickTime partial sync sample atom (`stps`).
    Stps(PartialSyncSampleBox),
    /// A degradation priority box (`stdp`), holding one priority per sample.
    Stdp(crate::sample_tables_extra::DegradationPriorityBox),
    /// A padding bits box (`padb`), holding the padding bit count of each sample.
    Padb(crate::sample_tables_extra::PaddingBitsBox),
    /// A compact sample-to-group box (`csgp`), assigning samples to sample groups.
    Csgp(crate::sample_groups::CompactSampleToGroupBox),
    /// DVB sample to group box (`dstg`) — ETSI TS 102 833 V1.2.1 5.3.4.2.
    Dstg(crate::dvb_file::DvbSampleToGroupBox),
    /// DVB sample group description box (`dsgd`) — ETSI TS 102 833 V1.2.1
    /// 5.3.4.3.
    Dsgd(crate::dvb_file::DvbSampleGroupDescriptionBox),
    /// An unmodelled `stbl` child, preserved verbatim for a byte-exact rewrite.
    Opaque(Vec<u8>),
}

pub(super) fn parse_stbl_children_notes(
    body: &[u8],
    mut notes: Option<&mut crate::box_support::Notes<'_>>,
) -> Result<Vec<StblChild>> {
    let mut children = Vec::new();
    for child in BoxIter::new(body) {
        let child = child?;
        let box_bytes = child.bytes;
        let boxtype = child.four_cc();
        let parsed = match &boxtype {
            // A `stsd` that fails to parse (e.g. an `avcC` with a malformed
            // trailer) is kept as raw bytes rather than defaulted to an empty
            // box — an empty `entries: Vec::new()` would later present to
            // `track_spec_from_trak` as "no stsd entry" and discard the real
            // parse error, hiding *why* the whole track is about to be
            // dropped (issue #952). The moov as a whole must still parse
            // (media-plane "lenient but loud": one broken optional field
            // costs that field, not the file), so `track_spec_from_trak`
            // re-parses these raw bytes to recover the real error for
            // `Media::skipped`.
            b"stsd" => match SampleDescriptionBox::parse(box_bytes) {
                Ok(stsd) => StblChild::Stsd(stsd),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            // Same treatment as the `stsd` arm above (issue #952): a box that
            // fails to parse is kept as raw bytes, not defaulted to an empty
            // typed box. `TimeToSampleBox { entries: Vec::new(), .. }` for a
            // malformed `stts` used to claim (falsely) that the track has
            // *zero* sample durations — every real duration silently
            // discarded, with nothing surfacing in `Media::skipped` — rather
            // than the truth, which is "this box didn't parse". Consumers
            // (`progressive_demux::find_stbl_child`) re-parse `Opaque` bytes
            // whose four-CC matches what they're looking for, recovering the
            // real error instead of silently treating a corrupt table as
            // absent or empty (audit finding #3).
            b"stts" => match crate::timing::TimeToSampleBox::parse(box_bytes) {
                Ok(b) => StblChild::Stts(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"ctts" => match crate::timing::CompositionOffsetBox::parse(box_bytes) {
                Ok(b) => StblChild::Ctts(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"stsc" => match SampleToChunkBox::parse(box_bytes) {
                Ok(b) => StblChild::Stsc(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"stsz" => match SampleSizeBox::parse(box_bytes) {
                Ok(b) => StblChild::Stsz(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"stz2" => match CompactSampleSizeBox::parse(box_bytes) {
                Ok(b) => StblChild::Stz2(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"sdtp" => match SampleDependencyTypeBox::parse(box_bytes) {
                Ok(b) => StblChild::Sdtp(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"stco" => match ChunkOffsetBox::parse(box_bytes) {
                Ok(b) => StblChild::Stco(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"co64" => match ChunkLargeOffsetBox::parse(box_bytes) {
                Ok(b) => StblChild::Co64(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"stss" => match SyncSampleBox::parse(box_bytes) {
                Ok(b) => StblChild::Stss(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"stps" => match PartialSyncSampleBox::parse(box_bytes) {
                Ok(b) => StblChild::Stps(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"stdp" => match crate::sample_tables_extra::DegradationPriorityBox::parse(box_bytes) {
                Ok(b) => StblChild::Stdp(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"padb" => match crate::sample_tables_extra::PaddingBitsBox::parse(box_bytes) {
                Ok(b) => StblChild::Padb(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"csgp" => match crate::sample_groups::CompactSampleToGroupBox::parse(box_bytes) {
                Ok(b) => StblChild::Csgp(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"dstg" => match crate::dvb_file::DvbSampleToGroupBox::parse(box_bytes) {
                Ok(b) => StblChild::Dstg(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            b"dsgd" => match crate::dvb_file::DvbSampleGroupDescriptionBox::parse(box_bytes) {
                Ok(b) => StblChild::Dsgd(b),
                Err(_) => StblChild::Opaque(box_bytes.to_vec()),
            },
            _ => StblChild::Opaque(box_bytes.to_vec()),
        };
        if let Some(notes) = notes.as_deref_mut() {
            match &parsed {
                StblChild::Stsd(stsd) => notes.trailing(box_bytes, stsd.trailing().len()),
                StblChild::Stsz(stsz) => notes.trailing(box_bytes, stsz.trailing().len()),
                _ => {}
            }
        }
        children.push(parsed);
    }
    Ok(children)
}

pub(super) fn serialize_stbl_children(
    children: &[StblChild],
    buf: &mut [u8],
    off: &mut usize,
) -> Result<()> {
    for child in children {
        match child {
            StblChild::Stsd(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Stts(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Ctts(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Stsc(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Stsz(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Stz2(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Sdtp(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Stco(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Co64(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Stss(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Stps(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Stdp(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Padb(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Csgp(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Dstg(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Dsgd(b) => *off += b.serialize_into(&mut buf[*off..])?,
            StblChild::Opaque(d) => {
                let len = d.len();
                buf[*off..*off + len].copy_from_slice(d);
                *off += len;
            }
        }
    }
    Ok(())
}

pub(super) fn stbl_children_len(children: &[StblChild]) -> usize {
    let mut n = 0;
    for child in children {
        n += match child {
            StblChild::Stsd(b) => b.serialized_len(),
            StblChild::Stts(b) => b.serialized_len(),
            StblChild::Ctts(b) => b.serialized_len(),
            StblChild::Stsc(b) => b.serialized_len(),
            StblChild::Stsz(b) => b.serialized_len(),
            StblChild::Stz2(b) => b.serialized_len(),
            StblChild::Sdtp(b) => b.serialized_len(),
            StblChild::Stco(b) => b.serialized_len(),
            StblChild::Co64(b) => b.serialized_len(),
            StblChild::Stss(b) => b.serialized_len(),
            StblChild::Stps(b) => b.serialized_len(),
            StblChild::Stdp(b) => b.serialized_len(),
            StblChild::Padb(b) => b.serialized_len(),
            StblChild::Csgp(b) => b.serialized_len(),
            StblChild::Dstg(b) => b.serialized_len(),
            StblChild::Dsgd(b) => b.serialized_len(),
            StblChild::Opaque(d) => d.len(),
        };
    }
    n
}

// ---------------------------------------------------------------------------
