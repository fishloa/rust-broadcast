use super::*;
use super::support::*;

// SampleToChunkBox — stsc (ISO/IEC 14496-12:2026 §8.7.4)
// ---------------------------------------------------------------------------

/// `stsc` `first_chunk` offset within an entry (§8.7.4.3).
pub(super) const STSC_FIRST_CHUNK_OFFSET: usize = 0;
/// `stsc` `samples_per_chunk` offset within an entry (§8.7.4.3).
pub(super) const STSC_SAMPLES_PER_CHUNK_OFFSET: usize = core::mem::size_of::<u32>();
/// `stsc` `sample_description_index` offset within an entry (§8.7.4.3).
pub(super) const STSC_SAMPLE_DESCRIPTION_INDEX_OFFSET: usize = 2 * core::mem::size_of::<u32>();
/// Wire length of one `stsc` entry (§8.7.4.3).
pub(super) const STSC_ENTRY_LEN: usize = 3 * core::mem::size_of::<u32>();

/// Entry in the stsc chunk-to-sample table (§8.7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct StscEntry {
    /// The one-based index of the first chunk that uses `samples_per_chunk`. (ISO/IEC 14496-12:2026 §8.7.4)
    pub first_chunk: u32,
    /// The number of samples in each chunk of this run. (ISO/IEC 14496-12:2026 §8.7.4)
    pub samples_per_chunk: u32,
    /// The one-based index of the sample description (sample entry) used by this run. (ISO/IEC 14496-12:2026 §8.7.4)
    pub sample_description_index: u32,
}

/// Sample To Chunk Box (`stsc`) — §8.7.4.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleToChunkBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.7.4.)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.7.4.)
    pub flags: u32,
    /// The table entries in wire order, one per described run, sample, chunk or reference. (ISO/IEC 14496-12:2026 §8.7.4.)
    pub entries: Vec<StscEntry>,
}

impl<'a> Parse<'a> for SampleToChunkBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(bytes, FLAT_TABLE_HEADER_LEN, "stsc")?;
        let ver = bytes[FLAT_TABLE_VERSION_OFFSET];
        let flags = Reader::at(bytes, FLAT_TABLE_FLAGS_OFFSET).u24("flags")?;
        let count = Reader::at(bytes, FLAT_TABLE_COUNT_OFFSET).u32("count")? as usize;
        check_entry_count(
            bytes.len().saturating_sub(FLAT_TABLE_HEADER_LEN),
            STSC_ENTRY_LEN,
            count,
            "SampleToChunkBox.entry_count",
        )?;
        let mut entries = Vec::with_capacity(bounded_entry_count(
            bytes.len().saturating_sub(FLAT_TABLE_HEADER_LEN),
            STSC_ENTRY_LEN,
            count,
        ));
        let mut off = FLAT_TABLE_HEADER_LEN;
        for _ in 0..count {
            if off + STSC_ENTRY_LEN > bytes.len() {
                break;
            }
            entries.push(StscEntry {
                first_chunk: Reader::at(bytes, off + STSC_FIRST_CHUNK_OFFSET).u32("first_chunk")?,
                samples_per_chunk: Reader::at(bytes, off + STSC_SAMPLES_PER_CHUNK_OFFSET)
                    .u32("samples_per_chunk")?,
                sample_description_index: Reader::at(
                    bytes,
                    off + STSC_SAMPLE_DESCRIPTION_INDEX_OFFSET,
                )
                .u32("sample_description_index")?,
            });
            off += STSC_ENTRY_LEN;
        }
        Ok(Self {
            version: ver,
            flags,
            entries,
        })
    }
}

