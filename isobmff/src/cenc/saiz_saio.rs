use super::*;

// saiz — SampleAuxiliaryInformationSizesBox (ISO/IEC 14496-12:2026 §8.7.8)
// ---------------------------------------------------------------------------

/// Four-CC of the Sample Auxiliary Information Sizes Box (`saiz`, ISO/IEC 14496-12:2026 §8.7.8).
pub const SAIZ: [u8; 4] = *b"saiz";

/// Sample Auxiliary Information Sizes Box (`saiz`) — §8.7.8.
///
/// `sample_count` (wire `unsigned int(32)`) is carried explicitly: unlike
/// `sample_info_sizes.len()`, it does not collapse to 0 when
/// `default_sample_info_size != 0` (the uniform-size form, where the wire
/// carries a count but no per-sample table). Round-tripping a uniform-size
/// `saiz` through `sample_info_sizes.len()` alone silently declared every
/// such box "0 samples of aux info" (issue #1013).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleAuxInfoSizesBox {
    /// The FullBox version byte carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §8.7.8.)
    pub version: u8,
    /// The FullBox flags bit 0 sets a default aux-info size for all samples. (ISO/IEC 14496-12:2026 §8.7.8.)
    pub flags: u32,
    /// The four-character auxiliary data type of the sample auxiliary information. (ISO/IEC 14496-12:2026 §8.7.8.)
    pub aux_info_type: Option<u32>,
    /// The parameter qualifying `aux_info_type`, or zero when it has none. (ISO/IEC 14496-12:2026 §8.7.8.)
    pub aux_info_type_parameter: Option<u32>,
    /// Width on the wire follows `version`: 8, 16 or 32 bits (§8.7.8.2).
    pub default_sample_info_size: u32,
    /// The number of samples described by the box or this entry. (ISO/IEC 14496-12:2026 §8.7.8.)
    pub sample_count: u32,
    /// Same width as `default_sample_info_size`.
    pub sample_info_sizes: Vec<u32>,
    /// Bytes after the last sample size the header accounts for (§8.7.8.2),
    /// carried verbatim so a rewrite is exact. Not a field of the box.
    trailing: Vec<u8>,
}

impl SampleAuxInfoSizesBox {
    /// A `saiz` with no bytes past the declared table.
    #[must_use]
    pub fn new(
        version: u8,
        flags: u32,
        aux_info_type: Option<u32>,
        aux_info_type_parameter: Option<u32>,
        default_sample_info_size: u32,
        sample_count: u32,
        sample_info_sizes: Vec<u32>,
    ) -> Self {
        Self {
            version,
            flags,
            aux_info_type,
            aux_info_type_parameter,
            default_sample_info_size,
            sample_count,
            sample_info_sizes,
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

    /// Parse a `saiz` box from full box bytes (including 8-byte box header + FullBox).
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE,
            "saiz header",
        )?;
        let (version, flags) = fullbox_version_flags(&bytes[FULLBOX_VERSION_OFFSET..]);
        Self::parse_body(
            &bytes[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..],
            version,
            flags,
        )
    }

