use super::*;
use broadcast_core::wire::Writer;

/// One RTP constructor (`RTPconstructor`, §9.1.3.3). Every form is 16 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RtpConstructor {
    /// `type` 0: nothing to insert.
    Noop {
        /// The 15 padding bytes, carried as read.
        pad: [u8; RTP_CONSTRUCTOR_LEN - 1],
    },
    /// `type` 1: inline payload bytes.
    Immediate {
        /// `count`, the number of meaningful payload bytes.
        count: u8,
        /// The 14 bytes after `count`: `data[count]` then padding.
        data: [u8; RTP_IMMEDIATE_DATA_LEN],
    },
    /// `type` 2: bytes copied from a media sample.
    Sample {
        /// `trackrefindex` (§9.1.3.3: 1-based, or 0 for the associated track,
        /// -1 for the hint track itself).
        track_ref_index: i8,
        /// `length` bytes to copy.
        length: u16,
        /// `samplenumber` in the referenced track.
        sample_number: u32,
        /// `sampleoffset` within that sample.
        sample_offset: u32,
        /// `bytesperblock`, always 1 in MP4 files.
        bytes_per_block: u16,
        /// `samplesperblock`, always 1 in MP4 files.
        samples_per_block: u16,
    },
    /// `type` 3: bytes copied from a sample description entry.
    SampleDescription {
        /// `trackrefindex`.
        track_ref_index: i8,
        /// `length` bytes to copy.
        length: u16,
        /// Index into the referenced track's `stsd`.
        sample_description_index: u32,
        /// Offset within that sample entry.
        sample_description_offset: u32,
        /// The trailing reserved word, carried as read.
        reserved: u32,
    },
}

impl RtpConstructor {
    /// Parse one 16-byte constructor.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, RTP_CONSTRUCTOR_LEN, "RTP constructor")?;
        let kind = bytes[0];
        Ok(match kind {
            0 => {
                let mut pad = [0u8; RTP_CONSTRUCTOR_LEN - 1];
                pad.copy_from_slice(&bytes[1..RTP_CONSTRUCTOR_LEN]);
                Self::Noop { pad }
            }
            1 => {
                let count = bytes[1];
                let mut data = [0u8; RTP_IMMEDIATE_DATA_LEN];
                data.copy_from_slice(&bytes[2..RTP_CONSTRUCTOR_LEN]);
                Self::Immediate { count, data }
            }
            RTP_SAMPLE_CONSTRUCTOR_TYPE => Self::Sample {
                track_ref_index: bytes[RTP_TRACK_REF_OFFSET] as i8,
                length: Reader::at(bytes, RTP_LENGTH_OFFSET).u16("RTP constructor length")?,
                sample_number: Reader::at(bytes, RTP_SAMPLE_NUMBER_OFFSET)
                    .u32("RTP constructor samplenumber")?,
                sample_offset: Reader::at(bytes, RTP_SAMPLE_OFFSET)
                    .u32("RTP constructor sampleoffset")?,
                bytes_per_block: Reader::at(bytes, RTP_BYTES_PER_BLOCK_OFFSET)
                    .u16("RTP constructor bytesperblock")?,
                samples_per_block: Reader::at(bytes, RTP_SAMPLES_PER_BLOCK_OFFSET)
                    .u16("RTP constructor samplesperblock")?,
            },
            RTP_DESCRIPTION_CONSTRUCTOR_TYPE => Self::SampleDescription {
                track_ref_index: bytes[RTP_TRACK_REF_OFFSET] as i8,
                length: Reader::at(bytes, RTP_LENGTH_OFFSET).u16("RTP constructor length")?,
                sample_description_index: Reader::at(bytes, RTP_DESCRIPTION_INDEX_OFFSET)
                    .u32("RTP constructor sampledescriptionindex")?,
                sample_description_offset: Reader::at(bytes, RTP_DESCRIPTION_OFFSET)
                    .u32("RTP constructor sampledescriptionoffset")?,
                reserved: Reader::at(bytes, RTP_DESCRIPTION_RESERVED_OFFSET)
                    .u32("RTP constructor reserved")?,
            },
            _ => return Err(Error::InvalidInput("unknown RTP constructor type")),
        })
    }

    /// The constructor's union discriminator.
    #[must_use]
    pub const fn constructor_type(&self) -> u8 {
        match self {
            Self::Noop { .. } => 0,
            Self::Immediate { .. } => 1,
            Self::Sample { .. } => RTP_SAMPLE_CONSTRUCTOR_TYPE,
            Self::SampleDescription { .. } => RTP_DESCRIPTION_CONSTRUCTOR_TYPE,
        }
    }

    /// Serialize one constructor into exactly 16 bytes.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, RTP_CONSTRUCTOR_LEN, "RtpConstructor")?;
        let mut writer = Writer::new(buf);
        writer.u8(self.constructor_type(), "RTP constructor type")?;
        match self {
            Self::Noop { pad } => writer.bytes(pad, "RTP constructor padding")?,
            Self::Immediate { count, data } => {
                writer.u8(*count, "RTP constructor count")?;
                writer.bytes(data, "RTP constructor data")?;
            }
            Self::Sample {
                track_ref_index,
                length,
                sample_number,
                sample_offset,
                bytes_per_block,
                samples_per_block,
            } => {
                writer.i8(*track_ref_index, "RTP constructor trackrefindex")?;
                writer.u16(*length, "RTP constructor length")?;
                writer.u32(*sample_number, "RTP constructor samplenumber")?;
                writer.u32(*sample_offset, "RTP constructor sampleoffset")?;
                writer.u16(*bytes_per_block, "RTP constructor bytesperblock")?;
                writer.u16(*samples_per_block, "RTP constructor samplesperblock")?;
            }
            Self::SampleDescription {
                track_ref_index,
                length,
                sample_description_index,
                sample_description_offset,
                reserved,
            } => {
                writer.i8(*track_ref_index, "RTP constructor trackrefindex")?;
                writer.u16(*length, "RTP constructor length")?;
                writer.u32(
                    *sample_description_index,
                    "RTP constructor sampledescriptionindex",
                )?;
                writer.u32(
                    *sample_description_offset,
                    "RTP constructor sampledescriptionoffset",
                )?;
                writer.u32(*reserved, "RTP constructor reserved")?;
            }
        }
        Ok(writer.position())
    }
}