impl Serialize for SampleToChunkBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(FLAT_TABLE_HEADER_LEN + self.entries.len() * STSC_ENTRY_LEN)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleToChunkBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"stsc",
            need,
            self.version,
            self.flags,
            false,
        )?;
        let entry_count = broadcast_core::len::fit_u32(self.entries.len(), "entry_count")?;
        let u32_len = core::mem::size_of::<u32>();
        buf[c..c + u32_len].copy_from_slice(&entry_count.to_be_bytes());
        c += u32_len;
        for entry in &self.entries {
            let entry_start = c;
            buf[entry_start..entry_start + u32_len]
                .copy_from_slice(&entry.first_chunk.to_be_bytes());
            let samples = entry_start + STSC_SAMPLES_PER_CHUNK_OFFSET;
            buf[samples..samples + u32_len].copy_from_slice(&entry.samples_per_chunk.to_be_bytes());
            let description = entry_start + STSC_SAMPLE_DESCRIPTION_INDEX_OFFSET;
            buf[description..description + u32_len]
                .copy_from_slice(&entry.sample_description_index.to_be_bytes());
            c += STSC_ENTRY_LEN;
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// SampleSizeBox — stsz (ISO/IEC 14496-12:2026 §8.7.3)
// ---------------------------------------------------------------------------

/// Byte offset of `stsz` `sample_size` (§8.7.3.2).
pub(super) const STSZ_SAMPLE_SIZE_OFFSET: usize = FULLBOX_BODY_OFFSET;
/// Byte offset of `stsz` `sample_count` (§8.7.3.2).
pub(super) const STSZ_SAMPLE_COUNT_OFFSET: usize = FLAT_TABLE_HEADER_LEN;
/// Length of the `stsz` header before its per-sample size entries (§8.7.3.2).
pub(super) const STSZ_PREFIX_LEN: usize = FLAT_TABLE_HEADER_LEN + core::mem::size_of::<u32>();

/// Sample Size Box (`stsz`) — §8.7.3.
/// If `sample_size > 0`, all samples have that uniform size and the entries vec
/// is empty. If `sample_size == 0`, entries contains per-sample sizes.
///
/// `sample_count` (wire `unsigned int(32)`) is carried explicitly for the
/// same reason as `SampleAuxInfoSizesBox::sample_count` (issue #1013): when
/// `sample_size != 0` the wire count is real but `entries` stays empty, so
/// `entries.len()` alone cannot stand in for it without collapsing every
/// uniform-size track to "0 samples" on re-serialize (issue #1018).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleSizeBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.7.3.)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.7.3.)
    pub flags: u32,
    /// This sample's byte size, when the `trun` entry states it. (ISO/IEC 14496-12:2026 §8.7.3.)
    pub sample_size: u32,
    /// The number of samples described by the box or this entry. (ISO/IEC 14496-12:2026 §8.7.3.)
    pub sample_count: u32,
    /// The table entries in wire order, one per described run, sample, chunk or reference. (ISO/IEC 14496-12:2026 §8.7.3.)
    pub entries: Vec<u32>,
    /// Bytes after the last sample size the header accounts for (§8.7.3.2),
    /// carried verbatim so a rewrite is exact. Not a field of the box.
    pub(super) trailing: Vec<u8>,
}

impl SampleSizeBox {
    /// An `stsz` of `entries` with no bytes past the declared table.
    #[must_use]
    pub fn new(
        version: u8,
        flags: u32,
        sample_size: u32,
        sample_count: u32,
        entries: Vec<u32>,
    ) -> Self {
        Self {
            version,
            flags,
            sample_size,
            sample_count,
            entries,
            trailing: Vec::new(),
        }
    }

    /// The bytes after the last declared sample size, in wire order.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Keep bytes the declared table does not account for.
    #[must_use]
    pub fn with_trailing(mut self, trailing: Vec<u8>) -> Self {
        self.trailing = trailing;
        self
    }
}

impl<'a> Parse<'a> for SampleSizeBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(bytes, STSZ_PREFIX_LEN, "stsz")?;
        let ver = bytes[FULLBOX_VERSION_OFFSET];
        let flags = Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
        let sample_size = Reader::at(bytes, STSZ_SAMPLE_SIZE_OFFSET).u32("sample_size")?;
        let count = Reader::at(bytes, STSZ_SAMPLE_COUNT_OFFSET).u32("count")? as usize;
        if sample_size == 0 {
            check_entry_count(
                bytes.len().saturating_sub(STSZ_PREFIX_LEN),
                core::mem::size_of::<u32>(),
                count,
                "SampleSizeBox sample_count",
            )?;
        }
        // `entries` is only ever populated below when `sample_size == 0`
        // (per-sample sizes) — a nonzero uniform `sample_size` means the loop
        // never runs, so a wire `count` in that branch mustn't drive any
        // allocation at all, not merely a bounded one.
        let entry_len = core::mem::size_of::<u32>();
        let capacity = if sample_size == 0 {
            bounded_entry_count(
                bytes.len().saturating_sub(STSZ_PREFIX_LEN),
                entry_len,
                count,
            )
        } else {
            0
        };
        let mut entries = Vec::with_capacity(capacity);
        let trailing = if sample_size == 0 {
            let mut off = STSZ_PREFIX_LEN;
            for _ in 0..count {
                if off + entry_len > bytes.len() {
                    break;
                }
                entries.push(Reader::at(bytes, off).u32("field")?);
                off += entry_len;
            }
            bytes[off..].to_vec()
        } else {
            bytes[STSZ_PREFIX_LEN..].to_vec()
        };
        Ok(Self {
            version: ver,
            flags,
            sample_size,
            sample_count: count as u32,
            entries,
            trailing,
        })
    }
}

impl Serialize for SampleSizeBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let count = if self.sample_size == 0 {
            self.entries.len()
        } else {
            0
        };
        crate::box_types::box_len(
            STSZ_PREFIX_LEN + count * core::mem::size_of::<u32>() + self.trailing.len(),
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        if self.sample_size == 0 && self.entries.len() != self.sample_count as usize {
            return Err(Error::InvalidInput(
                "stsz: entries.len() must equal sample_count when sample_size == 0",
            ));
        }
        let need = self.serialized_len();
        need_out(buf, need, "SampleSizeBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"stsz",
            need,
            self.version,
            self.flags,
            false,
        )?;
        let u32_len = core::mem::size_of::<u32>();
        buf[c..c + u32_len].copy_from_slice(&self.sample_size.to_be_bytes());
        c += u32_len;
        buf[c..c + u32_len].copy_from_slice(&self.sample_count.to_be_bytes());
        c += u32_len;
        for &sz in &self.entries {
            buf[c..c + u32_len].copy_from_slice(&sz.to_be_bytes());
            c += u32_len;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(c + self.trailing.len())
    }
}