    /// Parse a `saiz` box from FullBox body bytes.
    pub fn parse_body(bytes: &[u8], version: u8, flags: u32) -> Result<Self> {
        let mut offset = 0usize;
        let (aux_info_type, aux_info_type_parameter) = if (flags & AUX_INFO_TYPE_FLAG) != 0 {
            need_in(bytes, AUX_INFO_LEN, "saiz aux_info_type")?;
            let ty = Reader::at(bytes, 0).u32("ty")?;
            let param = Reader::at(bytes, core::mem::size_of::<u32>()).u32("param")?;
            offset = AUX_INFO_LEN;
            (Some(ty), Some(param))
        } else {
            (None, None)
        };
        let width = saiz_size_width(version)?;
        need_in(
            bytes,
            offset + width + COUNT_FIELD_LEN,
            "saiz default_sample_info_size+sample_count",
        )?;
        let default_size = read_be(&bytes[offset..offset + width]);
        offset += width;
        let sample_count_wire = Reader::at(bytes, offset).u32("sample_count_wire")?;
        offset += COUNT_FIELD_LEN;
        let (sample_info_sizes, trailing) = if default_size == 0 {
            let sample_count = sample_count_wire as usize;
            let table = sample_count
                .checked_mul(width)
                .ok_or(Error::InvalidInput("saiz sample_count overflows the body"))?;
            need_in(bytes, offset + table, "saiz sample_info_size")?;
            let sizes = bytes[offset..offset + table]
                .chunks_exact(width)
                .map(read_be)
                .collect();
            (sizes, bytes[offset + table..].to_vec())
        } else {
            (Vec::new(), bytes[offset..].to_vec())
        };
        Ok(Self {
            version,
            flags,
            aux_info_type,
            aux_info_type_parameter,
            default_sample_info_size: default_size,
            sample_count: sample_count_wire,
            sample_info_sizes,
            trailing,
        })
    }
}

impl Serialize for SampleAuxInfoSizesBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;
        if (self.flags & AUX_INFO_TYPE_FLAG) != 0 {
            n += AUX_INFO_LEN;
        }
        let width = saiz_size_width(self.version).unwrap_or(1);
        n += width + COUNT_FIELD_LEN;
        if self.default_sample_info_size == 0 {
            n += self.sample_info_sizes.len() * width;
        }
        crate::box_types::box_len(n + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleAuxInfoSizesBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"saiz",
            need,
            self.version,
            self.flags,
            false,
        )?;
        if (self.flags & AUX_INFO_TYPE_FLAG) != 0 {
            let ty = self.aux_info_type.unwrap_or(0);
            let param = self.aux_info_type_parameter.unwrap_or(0);
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&ty.to_be_bytes());
            c += core::mem::size_of::<u32>();
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&param.to_be_bytes());
            c += core::mem::size_of::<u32>();
        }
        let width = saiz_size_width(self.version)?;
        write_be(
            buf,
            &mut c,
            self.default_sample_info_size,
            width,
            "default_sample_info_size",
        )?;
        if self.default_sample_info_size == 0
            && self.sample_info_sizes.len() != self.sample_count as usize
        {
            return Err(Error::InvalidInput(
                "saiz: sample_info_sizes.len() must equal sample_count when default_sample_info_size == 0",
            ));
        }
        buf[c..c + COUNT_FIELD_LEN].copy_from_slice(&self.sample_count.to_be_bytes());
        c += COUNT_FIELD_LEN;
        if self.default_sample_info_size == 0 {
            for &v in &self.sample_info_sizes {
                write_be(buf, &mut c, v, width, "sample_info_size")?;
            }
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(c + self.trailing.len())
    }
}

// ---------------------------------------------------------------------------
// saio — SampleAuxiliaryInformationOffsetsBox (ISO/IEC 14496-12:2026 §8.7.9)
// ---------------------------------------------------------------------------

/// Four-CC of the Sample Auxiliary Information Offsets Box (`saio`, ISO/IEC 14496-12:2026 §8.7.9).
pub const SAIO: [u8; 4] = *b"saio";

/// Sample Auxiliary Information Offsets Box (`saio`) — §8.7.9.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleAuxInfoOffsetsBox {
    /// The FullBox version byte carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §8.7.9.)
    pub version: u8,
    /// The FullBox flags bit 0 sets `sample_offset` as the base for all offsets. (ISO/IEC 14496-12:2026 §8.7.9.)
    pub flags: u32,
    /// The four-character auxiliary data type of the sample auxiliary information. (ISO/IEC 14496-12:2026 §8.7.9.)
    pub aux_info_type: Option<u32>,
    /// The parameter qualifying `aux_info_type`, or zero when it has none. (ISO/IEC 14496-12:2026 §8.7.9.)
    pub aux_info_type_parameter: Option<u32>,
    /// The file offsets at which each sample's auxiliary information begins. (ISO/IEC 14496-12:2026 §8.7.9.)
    pub offsets: Vec<u64>,
}

