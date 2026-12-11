use super::*;

// subs version 2 and ssrt (ISO/IEC 14496-12:2026 §8.7.7.2, §8.7.10)
// ---------------------------------------------------------------------------

/// `codec_specific_parameters` of a version-2 sub-sample property set: 1 to 4
/// bytes (`csp_length_minus_1` + 1), big-endian in `value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CodecSpecificParameters {
    /// Wire length in bytes, 1..=4.
    pub len: u8,
    /// Value; must fit in `len` bytes.
    pub value: u32,
}

/// Explicit sub-sample properties of a `subs` version-2 sub-sample or an
/// `ssrt` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubsampleProperties {
    /// `discardable`.
    pub discardable: bool,
    /// `subsample_priority` when `has_subsample_priority` is set, else `None`
    /// (inferred 0).
    pub subsample_priority: Option<u8>,
    /// `codec_specific_parameters` when `is_csp_present` is set, else `None`
    /// (inferred 0).
    pub codec_specific_parameters: Option<CodecSpecificParameters>,
    /// The reserved bits closing the property byte: two in a version-2 `subs`
    /// (§8.7.7.3), three in an `ssrt` entry (§8.7.10). Carried verbatim.
    pub reserved: u8,
}

impl SubsampleProperties {
    fn wire_len_after_flags(&self) -> usize {
        usize::from(self.subsample_priority.is_some())
            + self
                .codec_specific_parameters
                .map_or(0, |c| usize::from(c.len))
    }

    fn flags_byte(&self, layout: PropertyLayout) -> Result<u8> {
        let (disc, prio, csp, shift) = match layout {
            PropertyLayout::Subs => (
                PROP_DISCARDABLE_BIT,
                PROP_HAS_PRIORITY_BIT,
                PROP_HAS_CSP_BIT,
                PROP_CSP_LEN_SHIFT,
            ),
            PropertyLayout::Ssrt => (
                SSRT_PROP_DISCARDABLE_BIT,
                SSRT_PROP_HAS_PRIORITY_BIT,
                SSRT_PROP_HAS_CSP_BIT,
                SSRT_PROP_CSP_LEN_SHIFT,
            ),
        };
        let mut b = 0u8;
        if self.discardable {
            b |= disc;
        }
        if self.subsample_priority.is_some() {
            b |= prio;
        }
        if let Some(c) = self.codec_specific_parameters {
            if c.len == 0 || usize::from(c.len) > MAX_CSP_LEN {
                return Err(Error::InvalidInput(
                    "codec_specific_parameters length must be 1..=4 bytes (ISO/IEC 14496-12:2026 §8.7.7.2)",
                ));
            }
            b |= csp | ((c.len - 1) << shift);
        }
        let reserved = match layout {
            PropertyLayout::Subs => PROP_RESERVED_MASK,
            PropertyLayout::Ssrt => SSRT_PROP_RESERVED_MASK,
        };
        b |= self.reserved & reserved;
        Ok(b)
    }

    fn write_after_flags(&self, buf: &mut [u8]) -> Result<usize> {
        let mut c = 0;
        if let Some(p) = self.subsample_priority {
            buf[c] = p;
            c += 1;
        }
        if let Some(csp) = self.codec_specific_parameters {
            let n = usize::from(csp.len);
            broadcast_core::len::fit_bits(
                u64::from(csp.value),
                u8::BITS * n as u32,
                "codec_specific_parameters",
            )?;
            buf[c..c + n].copy_from_slice(&csp.value.to_be_bytes()[MAX_CSP_LEN - n..]);
            c += n;
        }
        Ok(c)
    }