// ---------------------------------------------------------------------------
// ChunkOffsetBox — stco (ISO/IEC 14496-12:2026 §8.7.5)
// ---------------------------------------------------------------------------

/// Chunk Offset Box (`stco`) — §8.7.5 (32-bit offsets).
/// 64-bit offsets via `co64` are captured as an opaque box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ChunkOffsetBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.7.5)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.7.5)
    pub flags: u32,
    /// The table entries in wire order, one per described run, sample, chunk or reference. (ISO/IEC 14496-12:2026 §8.7.5)
    pub entries: Vec<u32>,
}

impl<'a> Parse<'a> for ChunkOffsetBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, entries) = parse_flat_table(
            bytes,
            "stco",
            "ChunkOffsetBox.entry_count",
            core::mem::size_of::<u32>(),
            |b| Reader::new(b).u32("entry"),
        )?;
        let entries = entries
            .into_iter()
            .collect::<core::result::Result<Vec<_>, _>>()?;
        Ok(Self {
            version,
            flags,
            entries,
        })
    }
}

impl Serialize for ChunkOffsetBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        flat_table_len(self.entries.len(), core::mem::size_of::<u32>())
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_flat_table(
            buf,
            b"stco",
            (self.version, self.flags),
            &self.entries,
            core::mem::size_of::<u32>(),
            |entry, out| {
                let u32_len = core::mem::size_of::<u32>();
                out[..u32_len].copy_from_slice(&entry.to_be_bytes());
                Ok(u32_len)
            },
        )
    }
}

// ---------------------------------------------------------------------------
// ChunkLargeOffsetBox — co64 (ISO/IEC 14496-12:2026 §8.7.5)
// ---------------------------------------------------------------------------

/// Chunk Large Offset Box (`co64`) — §8.7.5 (64-bit chunk offsets).
///
/// The 64-bit sibling of [`ChunkOffsetBox`], used when any chunk offset exceeds
/// [`u32::MAX`]. Same semantics; each entry is an absolute byte offset into the
/// file of the first sample in a chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ChunkLargeOffsetBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.7.5)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.7.5)
    pub flags: u32,
    /// The table entries in wire order, one per described run, sample, chunk or reference. (ISO/IEC 14496-12:2026 §8.7.5)
    pub entries: Vec<u64>,
}

impl<'a> Parse<'a> for ChunkLargeOffsetBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, entries) = parse_flat_table(
            bytes,
            "co64",
            "ChunkLargeOffsetBox.entry_count",
            core::mem::size_of::<u64>(),
            |b| Reader::new(b).u64("entry"),
        )?;
        let entries = entries
            .into_iter()
            .collect::<core::result::Result<Vec<_>, _>>()?;
        Ok(Self {
            version,
            flags,
            entries,
        })
    }
}

impl Serialize for ChunkLargeOffsetBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        flat_table_len(self.entries.len(), core::mem::size_of::<u64>())
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_flat_table(
            buf,
            b"co64",
            (self.version, self.flags),
            &self.entries,
            core::mem::size_of::<u64>(),
            |entry, out| {
                let u64_len = core::mem::size_of::<u64>();
                out[..u64_len].copy_from_slice(&entry.to_be_bytes());
                Ok(u64_len)
            },
        )
    }
}

// ---------------------------------------------------------------------------
// SyncSampleBox — stss (ISO/IEC 14496-12:2026 §8.6.2)
// ---------------------------------------------------------------------------

/// Sync Sample Box (`stss`) — §8.6.2.
///
/// Lists the 1-based indices of the sync (random-access) samples. If the box is
/// absent every sample is a sync sample; when present it is the exhaustive list
/// of random-access points.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SyncSampleBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.6.2.)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.6.2.)
    pub flags: u32,
    /// 1-based sample numbers that are sync samples.
    pub entries: Vec<u32>,
}

impl<'a> Parse<'a> for SyncSampleBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, entries) = parse_flat_table(
            bytes,
            "stss",
            "SyncSampleBox.entry_count",
            core::mem::size_of::<u32>(),
            |b| Reader::new(b).u32("entry"),
        )?;
        let entries = entries
            .into_iter()
            .collect::<core::result::Result<Vec<_>, _>>()?;
        Ok(Self {
            version,
            flags,
            entries,
        })
    }
}

