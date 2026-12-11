use super::*;

// SubSampleInformationBox — subs (ISO/IEC 14496-12:2026 §8.7.7)
// ---------------------------------------------------------------------------

/// A single sub-sample descriptor within a [`SubsEntry`].
///
/// `subsample_size` width depends on the `subs` box version:
/// version 0 → u16; version 1 → u32. Stored as u32 in both cases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubSampleDescriptor {
    /// Size in bytes (u16 on wire for v0, u32 for v1).
    pub subsample_size: u32,
    /// Degradation priority (higher = more important, §8.7.7.3).
    pub subsample_priority: u8,
    /// 0 = required; 1 = discardable (§8.7.7.3).
    pub discardable: u8,
    /// Codec-specific parameters (§8.7.7.3); 0 if not defined.
    pub codec_specific_parameters: u32,
}

impl SubSampleDescriptor {
    fn wire_len(version: u8) -> usize {
        let size_field = if version == 1 {
            core::mem::size_of::<u32>()
        } else {
            core::mem::size_of::<u16>()
        };
        size_field + core::mem::size_of::<u16>() + core::mem::size_of::<u32>()
    }
}

/// Per-sample entry in the subs table (§8.7.7.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubsEntry {
    /// Delta from the previous entry's sample number (or from 0 for the first
    /// entry), giving the sample number of this entry's first described sample.
    pub sample_delta: u32,
    /// Sub-sample descriptors for this sample (may be empty).
    pub subsamples: Vec<SubSampleDescriptor>,
}

impl SubsEntry {
    fn wire_len(&self, version: u8) -> usize {
        SUBS_ENTRY_HEADER_LEN + self.subsamples.len() * SubSampleDescriptor::wire_len(version)
    }
}

/// Sub-Sample Information Box (`subs`) — ISO/IEC 14496-12:2026 §8.7.7.2.
///
/// Wire layout (FullBox header omitted):
///
/// ```text
/// entry_count     u(32)
/// for each entry:
///   sample_delta    u(32)
///   subsample_count u(16)
///   for each subsample:
///     subsample_size      u(16) if version == 0, u(32) if version == 1
///     subsample_priority  u(8)
///     discardable         u(8)
///     codec_specific_parameters u(32)
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubSampleInformationBox {
    /// FullBox version: 0 = `subsample_size` is u16; 1 = u32.
    pub version: u8,
    /// FullBox flags `[23:0]`.
    pub flags: u32,
    /// Sample entries (each covering one sample with sub-sample structure).
    pub entries: Vec<SubsEntry>,
}