/// One RTP packet's composition instructions (`RTPpacket`, §9.1.3.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RtpPacket {
    relative_time: i32,
    rtp_version: u8,
    padding: bool,
    extension: bool,
    csrc_count: u8,
    marker: bool,
    payload_type: u8,
    sequence_seed: u16,
    reserved: u16,
    extra_flag: bool,
    bframe_flag: bool,
    repeat_flag: bool,
    extra_information: Vec<u8>,
    constructors: Vec<RtpConstructor>,
}

impl RtpPacket {
    /// Build one with no extra information and no constructors.
    #[must_use]
    pub const fn new(
        relative_time: i32,
        payload_type: u8,
        sequence_seed: u16,
        csrc_count: u8,
    ) -> Self {
        Self {
            relative_time,
            rtp_version: 0,
            padding: false,
            extension: false,
            csrc_count,
            marker: false,
            payload_type,
            sequence_seed,
            reserved: 0,
            extra_flag: false,
            bframe_flag: false,
            repeat_flag: false,
            extra_information: Vec::new(),
            constructors: Vec::new(),
        }
    }

    /// `relative_time`, which warps the packet's transmission time.
    #[must_use]
    pub const fn relative_time(&self) -> i32 {
        self.relative_time
    }

    /// `RTP_version` (2 bits).
    #[must_use]
    pub const fn rtp_version(&self) -> u8 {
        self.rtp_version
    }

    /// `P_bit`.
    #[must_use]
    pub const fn padding(&self) -> bool {
        self.padding
    }

    /// `X_bit`.
    #[must_use]
    pub const fn extension(&self) -> bool {
        self.extension
    }

    /// `CSRC_count` (4 bits).
    #[must_use]
    pub const fn csrc_count(&self) -> u8 {
        self.csrc_count
    }

    /// `M_bit`.
    #[must_use]
    pub const fn marker(&self) -> bool {
        self.marker
    }

    /// `payload_type` (7 bits).
    #[must_use]
    pub const fn payload_type(&self) -> u8 {
        self.payload_type
    }

    /// `RTPsequenceseed`.
    #[must_use]
    pub const fn sequence_seed(&self) -> u16 {
        self.sequence_seed
    }

    /// The 13 reserved bits, carried as read.
    #[must_use]
    pub const fn reserved(&self) -> u16 {
        self.reserved
    }

    /// `extra_flag`.
    #[must_use]
    pub const fn extra_flag(&self) -> bool {
        self.extra_flag
    }