impl Serialize for SyncSampleBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        flat_table_len(self.entries.len(), core::mem::size_of::<u32>())
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_flat_table(
            buf,
            b"stss",
            (self.version, self.flags),
            &self.entries,
            core::mem::size_of::<u32>(),
            |entry, out| {
                let u32_len = core::mem::size_of::<u32>();
                out[..u32_len].copy_from_slice(&entry.to_be_bytes());
                Ok(u32_len)
            },
        )
    }
}

// ---------------------------------------------------------------------------
// PartialSyncSampleBox — stps (QuickTime)
// ---------------------------------------------------------------------------

/// Four-CC of the QuickTime partial sync sample atom.
pub const STPS: [u8; BOX_TYPE_SIZE] = *b"stps";

/// Partial Sync Sample atom (`stps`) — QuickTime File Format, "Partial sync
/// sample atom", `private/specs-verified/apple/isobmff/qtff-2026-aperture-gmhd-wave-rawvideo.md`.
///
/// Lists the 1-based numbers of the samples that are partial sync samples
/// (for example an open-GOP MPEG-2 I-frame). Such samples are not listed in
/// `stss`. The layout is that of `stss`: version, flags, an entry count and
/// one 32-bit sample number per entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PartialSyncSampleBox {
    version: u8,
    flags: u32,
    entries: Vec<u32>,
    pub(super) trailing: Vec<u8>,
}

impl PartialSyncSampleBox {
    /// A version-0 atom listing `entries`.
    #[must_use]
    pub fn new(entries: Vec<u32>) -> Self {
        Self {
            version: 0,
            flags: 0,
            entries,
            trailing: Vec::new(),
        }
    }

    /// Bytes after the declared table, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The atom version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The atom flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The 1-based sample numbers of the partial sync samples.
    #[must_use]
    pub fn entries(&self) -> &[u32] {
        &self.entries
    }
}

impl<'a> Parse<'a> for PartialSyncSampleBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, entries) = parse_flat_table(
            bytes,
            "stps",
            "PartialSyncSampleBox.entry_count",
            core::mem::size_of::<u32>(),
            |b| Reader::new(b).u32("entry"),
        )?;
        let entries = entries
            .into_iter()
            .collect::<core::result::Result<Vec<_>, _>>()?;
        let compact = crate::box_types::compact_form(bytes)?;
        let table_end = FLAT_TABLE_HEADER_LEN + entries.len() * core::mem::size_of::<u32>();
        Ok(Self {
            version,
            flags,
            entries,
            trailing: compact.get(table_end..).unwrap_or_default().to_vec(),
        })
    }
}

impl Serialize for PartialSyncSampleBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(
            FLAT_TABLE_HEADER_LEN
                + self.entries.len() * core::mem::size_of::<u32>()
                + self.trailing.len(),
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "PartialSyncSampleBox")?;
        let mut c = write_full_box_header(buf, &STPS, need, self.version, self.flags, false)?;
        let u32_len = core::mem::size_of::<u32>();
        let count = broadcast_core::len::fit_u32(self.entries.len(), "stps.entry_count")?;
        buf[c..c + u32_len].copy_from_slice(&count.to_be_bytes());
        c += u32_len;
        for entry in &self.entries {
            buf[c..c + u32_len].copy_from_slice(&entry.to_be_bytes());
            c += u32_len;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(c + self.trailing.len())
    }
}

// ---------------------------------------------------------------------------
// CompactSampleSizeBox — stz2 (ISO/IEC 14496-12:2026 §8.7.3.3)
// ---------------------------------------------------------------------------

/// `stz2` reserved-field length before `field_size` (§8.7.3.3.1).
pub(super) const STZ2_RESERVED_LEN: usize = 3;
/// Byte offset of `stz2` `field_size` (§8.7.3.3.1).
pub(super) const STZ2_FIELD_SIZE_OFFSET: usize = FULLBOX_BODY_OFFSET + STZ2_RESERVED_LEN;
/// Byte offset of `stz2` `sample_count` (§8.7.3.3.1).
pub(super) const STZ2_SAMPLE_COUNT_OFFSET: usize = STZ2_FIELD_SIZE_OFFSET + 1;
/// Length of the `stz2` header before its size entries (§8.7.3.3.1).
pub(super) const STZ2_PREFIX_LEN: usize = STZ2_SAMPLE_COUNT_OFFSET + core::mem::size_of::<u32>();
/// Bits in one byte.
pub(super) const STZ2_BITS_PER_BYTE: usize = u8::BITS as usize;
/// Shift that places the first 4-bit entry in a packed byte's high nibble (§8.7.3.3.2).
pub(super) const STZ2_HIGH_NIBBLE_SHIFT: u32 = 4;
/// Mask of one 4-bit packed entry.
pub(super) const STZ2_NIBBLE_MASK: u8 = 0x0F;
/// Entries packed into one byte when `field_size` is 4 (§8.7.3.3.2).
pub(super) const STZ2_ENTRIES_PER_NIBBLE_BYTE: usize = 2;

/// The `stz2` `field_size` values the spec allows (§8.7.3.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompactFieldSize {
    Bits4,
    Bits8,
    Bits16,
}