impl SubSampleInformationBox {
    /// Parse the body of a `subs` box (after the 8-byte BoxHeader).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(
            body,
            FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>(),
            "subs body",
        )?;
        let version = body[0];
        if version >= SUBS_VERSION_REFERENCE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "subs version",
                u64::from(version),
                "version 2 and later use SubSampleInformationBoxV2 (ISO/IEC 14496-12:2026 §8.7.7.2)",
            )));
        }
        let flags = Reader::at(body, 0).u32("full box header")? & FULLBOX_FLAGS_MASK;
        let mut c = FULLBOX_EXTRA_SIZE;
        let entry_count = Reader::at(body, c).u32("sample group field")? as usize;
        c += core::mem::size_of::<u32>();
        let ss_size_field = if version == 1 {
            core::mem::size_of::<u32>()
        } else {
            core::mem::size_of::<u16>()
        };
        // Each entry's fixed header (sample_delta + subsample_count) is 6
        // bytes; the variable-length subsample list is bounded separately
        // below, per entry.
        let mut entries = Vec::with_capacity(bounded_entry_count(
            body.len().saturating_sub(c),
            SUBS_ENTRY_HEADER_LEN,
            entry_count,
        ));
        for _ in 0..entry_count {
            if body.len() < c + SUBS_ENTRY_HEADER_LEN {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    c + SUBS_ENTRY_HEADER_LEN,
                    body.len(),
                    "subs entry header",
                )));
            }
            let sample_delta = Reader::at(body, c).u32("sample group field")?;
            c += core::mem::size_of::<u32>();
            let subsample_count = Reader::at(body, c).u16("sample group field")? as usize;
            c += core::mem::size_of::<u16>();
            let ss_wire = ss_size_field + core::mem::size_of::<u16>() + core::mem::size_of::<u32>();
            let mut subsamples = Vec::with_capacity(bounded_entry_count(
                body.len().saturating_sub(c),
                ss_wire,
                subsample_count,
            ));
            for _ in 0..subsample_count {
                need_in(body, c + ss_wire, "subs subsample")?;
                let subsample_size = if version == 1 {
                    let v = Reader::at(body, c).u32("sample group field")?;
                    c += core::mem::size_of::<u32>();
                    v
                } else {
                    let v = Reader::at(body, c).u16("sample group field")? as u32;
                    c += core::mem::size_of::<u16>();
                    v
                };
                let subsample_priority = body[c];
                let discardable = body[c + 1];
                c += core::mem::size_of::<u16>();
                let codec_specific_parameters = Reader::at(body, c).u32("sample group field")?;
                c += core::mem::size_of::<u32>();
                subsamples.push(SubSampleDescriptor {
                    subsample_size,
                    subsample_priority,
                    discardable,
                    codec_specific_parameters,
                });
            }
            entries.push(SubsEntry {
                sample_delta,
                subsamples,
            });
        }
        Ok(Self {
            version,
            flags,
            entries,
        })
    }
}

impl<'a> Parse<'a> for SubSampleInformationBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>(),
            "subs box",
        )?;
        let ty = Reader::at(bytes, BOX_TYPE_OFFSET).u32("box header")?;
        if ty != SUBS_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "box_type",
                ty as u64,
                "expected subs",
            )));
        }
        Self::parse_body(crate::box_types::parse_box(bytes)?.0.body)
    }
}

impl Serialize for SubSampleInformationBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let entries_size: usize = self.entries.iter().map(|e| e.wire_len(self.version)).sum();
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>() + entries_size,
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SubSampleInformationBox")?;
        let mut c = 0;
        c += crate::box_types::write_full_box_header(
            buf,
            b"subs",
            need,
            self.version,
            self.flags,
            false,
        )?;
        let entry_count = broadcast_core::len::fit_u32(self.entries.len(), "entry_count")?;
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&entry_count.to_be_bytes());
        c += core::mem::size_of::<u32>();
        for entry in &self.entries {
            buf[c..c + core::mem::size_of::<u32>()]
                .copy_from_slice(&entry.sample_delta.to_be_bytes());
            c += core::mem::size_of::<u32>();
            let subsample_count =
                broadcast_core::len::fit_u16(entry.subsamples.len(), "subsample_count")?;
            buf[c..c + core::mem::size_of::<u16>()].copy_from_slice(&subsample_count.to_be_bytes());
            c += core::mem::size_of::<u16>();
            for ss in &entry.subsamples {
                if self.version == 1 {
                    buf[c..c + core::mem::size_of::<u32>()]
                        .copy_from_slice(&ss.subsample_size.to_be_bytes());
                    c += core::mem::size_of::<u32>();
                } else {
                    let subsample_size =
                        broadcast_core::len::fit_u16(ss.subsample_size as usize, "subsample_size")?;
                    buf[c..c + core::mem::size_of::<u16>()]
                        .copy_from_slice(&subsample_size.to_be_bytes());
                    c += core::mem::size_of::<u16>();
                }
                buf[c] = ss.subsample_priority;
                buf[c + 1] = ss.discardable;
                c += core::mem::size_of::<u16>();
                buf[c..c + core::mem::size_of::<u32>()]
                    .copy_from_slice(&ss.codec_specific_parameters.to_be_bytes());
                c += core::mem::size_of::<u32>();
            }
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