    /// `bframe_flag` (reserved in reception tracks).
    #[must_use]
    pub const fn bframe_flag(&self) -> bool {
        self.bframe_flag
    }

    /// `repeat_flag` (reserved in reception tracks).
    #[must_use]
    pub const fn repeat_flag(&self) -> bool {
        self.repeat_flag
    }

    /// The extra-information bytes after the length field, carried verbatim.
    #[must_use]
    pub fn extra_information(&self) -> &[u8] {
        &self.extra_information
    }

    /// The constructors, in wire order.
    #[must_use]
    pub fn constructors(&self) -> &[RtpConstructor] {
        &self.constructors
    }

    /// Append a constructor.
    pub fn push_constructor(&mut self, constructor: RtpConstructor) {
        self.constructors.push(constructor);
    }

    fn parse(cursor: &mut usize, bytes: &[u8]) -> Result<Self> {
        need_in(bytes, *cursor + RTP_PACKET_FIXED_LEN, "RTP packet")?;
        let relative_time = Reader::at(bytes, *cursor).u32("RTP relative_time")? as i32;
        *cursor += U32_LEN;
        let first = bytes[*cursor];
        let second = bytes[*cursor + U8_LEN];
        *cursor += U16_LEN;
        let rtp_version = (first & RTP_VERSION_MASK) >> RTP_VERSION_SHIFT;
        let padding = (first & RTP_PADDING_BIT) != 0;
        let extension = (first & RTP_EXTENSION_BIT) != 0;
        let csrc_count = first & RTP_CSRC_MASK;
        let marker = (second & RTP_MARKER_BIT) != 0;
        let payload_type = second & RTP_PAYLOAD_MASK;
        let sequence_seed = Reader::at(bytes, *cursor).u16("RTP sequence seed")?;
        *cursor += U16_LEN;
        let flags = Reader::at(bytes, *cursor).u16("RTP packet flags")?;
        *cursor += U16_LEN;
        let reserved = (flags & RTP_RESERVED_FLAGS_MASK) >> RTP_RESERVED_FLAGS_SHIFT;
        let extra_flag = (flags & RTP_EXTRA_FLAG) != 0;
        let bframe_flag = (flags & RTP_BFRAME_FLAG) != 0;
        let repeat_flag = (flags & RTP_REPEAT_FLAG) != 0;
        let entry_count = Reader::at(bytes, *cursor).u16("RTP entrycount")?;
        *cursor += U16_LEN;
        let mut extra_information = Vec::new();
        if extra_flag {
            need_in(bytes, *cursor + U32_LEN, "RTP extra_information_length")?;
            let length = Reader::at(bytes, *cursor).u32("RTP extra_information_length")? as usize;
            *cursor += U32_LEN;
            if length < U32_LEN {
                return Err(Error::InvalidInput("RTP extra_information_length"));
            }
            let body_len = length - U32_LEN;
            need_in(bytes, *cursor + body_len, "RTP extra information")?;
            extra_information.extend_from_slice(&bytes[*cursor..*cursor + body_len]);
            *cursor += body_len;
        }
        let constructor_bytes = usize::from(entry_count)
            .checked_mul(RTP_CONSTRUCTOR_LEN)
            .ok_or(Error::InvalidInput("RTP constructor count"))?;
        need_in(bytes, *cursor + constructor_bytes, "RTP constructors")?;
        let mut constructors = Vec::with_capacity(usize::from(entry_count));
        for _ in 0..entry_count {
            constructors.push(RtpConstructor::parse(&bytes[*cursor..])?);
            *cursor += RTP_CONSTRUCTOR_LEN;
        }
        Ok(Self {
            relative_time,
            rtp_version,
            padding,
            extension,
            csrc_count,
            marker,
            payload_type,
            sequence_seed,
            reserved,
            extra_flag,
            bframe_flag,
            repeat_flag,
            extra_information,
            constructors,
        })
    }

    fn serialized_len(&self) -> usize {
        RTP_PACKET_FIXED_LEN
            + if self.extra_flag {
                U32_LEN + self.extra_information.len()
            } else {
                0
            }
            + self.constructors.len() * RTP_CONSTRUCTOR_LEN
    }