impl SampleAuxInfoOffsetsBox {
    /// Parse a `saio` box from full box bytes (including 8-byte box header + FullBox).
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE,
            "saio header",
        )?;
        let (version, flags) = fullbox_version_flags(&bytes[FULLBOX_VERSION_OFFSET..]);
        Self::parse_body(
            &bytes[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..],
            version,
            flags,
        )
    }

    /// Parse a `saio` box from FullBox body bytes.
    pub fn parse_body(bytes: &[u8], version: u8, flags: u32) -> Result<Self> {
        let mut offset = 0usize;
        let (aux_info_type, aux_info_type_parameter) = if (flags & AUX_INFO_TYPE_FLAG) != 0 {
            need_in(bytes, AUX_INFO_LEN, "saio aux_info_type")?;
            let ty = Reader::at(bytes, 0).u32("ty")?;
            let param = Reader::at(bytes, core::mem::size_of::<u32>()).u32("param")?;
            offset = AUX_INFO_LEN;
            (Some(ty), Some(param))
        } else {
            (None, None)
        };
        need_in(bytes, offset + COUNT_FIELD_LEN, "saio entry_count")?;
        let entry_count = Reader::at(bytes, offset).u32("entry_count")? as usize;
        offset += COUNT_FIELD_LEN;
        let offset_sz = if version == 0 {
            core::mem::size_of::<u32>()
        } else {
            core::mem::size_of::<u64>()
        };
        // `entry_count` is an untrusted 32-bit field: on a 32-bit target
        // `entry_count * 8` wraps, which would defeat the length check below
        // and let `Vec::with_capacity` be asked for a hostile count.
        let offsets_needed = entry_count
            .checked_mul(offset_sz)
            .ok_or(Error::InvalidInput("saio entry_count overflows the body"))?;
        need_in(bytes, offset + offsets_needed, "saio offsets")?;
        let mut offsets = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            let o = if version == 0 {
                u64::from(Reader::at(bytes, offset + i * core::mem::size_of::<u32>()).u32("field")?)
            } else {
                Reader::at(bytes, offset + i * core::mem::size_of::<u64>()).u64("field")?
            };
            offsets.push(o);
        }
        Ok(Self {
            version,
            flags,
            aux_info_type,
            aux_info_type_parameter,
            offsets,
        })
    }
}

impl Serialize for SampleAuxInfoOffsetsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;
        if (self.flags & AUX_INFO_TYPE_FLAG) != 0 {
            n += AUX_INFO_LEN;
        }
        n += COUNT_FIELD_LEN;
        n += self.offsets.len()
            * if self.version == 0 {
                core::mem::size_of::<u32>()
            } else {
                core::mem::size_of::<u64>()
            };
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleAuxInfoOffsetsBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"saio",
            need,
            self.version,
            self.flags,
            false,
        )?;
        if (self.flags & AUX_INFO_TYPE_FLAG) != 0 {
            let ty = self.aux_info_type.unwrap_or(0);
            let param = self.aux_info_type_parameter.unwrap_or(0);
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&ty.to_be_bytes());
            c += core::mem::size_of::<u32>();
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&param.to_be_bytes());
            c += core::mem::size_of::<u32>();
        }
        let entry_count = broadcast_core::len::fit_u32(self.offsets.len(), "entry_count")?;
        buf[c..c + COUNT_FIELD_LEN].copy_from_slice(&entry_count.to_be_bytes());
        c += COUNT_FIELD_LEN;
        if self.version == 0 {
            for &off in &self.offsets {
                let off32 = broadcast_core::len::fit_bits(off, u32::BITS, "offset")? as u32;
                buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&off32.to_be_bytes());
                c += core::mem::size_of::<u32>();
            }
        } else {
            for &off in &self.offsets {
                buf[c..c + core::mem::size_of::<u64>()].copy_from_slice(&off.to_be_bytes());
                c += core::mem::size_of::<u64>();
            }
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