    fn parse(body: &[u8], c: &mut usize, flags: u8, layout: PropertyLayout) -> Result<Self> {
        let (disc, prio, csp, shift) = match layout {
            PropertyLayout::Subs => (
                PROP_DISCARDABLE_BIT,
                PROP_HAS_PRIORITY_BIT,
                PROP_HAS_CSP_BIT,
                PROP_CSP_LEN_SHIFT,
            ),
            PropertyLayout::Ssrt => (
                SSRT_PROP_DISCARDABLE_BIT,
                SSRT_PROP_HAS_PRIORITY_BIT,
                SSRT_PROP_HAS_CSP_BIT,
                SSRT_PROP_CSP_LEN_SHIFT,
            ),
        };
        let subsample_priority = if flags & prio != 0 {
            need_in(body, *c + 1, "subsample_priority")?;
            let p = body[*c];
            *c += 1;
            Some(p)
        } else {
            None
        };
        let codec_specific_parameters = if flags & csp != 0 {
            let n = usize::from((flags >> shift) & PROP_CSP_LEN_MASK) + 1;
            need_in(body, *c + n, "codec_specific_parameters")?;
            let mut v = [0u8; MAX_CSP_LEN];
            v[MAX_CSP_LEN - n..].copy_from_slice(&body[*c..*c + n]);
            *c += n;
            Some(CodecSpecificParameters {
                len: n as u8,
                value: u32::from_be_bytes(v),
            })
        } else {
            None
        };
        let reserved = match layout {
            PropertyLayout::Subs => PROP_RESERVED_MASK,
            PropertyLayout::Ssrt => SSRT_PROP_RESERVED_MASK,
        };
        Ok(Self {
            discardable: flags & disc != 0,
            subsample_priority,
            codec_specific_parameters,
            reserved: flags & reserved,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) enum PropertyLayout {
    Subs,
    Ssrt,
}

/// How one version-2 sub-sample gets its properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SubsV2Source {
    /// `has_reference` = 1: the properties are entry `reference_idx` (0-based)
    /// of the matching [`SubSampleReferenceTableBox`].
    Reference {
        /// 0-based index into the `ssrt` entries.
        reference_idx: u16,
    },
    /// `has_reference` = 0: the properties are carried here.
    Explicit(SubsampleProperties),
}

/// One sub-sample of a version-2 `subs` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubsV2Subsample {
    /// `subsample_size` in bytes.
    pub subsample_size: u32,
    /// Where the properties come from.
    pub source: SubsV2Source,
}

/// Per-sample entry of a version-2 `subs`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubsV2Entry {
    /// Sample-number delta, as in version 0/1.
    pub sample_delta: u32,
    /// Sub-samples of this sample.
    pub subsamples: Vec<SubsV2Subsample>,
}

/// Sub-Sample Information Box (`subs`) version 2 — ISO/IEC 14496-12:2026
/// §8.7.7.2 (private/specs-verified/mpeg/isobmff/edit-and-sampletable.md).
///
/// Versions 0 and 1 stay in [`SubSampleInformationBox`], which rejects
/// version 2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubSampleInformationBoxV2 {
    /// FullBox flags `[23:0]`; pairs with the `ssrt` of equal flags.
    pub flags: u32,
    /// `is_size_16_bits`: `subsample_size` is 16 bits when set, else 32.
    pub is_size_16_bits: bool,
    /// `is_short_ref`: `reference_idx` is 7 bits when set, else 15.
    pub is_short_ref: bool,
    /// The six reserved bits after `is_short_ref` (§8.7.7.3).
    pub reserved: u8,
    /// Entries.
    pub entries: Vec<SubsV2Entry>,
}

impl SubSampleInformationBoxV2 {
    fn size_len(&self) -> usize {
        if self.is_size_16_bits {
            core::mem::size_of::<u16>()
        } else {
            core::mem::size_of::<u32>()
        }
    }

    fn ref_len(&self) -> usize {
        if self.is_short_ref {
            1
        } else {
            core::mem::size_of::<u16>()
        }
    }

    fn subsample_len(&self, s: &SubsV2Subsample) -> usize {
        self.size_len()
            + match s.source {
                SubsV2Source::Reference { .. } => self.ref_len(),
                SubsV2Source::Explicit(p) => 1 + p.wire_len_after_flags(),
            }
    }

