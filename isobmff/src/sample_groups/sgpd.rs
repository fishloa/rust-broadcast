use super::*;

// SampleGroupDescriptionBox — sgpd (ISO/IEC 14496-12:2026 §8.9.3)
// ---------------------------------------------------------------------------

/// A parsed entry in the sgpd sample group description table.
///
/// Only `'roll'` (§10.1 RollRecoveryEntry) is fully typed; all other grouping
/// types carry their body as raw bytes in [`SgpdEntry::Unknown`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SgpdEntry {
    /// RollRecoveryEntry for grouping type `'roll'` (§10.1).
    ///
    /// `roll_distance` is the number of samples that must be decoded before the
    /// stream is usable (negative = pre-roll, positive = post-roll).
    Roll {
        /// Roll distance in samples. Negative = pre-roll.
        roll_distance: i16,
    },
    /// AudioPreRollEntry for grouping type `'prol'` (§10.1): samples that are
    /// independently decodable, whose decoder output is correct only after
    /// decoding the stated number of samples.
    Prol {
        /// Roll distance in samples, positive for the pre-roll count.
        roll_distance: i16,
    },
    /// VisualEquivalenceEntry for grouping type `'eqiv'` (23008-12 6.8.1.2).
    Eqiv {
        /// `time_offset`, in the timescale `timescale_multiplier` states.
        time_offset: i16,
        /// `timescale_multiplier`, an 8.8 fixed-point value.
        timescale_multiplier: u16,
    },
    /// AutoExposureBracketingEntry for `'aebr'` (6.8.6.2.2).
    Aebr {
        /// `exposure_step`.
        exposure_step: i8,
        /// `exposure_numerator`.
        exposure_numerator: i8,
    },
    /// WhiteBalanceBracketingEntry for `'wbbr'` (6.8.6.3.2).
    Wbbr {
        /// `blue_amber`, in Kelvin.
        blue_amber: u16,
        /// `green_magenta`, in 1/100 Duv.
        green_magenta: i8,
    },
    /// FocusBracketingEntry for `'fobr'` (6.8.6.4.2).
    Fobr {
        /// `focus_distance_numerator`.
        focus_distance_numerator: u16,
        /// `focus_distance_denominator`.
        focus_distance_denominator: u16,
    },
    /// FlashExposureBracketingEntry for `'afbr'` (6.8.6.5.2).
    Afbr {
        /// `flash_exposure_numerator`.
        flash_exposure_numerator: i8,
        /// `flash_exposure_denominator`.
        flash_exposure_denominator: i8,
    },
    /// DepthOfFieldBracketingEntry for `'dobr'` (6.8.6.6.2).
    Dobr {
        /// `f_stop_numerator`.
        f_stop_numerator: i8,
        /// `f_stop_denominator`.
        f_stop_denominator: i8,
    },
    /// PanoramaEntry for `'pano'` (6.8.8.2).
    Pano {
        /// `frame_number`.
        frame_number: u16,
    },
    /// DirectReferenceSamplesList for `'refs'` (7.4.1).
    Refs(crate::image_sequence::DirectReferenceSamplesList),
    /// Region-to-annotation mapping for `'regm'` (11.4.3.1).
    Regm(crate::region::RegionAnnotationMap),
    /// UserDescriptionSampleGroupEntry for `'udes'` (11.4.3.2).
    Udes(crate::region::UserDescriptionSampleGroupEntry),
    /// TileRegionGroupEntry for `'trif'` (ISO/IEC 14496-15:2017 10.3.2).
    Trif(crate::nalu_config_ext::TileRegionGroupEntry),
    /// OperatingPointsInformation for `'oinf'` (ISO/IEC 14496-15:2017 9.6.2).
    Oinf(crate::operating_points::OperatingPointsRecord),
    /// Raw bytes for any grouping type not specifically handled.
    Unknown(Vec<u8>),
}

/// A `roll` sample-group description: `roll_distance` (`signed int(16)`),
/// ISO/IEC 14496-12:2026 §10.1.2.
pub(super) const ROLL_ENTRY_LEN: usize = 2;
/// An `prol` sample-group description: the same signed 16-bit distance.
pub(super) const PROL_ENTRY_LEN: usize = 2;