impl CompactFieldSize {
    fn parse(field_size: u8) -> Result<Self> {
        match field_size {
            4 => Ok(Self::Bits4),
            8 => Ok(Self::Bits8),
            16 => Ok(Self::Bits16),
            _ => Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "stz2.field_size",
                    u64::from(field_size),
                    "field_size must be 4, 8 or 16 (ISO/IEC 14496-12:2026 §8.7.3.3.2)",
                ),
            )),
        }
    }

    const fn bits(self) -> u32 {
        match self {
            Self::Bits4 => 4,
            Self::Bits8 => 8,
            Self::Bits16 => 16,
        }
    }

    /// Bytes needed to pack `count` entries at this width.
    fn packed_len(self, count: usize) -> usize {
        let total_bits = count.saturating_mul(self.bits() as usize);
        total_bits.div_ceil(STZ2_BITS_PER_BYTE)
    }
}

/// Compact Sample Size Box (`stz2`) — ISO/IEC 14496-12:2026 §8.7.3.3.
///
/// The compact sibling of [`SampleSizeBox`]: every entry is `field_size`
/// (4, 8 or 16) bits wide, and two 4-bit entries share one byte with the first
/// entry in the high nibble (§8.7.3.3.2). `entries` holds each size widened to
/// a `u32`, so a caller reads the same values whichever size table the file
/// chose.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CompactSampleSizeBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.7.3.3.)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.7.3.3.)
    pub flags: u32,
    /// Width of one size entry in bits: 4, 8 or 16 (§8.7.3.3.2).
    pub field_size: u8,
    /// The number of samples described by the box or this entry. (ISO/IEC 14496-12:2026 §8.7.3.3.)
    pub sample_count: u32,
    /// The table entries in wire order, one per described run, sample, chunk or reference. (ISO/IEC 14496-12:2026 §8.7.3.3.)
    pub entries: Vec<u32>,
}

impl<'a> Parse<'a> for CompactSampleSizeBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(bytes, STZ2_PREFIX_LEN, "stz2")?;
        let version = bytes[FLAT_TABLE_VERSION_OFFSET];
        let flags = Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
        let field_size = bytes[STZ2_FIELD_SIZE_OFFSET];
        let size = CompactFieldSize::parse(field_size)?;
        let count = Reader::at(bytes, STZ2_SAMPLE_COUNT_OFFSET).u32("count")? as usize;
        let payload = &bytes[STZ2_PREFIX_LEN..];
        let needed = size.packed_len(count);
        if needed > payload.len() {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                STZ2_PREFIX_LEN.saturating_add(needed),
                bytes.len(),
                "stz2 sample sizes",
            )));
        }
        let payload = &payload[..needed];
        let entries: Vec<u32> = match size {
            CompactFieldSize::Bits4 => payload
                .iter()
                .flat_map(|&b| {
                    [
                        u32::from(b >> STZ2_HIGH_NIBBLE_SHIFT),
                        u32::from(b & STZ2_NIBBLE_MASK),
                    ]
                })
                .take(count)
                .collect(),
            CompactFieldSize::Bits8 => payload.iter().take(count).map(|&b| u32::from(b)).collect(),
            CompactFieldSize::Bits16 => payload
                .chunks_exact(core::mem::size_of::<u16>())
                .take(count)
                .map(|c| u32::from(u16::from_be_bytes([c[0], c[1]])))
                .collect(),
        };
        Ok(Self {
            version,
            flags,
            field_size,
            sample_count: count as u32,
            entries,
        })
    }
}