    fn serialize_into(&self, buf: &mut [u8], cursor: &mut usize) -> Result<()> {
        need_out(buf, *cursor + self.serialized_len(), "RtpPacket")?;
        let first = (fit_mask(
            self.rtp_version,
            RTP_VERSION_MASK >> RTP_VERSION_SHIFT,
            "RTP version",
        )? << RTP_VERSION_SHIFT)
            | if self.padding { RTP_PADDING_BIT } else { 0 }
            | if self.extension { RTP_EXTENSION_BIT } else { 0 }
            | fit_mask(self.csrc_count, RTP_CSRC_MASK, "CSRC count")?;
        let second = if self.marker { RTP_MARKER_BIT } else { 0 }
            | fit_mask(self.payload_type, RTP_PAYLOAD_MASK, "payload type")?;
        let flags = (fit_mask(
            self.reserved,
            RTP_RESERVED_FLAGS_MASK >> RTP_RESERVED_FLAGS_SHIFT,
            "reserved",
        )? << RTP_RESERVED_FLAGS_SHIFT)
            | if self.extra_flag { RTP_EXTRA_FLAG } else { 0 }
            | if self.bframe_flag { RTP_BFRAME_FLAG } else { 0 }
            | if self.repeat_flag { RTP_REPEAT_FLAG } else { 0 };
        let entry_count = fit_u16(self.constructors.len(), "RTP entrycount")?;
        {
            let mut writer = Writer::at(buf, *cursor);
            writer.u32(self.relative_time as u32, "RTP relative_time")?;
            writer.bytes(&[first, second], "RTP packet flags")?;
            writer.u16(self.sequence_seed, "RTP sequence_seed")?;
            writer.u16(flags, "RTP extra flags")?;
            writer.u16(entry_count, "RTP entrycount")?;
            if self.extra_flag {
                let length = fit_u32(
                    U32_LEN + self.extra_information.len(),
                    "RTP extra_information_length",
                )?;
                writer.u32(length, "RTP extra_information_length")?;
                writer.bytes(&self.extra_information, "RTP extra_information")?;
            }
            *cursor = writer.position();
        }
        for constructor in &self.constructors {
            constructor.serialize_into(&mut buf[*cursor..])?;
            *cursor += RTP_CONSTRUCTOR_LEN;
        }
        Ok(())
    }
}

/// One RTP hint sample (`RTPsample`, §9.1.3.1) — the sample's bytes typed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RtpSample {
    reserved: u16,
    packets: Vec<RtpPacket>,
    extra_data: Vec<u8>,
}

impl RtpSample {
    /// An empty sample.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The 16-bit reserved field, carried as read.
    #[must_use]
    pub const fn reserved(&self) -> u16 {
        self.reserved
    }

    /// The packets this sample composes.
    #[must_use]
    pub fn packets(&self) -> &[RtpPacket] {
        &self.packets
    }

    /// The bytes after the last packet (`extradata`).
    #[must_use]
    pub fn extra_data(&self) -> &[u8] {
        &self.extra_data
    }

    /// Append a packet.
    pub fn push_packet(&mut self, packet: RtpPacket) {
        self.packets.push(packet);
    }

    /// Parse one sample's bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, U16_LEN + U16_LEN, "RTP sample")?;
        let packet_count = Reader::at(bytes, 0).u16("RTP packetcount")?;
        let reserved = Reader::at(bytes, U16_LEN).u16("RTP sample reserved")?;
        let mut cursor = U16_LEN + U16_LEN;
        let mut packets = Vec::with_capacity(usize::from(packet_count));
        for _ in 0..packet_count {
            packets.push(RtpPacket::parse(&mut cursor, bytes)?);
        }
        Ok(Self {
            reserved,
            packets,
            extra_data: bytes[cursor..].to_vec(),
        })
    }
}

impl Serialize for RtpSample {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        U16_LEN
            + U16_LEN
            + self
                .packets
                .iter()
                .map(RtpPacket::serialized_len)
                .sum::<usize>()
            + self.extra_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "RtpSample")?;
        let packet_count = fit_u16(self.packets.len(), "RTP packetcount")?;
        let mut writer = Writer::new(buf);
        writer.u16(packet_count, "RTP packetcount")?;
        writer.u16(self.reserved, "RTP sample reserved")?;
        let mut cursor = writer.position();
        drop(writer);
        for packet in &self.packets {
            packet.serialize_into(buf, &mut cursor)?;
        }
        Writer::at(buf, cursor).bytes(&self.extra_data, "RTP extradata")?;
        Ok(cursor + self.extra_data.len())
    }
}