impl SgpdEntry {
    /// The samples a decoder must decode before its output is correct, when
    /// this entry states a pre-roll (§10.1.3): a negative `roll` distance or a
    /// positive `prol` distance. A positive `roll` distance is post-roll
    /// (gradual refresh), not a pre-roll requirement, and yields `None`.
    #[must_use]
    pub fn pre_roll_samples(&self) -> Option<u32> {
        match self {
            Self::Roll { roll_distance } if *roll_distance < 0 => {
                u32::try_from(-i32::from(*roll_distance)).ok()
            }
            Self::Prol { roll_distance } if *roll_distance > 0 => {
                u32::try_from(*roll_distance).ok()
            }
            _ => None,
        }
    }

    /// Serialized size of this entry on the wire (body bytes only, no length prefix).
    pub fn wire_len(&self) -> usize {
        match self {
            Self::Roll { .. } => ROLL_ENTRY_LEN,
            Self::Prol { .. } => PROL_ENTRY_LEN,
            Self::Eqiv { .. } => EQIV_ENTRY_LEN,
            Self::Aebr { .. } => AEBR_ENTRY_LEN,
            Self::Wbbr { .. } => WBBR_ENTRY_LEN,
            Self::Fobr { .. } => FOBR_ENTRY_LEN,
            Self::Afbr { .. } => AFBR_ENTRY_LEN,
            Self::Dobr { .. } => DOBR_ENTRY_LEN,
            Self::Pano { .. } => PANO_ENTRY_LEN,
            Self::Refs(value) => value.serialized_len(),
            Self::Regm(value) => value.body_len(),
            Self::Udes(value) => value.body_len(),
            Self::Trif(value) => value.body_len(),
            Self::Oinf(value) => value.serialized_len(),
            Self::Unknown(v) => v.len(),
        }
    }

    /// Write this entry's body (no length prefix) into `buf`, returning the
    /// bytes written.
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.wire_len();
        need_out(buf, need, "SgpdEntry")?;
        match self {
            Self::Roll { roll_distance } => {
                buf[..ROLL_ENTRY_LEN].copy_from_slice(&roll_distance.to_be_bytes());
            }
            Self::Prol { roll_distance } => {
                buf[..PROL_ENTRY_LEN].copy_from_slice(&roll_distance.to_be_bytes());
            }
            Self::Eqiv {
                time_offset,
                timescale_multiplier,
            } => {
                buf[..core::mem::size_of::<u16>()].copy_from_slice(&time_offset.to_be_bytes());
                buf[core::mem::size_of::<u16>()..EQIV_ENTRY_LEN]
                    .copy_from_slice(&timescale_multiplier.to_be_bytes());
            }
            Self::Aebr {
                exposure_step,
                exposure_numerator,
            } => {
                buf[0] = *exposure_step as u8;
                buf[1] = *exposure_numerator as u8;
            }
            Self::Wbbr {
                blue_amber,
                green_magenta,
            } => {
                buf[..core::mem::size_of::<u16>()].copy_from_slice(&blue_amber.to_be_bytes());
                buf[core::mem::size_of::<u16>()] = *green_magenta as u8;
            }
            Self::Fobr {
                focus_distance_numerator,
                focus_distance_denominator,
            } => {
                buf[..core::mem::size_of::<u16>()]
                    .copy_from_slice(&focus_distance_numerator.to_be_bytes());
                buf[core::mem::size_of::<u16>()..FOBR_ENTRY_LEN]
                    .copy_from_slice(&focus_distance_denominator.to_be_bytes());
            }
            Self::Afbr {
                flash_exposure_numerator,
                flash_exposure_denominator,
            } => {
                buf[0] = *flash_exposure_numerator as u8;
                buf[1] = *flash_exposure_denominator as u8;
            }
            Self::Dobr {
                f_stop_numerator,
                f_stop_denominator,
            } => {
                buf[0] = *f_stop_numerator as u8;
                buf[1] = *f_stop_denominator as u8;
            }
            Self::Pano { frame_number } => {
                buf[..PANO_ENTRY_LEN].copy_from_slice(&frame_number.to_be_bytes());
            }
            Self::Refs(value) => {
                value.serialize_into(buf)?;
            }
            Self::Regm(value) => {
                let bytes = value.to_bytes()?;
                buf[..bytes.len()].copy_from_slice(&bytes);
            }
            Self::Udes(value) => {
                let bytes = value.to_bytes()?;
                buf[..bytes.len()].copy_from_slice(&bytes);
            }
            Self::Trif(value) => {
                value.serialize_into(buf)?;
            }
            Self::Oinf(value) => {
                value.serialize_into(buf)?;
            }
            Self::Unknown(v) => buf[..v.len()].copy_from_slice(v),
        }
        Ok(need)
    }
}