impl Serialize for CompactSampleSizeBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let total_bits = self
            .entries
            .len()
            .saturating_mul(usize::from(self.field_size));
        crate::box_types::box_len(STZ2_PREFIX_LEN + total_bits.div_ceil(STZ2_BITS_PER_BYTE))
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        if self.entries.len() != self.sample_count as usize {
            return Err(Error::InvalidInput(
                "stz2: entries.len() must equal sample_count",
            ));
        }
        let size = CompactFieldSize::parse(self.field_size)?;
        let need = self.serialized_len();
        need_out(buf, need, "CompactSampleSizeBox")?;
        let mut c = crate::box_types::write_full_box_header(
            buf,
            b"stz2",
            need,
            self.version,
            self.flags,
            false,
        )?;
        buf[c..c + STZ2_RESERVED_LEN].fill(0);
        c += STZ2_RESERVED_LEN;
        buf[c] = self.field_size;
        c += 1;
        let u32_len = core::mem::size_of::<u32>();
        buf[c..c + u32_len].copy_from_slice(&self.sample_count.to_be_bytes());
        c += u32_len;
        match size {
            CompactFieldSize::Bits4 => {
                for pair in self.entries.chunks(STZ2_ENTRIES_PER_NIBBLE_BYTE) {
                    let high = broadcast_core::len::fit_bits(
                        u64::from(pair[0]),
                        size.bits(),
                        "stz2.entry_size",
                    )? as u8;
                    let low = match pair.get(1) {
                        Some(&value) => broadcast_core::len::fit_bits(
                            u64::from(value),
                            size.bits(),
                            "stz2.entry_size",
                        )? as u8,
                        None => 0,
                    };
                    buf[c] = (high << STZ2_HIGH_NIBBLE_SHIFT) | low;
                    c += 1;
                }
            }
            CompactFieldSize::Bits8 => {
                for &value in &self.entries {
                    buf[c] = broadcast_core::len::fit_bits(
                        u64::from(value),
                        size.bits(),
                        "stz2.entry_size",
                    )? as u8;
                    c += 1;
                }
            }
            CompactFieldSize::Bits16 => {
                let u16_len = core::mem::size_of::<u16>();
                for &value in &self.entries {
                    let wide = broadcast_core::len::fit_bits(
                        u64::from(value),
                        size.bits(),
                        "stz2.entry_size",
                    )? as u16;
                    buf[c..c + u16_len].copy_from_slice(&wide.to_be_bytes());
                    c += u16_len;
                }
            }
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// SampleDependencyTypeBox — sdtp (ISO/IEC 14496-12:2026 §8.6.4)
// ---------------------------------------------------------------------------

/// `sdtp` shortest prefix: the Box header plus the FullBox version/flags.
pub(super) const SDTP_MIN_LEN: usize = FULLBOX_BODY_OFFSET;
/// Shift of the `is_leading` field in an `sdtp` sample byte (§8.6.4.2).
pub(super) const SDTP_IS_LEADING_SHIFT: u8 = 6;
/// Shift of the `sample_depends_on` field in an `sdtp` sample byte (§8.6.4.2).
pub(super) const SDTP_SAMPLE_DEPENDS_ON_SHIFT: u8 = 4;
/// Shift of the `sample_is_depended_on` field in an `sdtp` sample byte (§8.6.4.2).
pub(super) const SDTP_SAMPLE_IS_DEPENDED_ON_SHIFT: u8 = 2;
/// Shift of the `sample_has_redundancy` field in an `sdtp` sample byte (§8.6.4.2).
pub(super) const SDTP_SAMPLE_HAS_REDUNDANCY_SHIFT: u8 = 0;
/// Mask of one 2-bit `sdtp` field (§8.6.4.2).
pub(super) const SDTP_FIELD_MASK: u8 = 0x03;

/// Sample Dependency Type Box (`sdtp`) — ISO/IEC 14496-12:2026 §8.6.4.
///
/// One byte per sample, four 2-bit fields (§8.6.4.2). The table's length is the
/// size of the box, so it carries no count of its own; `entries.len()` is the
/// sample count the size table declared.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleDependencyTypeBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields. (ISO/IEC 14496-12:2026 §8.6.4.)
    pub version: u8,
    /// The FullBox 24-bit `flags`; interpreted per the clause for this box. (ISO/IEC 14496-12:2026 §8.6.4.)
    pub flags: u32,
    /// One packed dependency byte per sample (§8.6.4.2).
    pub entries: Vec<u8>,
}

impl SampleDependencyTypeBox {
    fn field(&self, sample: u32, shift: u8) -> Option<u8> {
        let byte = *self.entries.get(usize::try_from(sample).ok()?)?;
        Some((byte >> shift) & SDTP_FIELD_MASK)
    }

    /// The `is_leading` value of sample `sample` (§8.6.4.3), or `None` past the
    /// table.
    #[must_use]
    pub fn is_leading(&self, sample: u32) -> Option<u8> {
        self.field(sample, SDTP_IS_LEADING_SHIFT)
    }

    /// The `sample_depends_on` value of sample `sample` (§8.6.4.3), or `None`
    /// past the table.
    #[must_use]
    pub fn sample_depends_on(&self, sample: u32) -> Option<u8> {
        self.field(sample, SDTP_SAMPLE_DEPENDS_ON_SHIFT)
    }

    /// The `sample_is_depended_on` value of sample `sample` (§8.6.4.3), or
    /// `None` past the table.
    #[must_use]
    pub fn sample_is_depended_on(&self, sample: u32) -> Option<u8> {
        self.field(sample, SDTP_SAMPLE_IS_DEPENDED_ON_SHIFT)
    }

    /// The `sample_has_redundancy` value of sample `sample` (§8.6.4.3), or
    /// `None` past the table.
    #[must_use]
    pub fn sample_has_redundancy(&self, sample: u32) -> Option<u8> {
        self.field(sample, SDTP_SAMPLE_HAS_REDUNDANCY_SHIFT)
    }
}

impl<'a> Parse<'a> for SampleDependencyTypeBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(bytes, SDTP_MIN_LEN, "sdtp")?;
        Ok(Self {
            version: bytes[FLAT_TABLE_VERSION_OFFSET],
            flags: Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?,
            entries: bytes[SDTP_MIN_LEN..].to_vec(),
        })
    }
}

