use super::*;

// SampleToGroupBox — sbgp (ISO/IEC 14496-12:2026 §8.9.2)
// ---------------------------------------------------------------------------

/// Entry in the sbgp sample-to-group mapping table (§8.9.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SbgpEntry {
    /// Number of consecutive samples belonging to this group.
    pub sample_count: u32,
    /// Index into the sgpd table (1-based, or 0 = no group).
    pub group_description_index: u32,
}

/// Sample To Group Box (`sbgp`) — ISO/IEC 14496-12:2026 §8.9.2.2.
///
/// Wire layout (FullBox header omitted):
///
/// ```text
/// grouping_type            u(32)
/// [grouping_type_parameter u(32)] — version == 1 only
/// entry_count              u(32)
/// for each entry:
///   sample_count             u(32)
///   group_description_index  u(32)
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleToGroupBox {
    /// FullBox version: 0 = no `grouping_type_parameter`; 1 = has it.
    pub version: u8,
    /// FullBox flags `[23:0]`.
    pub flags: u32,
    /// Four-CC grouping type linking this box to its sgpd.
    pub grouping_type: u32,
    /// Optional sub-type parameter (version 1 only).
    pub grouping_type_parameter: Option<u32>,
    /// Mapping entries.
    pub entries: Vec<SbgpEntry>,
}

impl SampleToGroupBox {
    /// The registered sample-grouping type this box maps samples to.
    #[must_use]
    pub fn group_type(&self) -> crate::registered::SampleGroupType {
        crate::registered::SampleGroupType::from_code(self.grouping_type)
    }

    /// Parse the body of an `sbgp` box (after the 8-byte BoxHeader).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(
            body,
            FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>() + core::mem::size_of::<u32>(),
            "sbgp body",
        )?;
        let version = body[0];
        let flags = Reader::at(body, 0).u32("full box header")? & FULLBOX_FLAGS_MASK;
        let mut c = FULLBOX_EXTRA_SIZE;
        let grouping_type = Reader::at(body, c).u32("sample group field")?;
        c += core::mem::size_of::<u32>();
        let grouping_type_parameter = if version == 1 {
            need_in(
                body,
                c + core::mem::size_of::<u32>(),
                "sbgp grouping_type_parameter",
            )?;
            let v = Reader::at(body, c).u32("sample group field")?;
            c += core::mem::size_of::<u32>();
            Some(v)
        } else {
            None
        };
        need_in(body, c + core::mem::size_of::<u32>(), "sbgp entry_count")?;
        let entry_count = Reader::at(body, c).u32("sample group field")? as usize;
        c += core::mem::size_of::<u32>();
        // Each entry is a fixed 8 bytes (sample_count + group_description_index).
        let mut entries = Vec::with_capacity(bounded_entry_count(
            body.len().saturating_sub(c),
            U64_LEN,
            entry_count,
        ));
        for _ in 0..entry_count {
            need_in(body, c + U64_LEN, "sbgp entry")?;
            let sample_count = Reader::at(body, c).u32("sample group field")?;
            let group_description_index =
                Reader::at(body, c + core::mem::size_of::<u32>()).u32("sample group field")?;
            entries.push(SbgpEntry {
                sample_count,
                group_description_index,
            });
            c += U64_LEN;
        }
        Ok(Self {
            version,
            flags,
            grouping_type,
            grouping_type_parameter,
            entries,
        })
    }
}

impl<'a> Parse<'a> for SampleToGroupBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>(),
            "sbgp box",
        )?;
        let ty = Reader::at(bytes, BOX_TYPE_OFFSET).u32("box header")?;
        if ty != SBGP_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "box_type",
                ty as u64,
                "expected sbgp",
            )));
        }
        Self::parse_body(crate::box_types::parse_box(bytes)?.0.body)
    }
}

impl Serialize for SampleToGroupBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let gtp_size = if self.version == 1 {
            core::mem::size_of::<u32>()
        } else {
            0
        };
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + core::mem::size_of::<u32>()
                + gtp_size
                + core::mem::size_of::<u32>()
                + self.entries.len() * U64_LEN,
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleToGroupBox")?;
        let mut c = 0;
        c += crate::box_types::write_full_box_header(
            buf,
            b"sbgp",
            need,
            self.version,
            self.flags,
            false,
        )?;
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&self.grouping_type.to_be_bytes());
        c += core::mem::size_of::<u32>();
        if self.version == 1 {
            let gtp = self.grouping_type_parameter.unwrap_or(0);
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&gtp.to_be_bytes());
            c += core::mem::size_of::<u32>();
        }
        let entry_count = broadcast_core::len::fit_u32(self.entries.len(), "entry_count")?;
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&entry_count.to_be_bytes());
        c += core::mem::size_of::<u32>();
        for entry in &self.entries {
            buf[c..c + core::mem::size_of::<u32>()]
                .copy_from_slice(&entry.sample_count.to_be_bytes());
            buf[c + core::mem::size_of::<u32>()..c + U64_LEN]
                .copy_from_slice(&entry.group_description_index.to_be_bytes());
            c += U64_LEN;
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