/// The typed form of one sample group entry body, when this module models the
/// grouping type and the body is exactly the length (or, for a variable-length
/// entry, the layout) it states.
#[cfg(test)]
mod typed_entry_tests {
    use super::*;

    #[test]
    fn u16_at_reads_big_endian_or_reports_a_short_body() {
        assert_eq!(u16_at(&[0x12, 0x34], 0), Some(0x1234));
        assert_eq!(u16_at(&[0, 0x12, 0x34], 1), Some(0x1234));
        assert_eq!(u16_at(&[0x12], 0), None);
    }

    #[test]
    fn typed_entry_reads_fixed_layouts_at_their_declared_widths() {
        assert_eq!(
            typed_entry(GROUPING_TYPE_ROLL, &[0xFF, 0xFE]),
            Some(SgpdEntry::Roll { roll_distance: -2 })
        );
        assert_eq!(
            typed_entry(GROUPING_TYPE_EQIV, &[0xFF, 0xFF, 0x01, 0x00]),
            Some(SgpdEntry::Eqiv {
                time_offset: -1,
                timescale_multiplier: 256,
            })
        );
        assert_eq!(
            typed_entry(GROUPING_TYPE_AEBR, &[0x01, 0x02]),
            Some(SgpdEntry::Aebr {
                exposure_step: 1,
                exposure_numerator: 2,
            })
        );
        assert_eq!(typed_entry(GROUPING_TYPE_ROLL, &[0]), None);
    }
}

/// Read a big-endian `u16` at `offset`, or `None` when the body is too short.
pub(super) fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        *bytes.get(offset..offset + U16_LEN)?.first_chunk()?,
    ))
}

pub(super) fn typed_entry(grouping_type: u32, bytes: &[u8]) -> Option<SgpdEntry> {
    match grouping_type {
        GROUPING_TYPE_ROLL if bytes.len() == ROLL_ENTRY_LEN => Some(SgpdEntry::Roll {
            roll_distance: i16::from_be_bytes(*bytes.first_chunk()?),
        }),
        GROUPING_TYPE_PROL if bytes.len() == PROL_ENTRY_LEN => Some(SgpdEntry::Prol {
            roll_distance: i16::from_be_bytes(*bytes.first_chunk()?),
        }),
        GROUPING_TYPE_EQIV if bytes.len() == EQIV_ENTRY_LEN => Some(SgpdEntry::Eqiv {
            time_offset: i16::from_be_bytes(*bytes.first_chunk()?),
            timescale_multiplier: u16_at(bytes, SECOND_U16_OFFSET)?,
        }),
        GROUPING_TYPE_AEBR if bytes.len() == AEBR_ENTRY_LEN => Some(SgpdEntry::Aebr {
            exposure_step: bytes[0] as i8,
            exposure_numerator: bytes[1] as i8,
        }),
        GROUPING_TYPE_WBBR if bytes.len() == WBBR_ENTRY_LEN => Some(SgpdEntry::Wbbr {
            blue_amber: u16_at(bytes, 0)?,
            green_magenta: bytes[SECOND_U16_OFFSET] as i8,
        }),
        GROUPING_TYPE_FOBR if bytes.len() == FOBR_ENTRY_LEN => Some(SgpdEntry::Fobr {
            focus_distance_numerator: u16_at(bytes, 0)?,
            focus_distance_denominator: u16_at(bytes, SECOND_U16_OFFSET)?,
        }),
        GROUPING_TYPE_AFBR if bytes.len() == AFBR_ENTRY_LEN => Some(SgpdEntry::Afbr {
            flash_exposure_numerator: bytes[0] as i8,
            flash_exposure_denominator: bytes[1] as i8,
        }),
        GROUPING_TYPE_DOBR if bytes.len() == DOBR_ENTRY_LEN => Some(SgpdEntry::Dobr {
            f_stop_numerator: bytes[0] as i8,
            f_stop_denominator: bytes[1] as i8,
        }),
        GROUPING_TYPE_PANO if bytes.len() == PANO_ENTRY_LEN => Some(SgpdEntry::Pano {
            frame_number: u16_at(bytes, 0)?,
        }),
        GROUPING_TYPE_REFS => crate::image_sequence::DirectReferenceSamplesList::parse(bytes)
            .ok()
            .map(SgpdEntry::Refs),
        GROUPING_TYPE_REGM => crate::region::RegionAnnotationMap::parse(bytes)
            .ok()
            .map(SgpdEntry::Regm),
        GROUPING_TYPE_UDES => crate::region::UserDescriptionSampleGroupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Udes),
        GROUPING_TYPE_OINF => crate::operating_points::OperatingPointsRecord::parse(bytes)
            .ok()
            .map(SgpdEntry::Oinf),
        GROUPING_TYPE_TRIF => crate::nalu_config_ext::TileRegionGroupEntry::parse(bytes)
            .ok()
            .map(SgpdEntry::Trif),
        _ => None,
    }
}