impl Serialize for SampleDependencyTypeBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(FULLBOX_BODY_OFFSET + self.entries.len())
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleDependencyTypeBox")?;
        let mut c = crate::box_types::write_full_box_header(
            buf,
            b"sdtp",
            need,
            self.version,
            self.flags,
            false,
        )?;
        buf[c..c + self.entries.len()].copy_from_slice(&self.entries);
        c += self.entries.len();
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// SampleDescriptionBox — stsd (ISO/IEC 14496-12:2026 §8.5.2)
// ---------------------------------------------------------------------------

/// The `entry_version`-1 ("AudioSampleEntryV1") form of an audio sample entry —
/// ISO/IEC 14496-12:2026 §12.2.3.2.
///
/// A plain `AudioSampleEntry` carries the sampling rate as a 16.16 fixed-point
/// `u32`, so its integer part is limited to 65535 Hz. A rate above that (88.2,
/// 96, 176.4, 192 kHz, …) cannot be represented and is silently truncated:
/// `192000 << 16` keeps only `0xEE000000`, whose integer part reads back as
/// 60928 Hz (`96000` gives `0x77000000` -> 30464 Hz). The spec's answer
/// is to use the v1 entry, whose `entry_version` field is 1, whose `samplerate`
/// field is the placeholder `1 << 16`, and which carries the real rate in a
/// [`SamplingRateBox`]. Such an entry must sit in an `stsd` with
/// `version == 1`.
///
/// This type exists so the constants have one home; the flag is carried per
/// sample entry as its `entry_version` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioSampleEntryV1;

impl AudioSampleEntryV1 {
    /// The `entry_version` value that marks an `AudioSampleEntryV1`
    /// (ISO/IEC 14496-12:2026 §12.2.3.2: "must be 1").
    pub const ENTRY_VERSION: u16 = 1;
    /// The `stsd` `version` an `AudioSampleEntryV1` requires — "must be in an
    /// stsd with version == 1" (ISO/IEC 14496-12:2026 §12.2.3.2).
    pub const STSD_VERSION: u8 = 1;
    /// The placeholder written into the v1 `samplerate` field:
    /// `template unsigned int(32) samplerate = 1<<16;` (§12.2.3.2).
    pub const SAMPLERATE_PLACEHOLDER: u32 = 1 << 16;

    /// Whether an `AudioSampleEntry`'s 16.16 fixed-point `samplerate` field can
    /// carry `rate` without losing its integer part.
    ///
    /// The integer part is the top 16 bits, so any rate above `u16::MAX` needs
    /// the v1 form (ISO/IEC 14496-12:2026 §12.2.3 vs §12.2.3.2).
    pub fn rate_fits_v0(rate: u32) -> bool {
        rate <= u32::from(u16::MAX)
    }
}

/// Sampling Rate Box (`srat`) — ISO/IEC 14496-12:2026 §12.2.3.1.
///
/// Carries the *actual* sampling rate of an audio track whose rate does not fit
/// the 16.16 fixed-point `samplerate` field of an AudioSampleEntry. It is valid
/// only inside an `AudioSampleEntryV1` (whose `entry_version` is 1 and which
/// must sit in an `stsd` with `version == 1`), where it overrides the
/// `samplerate` field — that field is then written as `1 << 16` (`0x00010000`).
///
/// ```text
/// aligned(8) class SamplingRateBox extends FullBox('srat') {
///     unsigned int(32) sampling_rate;
/// }
/// ```
///
/// 88.2, 96, 176.4 and 192 kHz tracks use this box: `96000 << 16` truncated to
/// the 16.16 field's integer part reads back as 30464 Hz, and `192000 << 16` as
/// 60928 Hz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SamplingRateBox {
    /// Version of the `FullBox` (`srat` is defined with version 0, flags 0).
    pub version: u8,
    /// The FullBox flags carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §12.2.3.1.)
    pub flags: u32,
    /// Actual sampling rate in Hz.
    pub sampling_rate: u32,
}

impl SamplingRateBox {
    /// FourCC of this box.
    pub const FOURCC: [u8; BOX_TYPE_SIZE] = *b"srat";
    /// Box size in bytes (8-byte header + FullBox header + one `u32`).
    pub const SIZE: usize = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>();

    /// Build a version-0/flags-0 `srat` for the given rate.
    pub fn new(sampling_rate: u32) -> Self {
        Self {
            version: 0,
            flags: 0,
            sampling_rate,
        }
    }
}

impl Serialize for SamplingRateBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        Self::SIZE
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = Self::SIZE;
        need_out(buf, need, "SamplingRateBox")?;
        buf[0..BOX_TYPE_SIZE].copy_from_slice(&(need as u32).to_be_bytes());
        buf[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE].copy_from_slice(&Self::FOURCC);
        buf[FULLBOX_VERSION_OFFSET] = self.version;
        let fb = self.flags.to_be_bytes();
        buf[FULLBOX_FLAGS_WIRE_OFFSET..FULLBOX_BODY_OFFSET]
            .copy_from_slice(&fb[FULLBOX_VERSION_LEN..]);
        buf[FULLBOX_BODY_OFFSET..FULLBOX_BODY_OFFSET + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.sampling_rate.to_be_bytes());
        Ok(need)
    }
}

