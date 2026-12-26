use super::*;

/// Read one `leb128()` (§4.10.5) from bytes at `offset`.
///
/// Returns the value, the number of encoded bytes and the offset after them.
/// Reading stops after eight bytes whatever the eighth byte's continuation
/// bit (§4.10.5); a value above `2^32-1` is a typed error, never a panic.
pub fn read_leb128(bytes: &[u8], offset: usize) -> Result<(u32, usize, usize)> {
    let (value, count, _) =
        broadcast_core::wire::read_leb128(bytes, offset, "leb128 byte").map_err(Error::from)?;
    let value = u32::try_from(value).map_err(|_| {
        Error::from(InvalidValue::new(
            "leb128 value",
            value,
            "less than or equal to 0xFFFF_FFFF",
        ))
    })?;
    Ok((value, count, offset.saturating_add(count)))
}

/// Append the canonical `leb128()` encoding of `value` (§4.10.5).
pub fn write_leb128(out: &mut Vec<u8>, value: u32) {
    let (bytes, count) = broadcast_core::wire::write_leb128(u64::from(value));
    out.extend_from_slice(&bytes[..count]);
}

/// `obu_extension_header()` (§5.3.3): temporal and spatial layer identity.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObuExtension {
    /// `temporal_id`, `f(3)` (§5.3.3).
    pub(super) temporal_id: u8,
    /// `spatial_id`, `f(2)` (§5.3.3).
    pub(super) spatial_id: u8,
    /// `extension_header_reserved_3bits`, `f(3)` (§5.3.3), preserved.
    pub(super) reserved: u8,
}

/// An `obu_header()` (§5.3.2), byte-exact including its reserved bits.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObuHeader {
    /// `obu_forbidden_bit`, `f(1)` (§5.3.2), preserved for tolerance.
    pub(super) forbidden_bit: u8,
    /// `obu_type`, `f(4)` (§5.3.2).
    pub(super) obu_type: ObuType,
    /// `obu_extension_flag`, `f(1)` (§5.3.2).
    pub(super) extension_flag: bool,
    /// `obu_has_size_field`, `f(1)` (§5.3.2).
    pub(super) has_size_field: bool,
    /// `obu_reserved_1bit`, `f(1)` (§5.3.2), preserved.
    pub(super) reserved_bit: u8,
    /// `obu_extension_header()` (§5.3.3), present when `extension_flag`.
    pub(super) extension: Option<ObuExtension>,
}

impl ObuHeader {
    /// Parse one OBU header from the start of `bytes`.
    ///
    /// The forbidden bit and reserved bits are preserved, not rejected:
    /// §6.2.2 says a decoder ignores `obu_reserved_1bit`, and tolerant parsing
    /// is the crate's rule. `extension_header_reserved_3bits` is preserved too.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut reader = BitReader::new(bytes);
        let forbidden_bit = reader
            .read_bits(1, "obu_forbidden_bit")
            .map_err(BitError::into_error::<Error>)? as u8;
        let code = reader
            .read_bits(OBU_TYPE_BITS, "obu_type")
            .map_err(BitError::into_error::<Error>)? as u8;
        let extension_flag = reader
            .read_bool("obu_extension_flag")
            .map_err(BitError::into_error::<Error>)?;
        let has_size_field = reader
            .read_bool("obu_has_size_field")
            .map_err(BitError::into_error::<Error>)?;
        let reserved_bit = reader
            .read_bits(1, "obu_reserved_1bit")
            .map_err(BitError::into_error::<Error>)? as u8;
        let extension = if extension_flag {
            let temporal_id = reader
                .read_bits(TEMPORAL_ID_BITS, "temporal_id")
                .map_err(BitError::into_error::<Error>)? as u8;
            let spatial_id = reader
                .read_bits(SPATIAL_ID_BITS, "spatial_id")
                .map_err(BitError::into_error::<Error>)? as u8;
            let reserved = reader
                .read_bits(EXTENSION_RESERVED_BITS, "extension_header_reserved_3bits")
                .map_err(BitError::into_error::<Error>)? as u8;
            Some(ObuExtension {
                temporal_id,
                spatial_id,
                reserved,
            })
        } else {
            None
        };
        Ok(Self {
            forbidden_bit,
            obu_type: ObuType::from_wire(code),
            extension_flag,
            has_size_field,
            reserved_bit,
            extension,
        })
    }

    /// Bytes the header occupies (one, plus one more with an extension).
    pub fn serialized_len(&self) -> usize {
        if self.extension.is_some() {
            OBU_HEADER_WITH_EXTENSION
        } else {
            1
        }
    }

    /// Serialize the header into `buf`, byte-exact.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        if buf.len() < need {
            return Err(Error::from(BufferTooShort::new(
                need,
                buf.len(),
                "obu_header",
            )));
        }
        let mut first = self.forbidden_bit << FORBIDDEN_BIT_SHIFT;
        first |= self.obu_type.code() << OBU_TYPE_SHIFT;
        if self.extension_flag {
            first |= 1 << EXTENSION_FLAG_SHIFT;
        }
        if self.has_size_field {
            first |= 1 << HAS_SIZE_FIELD_SHIFT;
        }
        first |= self.reserved_bit;
        buf[0] = first;
        if let Some(extension) = &self.extension {
            buf[1] = extension.temporal_id << TEMPORAL_ID_SHIFT;
            buf[1] |= extension.spatial_id << SPATIAL_ID_SHIFT;
            buf[1] |= extension.reserved;
        }
        Ok(need)
    }
}