/// Sample Group Description Box (`sgpd`) — ISO/IEC 14496-12:2026 §8.9.3.2.
///
/// Versions 0 to 3 parse and serialize at their own version.
///
/// Wire layout (FullBox header omitted):
///
/// ```text
/// grouping_type          u(32)
/// default_length         u(32)  — version >= 1
/// default_group_description_index u(32) — version >= 2
/// entry_count            u(32)
/// for each entry:
///   [description_length  u(32)] — only if version >= 1 && default_length == 0
///   SampleGroupEntry (grouping_type)
/// ```
///
/// When `version >= 1` and `default_length != 0`, every entry has the same
/// length (`default_length` bytes). When `default_length == 0`, each entry is
/// preceded by a 4-byte `description_length`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleGroupDescriptionBox {
    /// FullBox version.
    pub version: u8,
    /// FullBox flags `[23:0]`.
    pub flags: u32,
    /// Four-CC grouping type (e.g. `GROUPING_TYPE_ROLL`).
    pub grouping_type: u32,
    /// `default_length` (version >= 1). Zero means every entry carries its own
    /// 4-byte `description_length` prefix; a non-zero value is the shared
    /// length of every entry. Written back as the file stated it.
    pub default_length: u32,
    /// `default_group_description_index` (version >= 2, §8.9.3.2; the 2015
    /// edition called it `default_sample_description_index`): `None` for
    /// version < 2, where it is not coded.
    pub default_group_description_index: Option<u32>,
    /// Parsed entries.
    pub entries: Vec<SgpdEntry>,
}

impl SampleGroupDescriptionBox {
    /// The registered sample-grouping type this box describes.
    #[must_use]
    pub fn group_type(&self) -> crate::registered::SampleGroupType {
        crate::registered::SampleGroupType::from_code(self.grouping_type)
    }

    /// Version 3: an essential sample group description (§8.9.3.1). A reader
    /// that does not recognise `grouping_type` must not process the track.
    pub fn is_essential(&self) -> bool {
        self.version >= SGPD_VERSION_ESSENTIAL
    }