impl<'a> Parse<'a> for SamplingRateBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, Self::SIZE, "srat")?;
        // The four-CC is validated, not assumed: this parser is also reached
        // from a raw child-box walk, where the bytes preceding it may belong to
        // any box at all (a wrong box parsed as an `srat` would silently supply
        // a bogus rate).
        if bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != Self::FOURCC {
            return Err(Error::InvalidInput("SamplingRateBox: not an 'srat' box"));
        }
        let version = bytes[FULLBOX_VERSION_OFFSET];
        let flags = Reader::at(bytes, FULLBOX_FLAGS_WIRE_OFFSET).u24("flags")?;
        let sampling_rate = Reader::at(bytes, FULLBOX_BODY_OFFSET).u32("sampling_rate")?;
        Ok(Self {
            version,
            flags,
            sampling_rate,
        })
    }
}

/// Read the `srat` body out of an audio sample entry's config boxes, if any.
///
/// A `SamplingRateBox` may appear at most once and takes precedence over the
/// entry's 16.16 `samplerate` field (ISO/IEC 14496-12:2026 §12.2.3.1).
///
/// Returns `None` — leaving the entry's own 16.16 field to stand — when the box
/// is absent, fails to parse, or declares `sampling_rate == 0`. A zero rate is
/// not a rate: honouring it would *replace* a perfectly good 16.16 field with
/// "0 Hz", which is strictly worse than ignoring the malformed box.
pub fn sampling_rate_override(config_boxes: &[OpaqueBox]) -> Option<u32> {
    let b = config_boxes
        .iter()
        .find(|b| b.box_type == SamplingRateBox::FOURCC)?;
    // The body was captured without its 8-byte header; rebuild the FullBox
    // bytes so the typed parser sees a complete box.
    let mut full = vec![0u8; BOX_HEADER_MIN_SIZE + b.data.len()];
    full[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE].copy_from_slice(&b.box_type);
    full[BOX_HEADER_MIN_SIZE..].copy_from_slice(&b.data);
    let srat = SamplingRateBox::parse(&full).ok()?;
    if srat.sampling_rate == 0 {
        return None;
    }
    Some(srat.sampling_rate)
}

/// Width of the `reserved[3]` block in an audio sample entry (§12.2.3.2).

/// AAC audio sample entry (`mp4a`) — ISO/IEC 14496-12:2026 §12.2.3.
///
/// Wire layout (32 bytes before optional config children):
/// - SampleEntry: reserved(6) + data_reference_index(16) = 8 bytes
/// - AudioSampleEntry reserved `[2]`: 8 bytes
/// - channelcount(16) + samplesize(16) + predefined(16) + reserved(16) + samplerate(32) = 16 bytes
/// - then config boxes (esds, etc.)
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Mp4aSampleEntry {
    /// The SampleEntry `reserved[6]` bytes (§8.5.2.2), written back verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// The FourCC of this sample entry — `mp4a`, or `enca` when the track is
    /// CENC-protected (the `sinf` child then carries the real codec under
    /// `frma`). Previously hard-coded to `mp4a` on serialize, which silently
    /// re-labelled a protected audio track as clear on any parse -> serialize
    /// round trip (issue #1017).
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
    /// The one-based index of the data reference entry locating this sample's media data. (ISO/IEC 14496-12:2026 §12.2.3.)
    pub data_reference_index: u16,
    /// The number of audio channels declared by the sample entry. (ISO/IEC 14496-12:2026 §12.2.3.)
    pub channelcount: u16,
    /// The sample size in bits declared by the sample entry; 16 is the usual PCM size. (ISO/IEC 14496-12:2026 §12.2.3.)
    pub samplesize: u16,
    /// The `pre_defined` + `reserved` pair (ISO/IEC 14496-12:2026 §12.2.3) — or, in
    /// a QuickTime sound description, `compression_ID` + `packet_size`.
    /// QuickTime's VBR marker is `compression_ID = -2` (`ff fe`), so this is
    /// not always zero and must survive a round trip.
    pub compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    /// The sampling rate as a 16.16 fixed-point value; an `srat` box carries rates that do not fit. (ISO/IEC 14496-12:2026 §12.2.3.)
    pub samplerate: u32,
    /// The QuickTime version 1/2 extension, when the entry carries one.
    pub quicktime: Option<QuickTimeSound>,
    /// The codec configuration boxes after the fixed sample-entry fields, in wire order. (ISO/IEC 14496-12:2026 §12.2.3.)
    pub config_boxes: Vec<OpaqueBox>,
    /// Bytes after the last complete child, kept verbatim.
    pub trailing: Vec<u8>,
}

// ---------------------------------------------------------------------------