    /// Parse the body of a `subs` box (after the 8-byte BoxHeader).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(
            body,
            FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>() + 1,
            "subs v2 body",
        )?;
        if body[0] != SUBS_VERSION_REFERENCE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "subs version",
                u64::from(body[0]),
                "expected version 2",
            )));
        }
        let flags = Reader::at(body, 0).u32("full box header")? & FULLBOX_FLAGS_MASK;
        let mut c = FULLBOX_EXTRA_SIZE;
        let entry_count = Reader::at(body, c).u32("sample group field")? as usize;
        c += core::mem::size_of::<u32>();
        let config = body[c];
        let is_size_16_bits = config & SUBS_SIZE16_BIT != 0;
        let is_short_ref = config & SUBS_SHORT_REF_BIT != 0;
        let reserved = config & SUBS_CFG_RESERVED_MASK;
        c += 1;
        let mut out = Self {
            flags,
            is_size_16_bits,
            is_short_ref,
            reserved,
            entries: Vec::new(),
        };
        let size_len = out.size_len();
        let min_subsample = size_len + 1;
        out.entries = Vec::with_capacity(bounded_entry_count(
            body.len().saturating_sub(c),
            SUBS_ENTRY_HEADER_LEN,
            entry_count,
        ));
        for _ in 0..entry_count {
            need_in(body, c + SUBS_V2_ENTRY_HEADER_LEN, "subs v2 entry header")?;
            let sample_delta = Reader::at(body, c).u32("sample group field")?;
            let count = usize::from(
                Reader::at(body, c + core::mem::size_of::<u32>()).u16("sample group field")?,
            );
            c += SUBS_ENTRY_HEADER_LEN;
            let mut subsamples = Vec::with_capacity(bounded_entry_count(
                body.len().saturating_sub(c),
                min_subsample,
                count,
            ));
            for _ in 0..count {
                need_in(body, c + min_subsample, "subs v2 subsample")?;
                let subsample_size = if is_size_16_bits {
                    u32::from(Reader::at(body, c).u16("sample group field")?)
                } else {
                    Reader::at(body, c).u32("sample group field")?
                };
                c += size_len;
                let first = body[c];
                let source = if first & HAS_REFERENCE_BIT != 0 {
                    let reference_idx = if is_short_ref {
                        c += 1;
                        u16::from(first & !HAS_REFERENCE_BIT)
                    } else {
                        need_in(
                            body,
                            c + core::mem::size_of::<u16>(),
                            "subs v2 reference_idx",
                        )?;
                        let v = u16::from_be_bytes([first & !HAS_REFERENCE_BIT, body[c + 1]]);
                        c += core::mem::size_of::<u16>();
                        v
                    };
                    SubsV2Source::Reference { reference_idx }
                } else {
                    c += 1;
                    SubsV2Source::Explicit(SubsampleProperties::parse(
                        body,
                        &mut c,
                        first,
                        PropertyLayout::Subs,
                    )?)
                };
                subsamples.push(SubsV2Subsample {
                    subsample_size,
                    source,
                });
            }
            out.entries.push(SubsV2Entry {
                sample_delta,
                subsamples,
            });
        }
        Ok(out)
    }
}

impl<'a> Parse<'a> for SubSampleInformationBoxV2 {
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

impl Serialize for SubSampleInformationBoxV2 {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let entries: usize = self
            .entries
            .iter()
            .map(|e| {
                SUBS_V2_ENTRY_HEADER_LEN
                    + e.subsamples
                        .iter()
                        .map(|s| self.subsample_len(s))
                        .sum::<usize>()
            })
            .sum();
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>() + 1 + entries,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SubSampleInformationBoxV2")?;
        let mut c = crate::box_types::write_full_box_header(
            buf,
            b"subs",
            need,
            SUBS_VERSION_REFERENCE,
            self.flags,
            false,
        )?;
        let entry_count = broadcast_core::len::fit_u32(self.entries.len(), "entry_count")?;
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&entry_count.to_be_bytes());
        c += core::mem::size_of::<u32>();
        let mut cfg = fit_mask(self.reserved, SUBS_CFG_RESERVED_MASK, "reserved")?;
        if self.is_size_16_bits {
            cfg |= SUBS_SIZE16_BIT;
        }
        if self.is_short_ref {
            cfg |= SUBS_SHORT_REF_BIT;
        }
        buf[c] = cfg;
        c += 1;
        let ref_bits = if self.is_short_ref {
            SHORT_REF_BITS
        } else {
            LONG_REF_BITS
        };
        for e in &self.entries {
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&e.sample_delta.to_be_bytes());
            let count = broadcast_core::len::fit_u16(e.subsamples.len(), "subsample_count")?;
            buf[c + core::mem::size_of::<u32>()..c + SUBS_ENTRY_HEADER_LEN]
                .copy_from_slice(&count.to_be_bytes());
            c += SUBS_ENTRY_HEADER_LEN;
            for s in &e.subsamples {
                if self.is_size_16_bits {
                    let v =
                        broadcast_core::len::fit_u16(s.subsample_size as usize, "subsample_size")?;
                    buf[c..c + core::mem::size_of::<u16>()].copy_from_slice(&v.to_be_bytes());
                } else {
                    buf[c..c + core::mem::size_of::<u32>()]
                        .copy_from_slice(&s.subsample_size.to_be_bytes());
                }
                c += self.size_len();
                match s.source {
                    SubsV2Source::Reference { reference_idx } => {
                        let idx = broadcast_core::len::fit_bits(
                            u64::from(reference_idx),
                            ref_bits,
                            "reference_idx",
                        )? as u16;
                        if self.is_short_ref {
                            buf[c] = HAS_REFERENCE_BIT | idx as u8;
                        } else {
                            let w = u16::from(HAS_REFERENCE_BIT) << u8::BITS | idx;
                            buf[c..c + core::mem::size_of::<u16>()]
                                .copy_from_slice(&w.to_be_bytes());
                        }
                        c += self.ref_len();
                    }
                    SubsV2Source::Explicit(p) => {
                        buf[c] = p.flags_byte(PropertyLayout::Subs)?;
                        c += 1;
                        c += p.write_after_flags(&mut buf[c..])?;
                    }
                }
            }
        }
        Ok(c)
    }
}