    /// Parse the body of an `sgpd` box (after the 8-byte BoxHeader).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(
            body,
            FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>() + core::mem::size_of::<u32>(),
            "sgpd body",
        )?;
        let version = body[0];
        let flags = Reader::at(body, 0).u32("full box header")? & FULLBOX_FLAGS_MASK;
        let mut c = FULLBOX_EXTRA_SIZE;
        let grouping_type = Reader::at(body, c).u32("sample group field")?;
        c += core::mem::size_of::<u32>();
        let mut default_group_description_index = None;

        let default_length = if version >= SGPD_VERSION_DEFAULT_LENGTH {
            need_in(body, c + core::mem::size_of::<u32>(), "sgpd default_length")?;
            let dl = Reader::at(body, c).u32("sample group field")?;
            c += core::mem::size_of::<u32>();
            dl
        } else {
            0
        };
        if version >= SGPD_VERSION_GROUP_INDEX {
            need_in(
                body,
                c + core::mem::size_of::<u32>(),
                "sgpd default_group_description_index",
            )?;
            let idx = Reader::at(body, c).u32("sample group field")?;
            c += core::mem::size_of::<u32>();
            default_group_description_index = Some(idx);
        }

        need_in(body, c + core::mem::size_of::<u32>(), "sgpd entry_count")?;
        let entry_count = Reader::at(body, c).u32("sample group field")? as usize;
        c += core::mem::size_of::<u32>();

        // Minimum bytes each entry can possibly consume, for bounding the
        // up-front allocation against a hostile `entry_count` (#988): a v1
        // per-entry `description_length` prefix (4 bytes) when
        // `default_length` is 0, else `default_length` itself; 2 bytes for a
        // v0 'roll' entry; 1 byte as a floor for the "consume the rest as one
        // blob" v0 fallback.
        let sgpd_min_entry_len: usize = if version >= SGPD_VERSION_DEFAULT_LENGTH {
            if default_length == 0 {
                SGPD_ENTRY_PREFIX_LEN
            } else {
                default_length as usize
            }
        } else if grouping_type == GROUPING_TYPE_ROLL || grouping_type == GROUPING_TYPE_PROL {
            ROLL_ENTRY_LEN
        } else {
            1
        };
        // Bound `entry_count` by the bytes actually present: every entry
        // consumes at least `sgpd_min_entry_len`, so a count whose minimum
        // footprint exceeds the body is wire-hostile, not something to
        // iterate over (r05-C10 — `bounded_entry_count` below only capped
        // the initial *capacity*, while the loop still ran `entry_count`
        // times pushing empty entries).
        let entry_min_footprint = entry_count.saturating_mul(sgpd_min_entry_len);
        if entry_min_footprint > body.len() - c {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                c.saturating_add(entry_min_footprint),
                body.len(),
                "sgpd entries",
            )));
        }
        let mut entries = Vec::with_capacity(bounded_entry_count(
            body.len().saturating_sub(c),
            sgpd_min_entry_len,
            entry_count,
        ));
        for _ in 0..entry_count {
            let entry_len: usize = if version >= SGPD_VERSION_DEFAULT_LENGTH && default_length == 0
            {
                need_in(body, c + SGPD_ENTRY_PREFIX_LEN, "sgpd description_length")?;
                let dl = Reader::at(body, c).u32("sample group field")? as usize;
                c += SGPD_ENTRY_PREFIX_LEN;
                dl
            } else if version >= SGPD_VERSION_DEFAULT_LENGTH {
                default_length as usize
            } else {
                // version 0: entry size is implied by the grouping_type; we
                // parse until we hit the known size for 'roll'/'prol' (2 bytes), else
                // we consume remaining bytes as one blob (rare / deprecated).
                if grouping_type == GROUPING_TYPE_ROLL || grouping_type == GROUPING_TYPE_PROL {
                    ROLL_ENTRY_LEN
                } else {
                    // unknown v0: consume all remaining as one entry. A
                    // zero-length blob would not advance `c`, so every later
                    // iteration of a hostile `entry_count` pushed another
                    // empty entry — ~4.3 G `Vec` headers from a 24-byte box
                    // (r05-C10). No legitimate group description is empty,
                    // and the bounds check below reports this same error for
                    // a truncated entry.
                    let rest = body.len() - c;
                    if rest == 0 {
                        return Err(Error::BufferTooShort(BufferTooShort::new(
                            c + 1,
                            body.len(),
                            "sgpd entry body",
                        )));
                    }
                    rest
                }
            };
            need_in(body, c + entry_len, "sgpd entry body")?;
            let entry_bytes = &body[c..c + entry_len];
            // A `roll` description is exactly the 2-byte `roll_distance`
            // (§10.1.2). A box whose v1 `default_length` or per-entry
            // `description_length` is larger therefore carries something this
            // crate does not model after the distance; keeping only the first
            // 2 bytes would re-serialize it 2 bytes wide and shrink the whole
            // entry list (audit r05-W15), so anything else stays opaque and
            // byte-exact.
            let entry = typed_entry(grouping_type, entry_bytes)
                .unwrap_or_else(|| SgpdEntry::Unknown(entry_bytes.to_vec()));
            entries.push(entry);
            c += entry_len;
        }

        Ok(Self {
            version,
            flags,
            grouping_type,
            default_length,
            default_group_description_index,
            entries,
        })
    }
}