impl ObuType {
    /// Build an `obu_type` from its wire value (§6.2.2 Table).
    pub fn from_wire(code: u8) -> Self {
        match code {
            1 => Self::SequenceHeader,
            2 => Self::TemporalDelimiter,
            3 => Self::FrameHeader,
            4 => Self::TileGroup,
            5 => Self::Metadata,
            6 => Self::Frame,
            7 => Self::RedundantFrameHeader,
            8 => Self::TileList,
            15 => Self::Padding,
            other => Self::Reserved(other),
        }
    }
}

/// One OBU located in its input, with its typed header and payload.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Obu<'a> {
    /// `obu_header()` (§5.3).
    pub(super) header: ObuHeader,
    /// `obu_size` (§5.3.1): payload bytes including trailing bits.
    pub(super) obu_size: usize,
    /// The payload bytes (excluding header, extension and size field).
    pub(super) payload: &'a [u8],
    /// Byte offset of this OBU's first header byte within the walked slice.
    pub(super) offset: usize,
    /// Byte offset of the payload's first byte within the walked slice.
    pub(super) payload_offset: usize,
    /// Temporal unit ordinal, from zero (OBUs before the first temporal
    /// delimiter of a low-overhead walk share unit zero with it).
    pub(super) temporal_unit: usize,
    /// Frame unit ordinal; zero in a bare OBU walk.
    pub(super) frame_unit: usize,
}

/// The payloads of the `OBU_METADATA` OBUs of a low-overhead AV1 bitstream
/// (`obu_has_size_field = 1`, §5.2) — an AV1 sample in ISOBMFF/Matroska or the
/// `configOBUs` of an `av1C` record (AV1-ISOBMFF Binding 1.3.0 §2.3.3).
///
/// A malformed or truncated OBU ends the walk and is recorded in `findings`.
/// Work and allocation are bounded by `bytes`. The returned payloads are the
/// bytes after the OBU header and size field ([`parse_metadata_obu`] input).
pub fn metadata_obus<'a>(bytes: &'a [u8], findings: &mut Findings) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        let start = at;
        let Ok(header) = ObuHeader::parse(&bytes[at..]) else {
            findings.push(ParseFinding::obu(start));
            break;
        };
        at += header.serialized_len();
        if !header.has_size_field {
            findings.push(ParseFinding::obu(start));
            break;
        }
        let Ok((size, _, after_size)) = read_leb128(bytes, at) else {
            findings.push(ParseFinding::obu(start));
            break;
        };
        let end = after_size.saturating_add(size as usize);
        if end > bytes.len() {
            findings.push(ParseFinding::obu(start));
            break;
        }
        if header.obu_type == ObuType::Metadata {
            out.push(&bytes[after_size..end]);
        }
        at = end;
    }
    out
}