/// Sub-sample Reference Table Box (`ssrt`) — ISO/IEC 14496-12:2026 §8.7.10
/// (private/specs-verified/mpeg/isobmff/edit-and-sampletable.md). Referenced
/// by a version-2 [`SubSampleInformationBoxV2`] with equal `flags`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubSampleReferenceTableBox {
    /// FullBox version.
    pub version: u8,
    /// FullBox flags `[23:0]`.
    pub flags: u32,
    /// `is_short_ref`: `entry_count` is 7 bits when set, else 15.
    pub is_short_ref: bool,
    /// Referenced property sets.
    pub entries: Vec<SubsampleProperties>,
}

impl<'a> Parse<'a> for SubSampleReferenceTableBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + 1,
            "ssrt box",
        )?;
        let ty = Reader::at(bytes, BOX_TYPE_OFFSET).u32("box header")?;
        if ty != SSRT_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "box_type",
                ty as u64,
                "expected ssrt",
            )));
        }
        let body = crate::box_types::parse_box(bytes)?.0.body;
        need_in(body, FULLBOX_EXTRA_SIZE + 1, "ssrt body")?;
        let version = body[0];
        let flags = Reader::at(body, 0).u32("full box header")? & FULLBOX_FLAGS_MASK;
        let mut c = FULLBOX_EXTRA_SIZE;
        let is_short_ref = body[c] & HAS_REFERENCE_BIT != 0;
        let entry_count = if is_short_ref {
            let v = usize::from(body[c] & !HAS_REFERENCE_BIT);
            c += 1;
            v
        } else {
            need_in(body, c + core::mem::size_of::<u16>(), "ssrt entry_count")?;
            let v = usize::from(u16::from_be_bytes([
                body[c] & !HAS_REFERENCE_BIT,
                body[c + 1],
            ]));
            c += core::mem::size_of::<u16>();
            v
        };
        let mut entries = Vec::with_capacity(bounded_entry_count(
            body.len().saturating_sub(c),
            1,
            entry_count,
        ));
        for _ in 0..entry_count {
            need_in(body, c + 1, "ssrt entry")?;
            let first = body[c];
            c += 1;
            entries.push(SubsampleProperties::parse(
                body,
                &mut c,
                first,
                PropertyLayout::Ssrt,
            )?);
        }
        Ok(Self {
            version,
            flags,
            is_short_ref,
            entries,
        })
    }
}

impl Serialize for SubSampleReferenceTableBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let count = if self.is_short_ref {
            1
        } else {
            core::mem::size_of::<u16>()
        };
        let entries: usize = self
            .entries
            .iter()
            .map(|p| 1 + p.wire_len_after_flags())
            .sum();
        crate::box_types::box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + count + entries)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SubSampleReferenceTableBox")?;
        let mut c = crate::box_types::write_full_box_header(
            buf,
            b"ssrt",
            need,
            self.version,
            self.flags,
            false,
        )?;
        let bits = if self.is_short_ref {
            SHORT_REF_BITS
        } else {
            LONG_REF_BITS
        };
        let count =
            broadcast_core::len::fit_bits(self.entries.len() as u64, bits, "entry_count")? as u16;
        if self.is_short_ref {
            buf[c] = HAS_REFERENCE_BIT | count as u8;
            c += 1;
        } else {
            buf[c..c + core::mem::size_of::<u16>()].copy_from_slice(&count.to_be_bytes());
            c += core::mem::size_of::<u16>();
        }
        for p in &self.entries {
            buf[c] = p.flags_byte(PropertyLayout::Ssrt)?;
            c += 1;
            c += p.write_after_flags(&mut buf[c..])?;
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