impl<'a> Parse<'a> for SampleGroupDescriptionBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>(),
            "sgpd box",
        )?;
        let ty = Reader::at(bytes, BOX_TYPE_OFFSET).u32("box header")?;
        if ty != SGPD_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "box_type",
                ty as u64,
                "expected sgpd",
            )));
        }
        Self::parse_body(crate::box_types::parse_box(bytes)?.0.body)
    }
}

impl Serialize for SampleGroupDescriptionBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let entry_overhead = if self.per_entry_length() {
            SGPD_ENTRY_PREFIX_LEN
        } else {
            0
        };
        let entries_size: usize = self
            .entries
            .iter()
            .map(|e| entry_overhead + e.wire_len())
            .sum();
        let dl_field = if self.version >= SGPD_VERSION_DEFAULT_LENGTH {
            core::mem::size_of::<u32>()
        } else {
            0
        };
        let index_field = if self.version >= SGPD_VERSION_GROUP_INDEX {
            core::mem::size_of::<u32>()
        } else {
            0
        };
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + core::mem::size_of::<u32>()
                + dl_field
                + index_field
                + core::mem::size_of::<u32>()
                + entries_size,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleGroupDescriptionBox")?;
        let per_entry_prefix = self.per_entry_length();
        self.validate_default_length()?;
        let mut c = 0;
        c += crate::box_types::write_full_box_header(
            buf,
            b"sgpd",
            need,
            self.version,
            self.flags,
            false,
        )?;
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&self.grouping_type.to_be_bytes());
        c += core::mem::size_of::<u32>();
        if self.version >= SGPD_VERSION_DEFAULT_LENGTH {
            buf[c..c + core::mem::size_of::<u32>()]
                .copy_from_slice(&self.default_length.to_be_bytes());
            c += core::mem::size_of::<u32>();
        }
        if self.version >= SGPD_VERSION_GROUP_INDEX {
            let index = self.default_group_description_index.ok_or(Error::InvalidInput(
                "sgpd version 2 and later require default_group_description_index (ISO/IEC 14496-12:2026 §8.9.3.2)",
            ))?;
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&index.to_be_bytes());
            c += core::mem::size_of::<u32>();
        }
        let entry_count = broadcast_core::len::fit_u32(self.entries.len(), "entry_count")?;
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&entry_count.to_be_bytes());
        c += core::mem::size_of::<u32>();
        for entry in &self.entries {
            if per_entry_prefix {
                let description_length =
                    broadcast_core::len::fit_u32(entry.wire_len(), "description_length")?;
                buf[c..c + core::mem::size_of::<u32>()]
                    .copy_from_slice(&description_length.to_be_bytes());
                c += core::mem::size_of::<u32>();
            }
            c += entry.encode(&mut buf[c..])?;
        }
        Ok(c)
    }
}

impl SampleGroupDescriptionBox {
    /// Whether every entry carries its own `description_length` prefix:
    /// version 1 and later only, and only when the box states
    /// `default_length == 0` (ISO/IEC 14496-12:2026 §8.9.3.2).
    fn per_entry_length(&self) -> bool {
        self.version >= SGPD_VERSION_DEFAULT_LENGTH && self.default_length == 0
    }

    /// A shared `default_length` is the width of every entry (§8.9.3.2), so a
    /// box whose entries disagree with it cannot be written.
    fn validate_default_length(&self) -> Result<()> {
        if self.version < SGPD_VERSION_DEFAULT_LENGTH
            || self.default_length == 0
            || self
                .entries
                .iter()
                .all(|e| e.wire_len() == self.default_length as usize)
        {
            return Ok(());
        }
        Err(Error::InvalidInput(
            "sgpd default_length must equal every entry's width (ISO/IEC 14496-12:2026 §8.9.3.2)",
        ))
    }
}

// ---------------------------------------------------------------------------