/// Walk a low-overhead bitstream (§5.2): every OBU carries `obu_has_size_field
/// = 1` and its size as `leb128()`.
pub fn walk_low_overhead<'a>(
    bytes: &'a [u8],
    limits: &Av1Limits,
    findings: &mut Findings,
) -> Vec<Obu<'a>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    let mut units_started = 0usize;
    while at < bytes.len() {
        if out.len() >= limits.max_obus {
            findings.push(ParseFinding::obu(at));
            break;
        }
        let start = at;
        let Ok(header) = ObuHeader::parse(&bytes[at..]) else {
            findings.push(ParseFinding::obu(at));
            break;
        };
        at += header.serialized_len();
        let (size, after_size) = if header.has_size_field {
            match read_leb128(bytes, at) {
                Ok((size, _, after)) => (size as usize, after),
                Err(_) => {
                    findings.push(ParseFinding::obu(start));
                    break;
                }
            }
        } else {
            findings.push(ParseFinding::obu(start));
            break;
        };
        let end = after_size.saturating_add(size);
        if end > bytes.len() {
            findings.push(ParseFinding::obu(start));
            break;
        }
        if size > limits.max_obu_bytes {
            findings.push(ParseFinding::obu(start));
            at = end;
            continue;
        }
        if header.obu_type == ObuType::TemporalDelimiter {
            if units_started >= limits.max_temporal_units {
                findings.push(ParseFinding::obu(start));
                break;
            }
            units_started += 1;
        }
        out.push(Obu {
            header,
            obu_size: size,
            payload: &bytes[after_size..end],
            offset: start,
            payload_offset: after_size,
            temporal_unit: units_started.saturating_sub(1),
            frame_unit: 0,
        });
        at = end;
    }
    out
}

/// Walk an Annex B length-delimited bitstream (§B.2): temporal units, frame
/// units and OBU lengths are `leb128()` values, and OBUs carry
/// `obu_has_size_field = 0` by default.
pub fn walk_annex_b<'a>(
    bytes: &'a [u8],
    limits: &Av1Limits,
    findings: &mut Findings,
) -> Vec<Obu<'a>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    let mut temporal = 0usize;
    while at < bytes.len() {
        if out.len() >= limits.max_obus || temporal >= limits.max_temporal_units {
            findings.push(ParseFinding::obu(at));
            break;
        }
        let Ok((unit_size, _, after_size)) = read_leb128(bytes, at) else {
            findings.push(ParseFinding::obu(at));
            break;
        };
        let unit_start = after_size;
        let unit_end = unit_start.saturating_add(unit_size as usize);
        if unit_end > bytes.len() {
            findings.push(ParseFinding::obu(at));
            break;
        }
        let mut unit_at = unit_start;
        let mut frame_unit = 0usize;
        while unit_at < unit_end {
            let Ok((frame_size, _, after_frame_size)) = read_leb128(bytes, unit_at) else {
                findings.push(ParseFinding::obu(unit_at));
                break;
            };
            let frame_end = after_frame_size.saturating_add(frame_size as usize);
            if frame_end > unit_end {
                findings.push(ParseFinding::obu(unit_at));
                break;
            }
            let mut obu_at = after_frame_size;
            while obu_at < frame_end {
                let Ok((obu_length, _, after_length)) = read_leb128(bytes, obu_at) else {
                    findings.push(ParseFinding::obu(obu_at));
                    break;
                };
                let obu_end = after_length.saturating_add(obu_length as usize);
                if obu_end > frame_end || out.len() >= limits.max_obus {
                    findings.push(ParseFinding::obu(obu_at));
                    break;
                }
                if obu_length as usize > limits.max_obu_bytes {
                    findings.push(ParseFinding::obu(obu_at));
                    obu_at = obu_end;
                    continue;
                }
                let Ok(header) = ObuHeader::parse(&bytes[after_length..obu_end]) else {
                    findings.push(ParseFinding::obu(obu_at));
                    break;
                };
                let payload_start = after_length.saturating_add(header.serialized_len());
                let (body_start, body_end) = if header.has_size_field {
                    match read_leb128(&bytes[..obu_end], payload_start) {
                        Ok((size, _, after)) if after <= obu_end => {
                            let declared = after.saturating_add(size as usize);
                            if declared != obu_end {
                                findings.push(ParseFinding::obu(obu_at));
                            }
                            (after, declared.min(obu_end))
                        }
                        _ => {
                            findings.push(ParseFinding::obu(obu_at));
                            break;
                        }
                    }
                } else {
                    (payload_start, obu_end)
                };
                out.push(Obu {
                    header,
                    obu_size: body_end.saturating_sub(body_start),
                    payload: &bytes[body_start..body_end],
                    offset: after_length,
                    payload_offset: body_start,
                    temporal_unit: temporal,
                    frame_unit,
                });
                obu_at = obu_end;
            }
            unit_at = frame_end;
            frame_unit += 1;
        }
        temporal += 1;
        at = unit_end;
    }
    out
}
