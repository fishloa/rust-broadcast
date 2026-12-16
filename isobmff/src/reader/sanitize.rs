use super::*;

impl Reader {
    pub(super) fn check_opaque_stsd(&mut self, trak: &TrackBox, raw: &[RawEntry]) -> Result<()> {
        let Some(stbl) = sample_table(trak) else {
            return Ok(());
        };
        let failed = stbl.children.iter().any(|child| match child {
            StblChild::Opaque(bytes)
                if bytes.len() >= BOX_HEADER_MIN_SIZE
                    && bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] == STSD =>
            {
                opaque_stsd_has_body(bytes)
            }
            StblChild::Stsd(stsd) => stsd.entries.iter().enumerate().any(|(index, entry)| {
                matches!(entry, SampleEntryVariant::Unknown(opaque) if opaque.to_end)
                    && raw.get(index).is_some_and(|raw| {
                        crate::init_segment::sample_entry_variant(&raw.body).is_err()
                    })
            }),
            _ => false,
        });
        if !failed {
            return Ok(());
        }
        if self.tolerated() {
            let (fourcc, offset) = raw.first().map_or(([0u8; BOX_TYPE_SIZE], 0), |entry| {
                (entry.fourcc, entry.offset)
            });
            self.warn(Warning::UnparseableSampleEntry { fourcc, offset });
            Ok(())
        } else {
            Err(Error::InvalidInput(
                "a known sample-entry four-CC did not parse",
            ))
        }
    }

    /// Report the TN2162 extensions an uncompressed Y'CbCr entry lacks, in
    /// every mode: a missing extension is a finding, never a refusal.
    pub(super) fn check_uncompressed_ycbcr(&mut self, trak: &TrackBox, raw: &[RawEntry]) {
        let Some(stsd) = trak
            .mdia
            .as_ref()
            .and_then(|mdia| mdia.minf.as_ref())
            .and_then(|minf| minf.stbl.as_ref())
            .and_then(sample_description)
        else {
            return;
        };
        for (index, entry) in stsd.entries.iter().enumerate() {
            let SampleEntryVariant::QuickTimeVideo(video) = entry else {
                continue;
            };
            let offset = raw.get(index).map_or(0, |entry| entry.offset);
            for finding in video.uncompressed_ycbcr_findings() {
                self.warn(Warning::UncompressedYCbCrExtensionMissing {
                    fourcc: video.codec_type(),
                    finding,
                    offset,
                });
            }
        }
    }

    /// Report a `chan` atom that states more channel descriptions than it
    /// holds, in every mode: the atom is read as it is.
    pub(super) fn check_channel_layout(&mut self, trak: &TrackBox, raw: &[RawEntry]) {
        let Some(stsd) = trak
            .mdia
            .as_ref()
            .and_then(|mdia| mdia.minf.as_ref())
            .and_then(|minf| minf.stbl.as_ref())
            .and_then(sample_description)
        else {
            return;
        };
        for (index, entry) in stsd.entries.iter().enumerate() {
            let Some(chan) = entry.quicktime_channel_layout() else {
                continue;
            };
            if chan.descriptions_truncated() {
                self.warn(Warning::ChannelLayoutTruncated {
                    declared: chan.declared_description_count(),
                    held: u32::try_from(chan.descriptions().len()).unwrap_or(u32::MAX),
                    offset: raw.get(index).map_or(0, |entry| entry.offset),
                });
            }
        }
    }

    pub(super) fn check_wave_esds(&mut self, trak: &TrackBox, raw: &[RawEntry]) -> Result<()> {
        let Some(stsd) = trak
            .mdia
            .as_ref()
            .and_then(|mdia| mdia.minf.as_ref())
            .and_then(|minf| minf.stbl.as_ref())
            .and_then(sample_description)
        else {
            return Ok(());
        };
        for (index, entry) in stsd.entries.iter().enumerate() {
            let SampleEntryVariant::Mp4a(mp4a) = entry else {
                continue;
            };
            let Some(wave) = mp4a.wave() else {
                continue;
            };
            if wave.esds.is_some() {
                continue;
            }
            let offset = raw.get(index).map_or(0, |entry| entry.offset);
            if self.tolerated() {
                self.warn(Warning::WaveWithoutEsds { offset });
            } else {
                return Err(Error::UnexpectedBox {
                    expected: "esds in an mp4a wave atom",
                });
            }
        }
        Ok(())
    }
}

/// Deepest container nesting the moov sanitizer descends.
pub(super) const SANITIZE_MAX_DEPTH: u32 = 16;

/// Offset of the byte after a `meta` box's FullBox header.
pub(super) const META_BODY_START: usize = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;

/// Container four-CCs the permissive `moov` sanitizer descends.
pub(super) const SANITIZE_CONTAINERS: &[[u8; BOX_TYPE_SIZE]] = &[
    *b"moov", *b"trak", *b"mdia", *b"minf", *b"stbl", *b"dinf", *b"edts", *b"udta", *b"mvex",
];

/// The `meta` box that carries a four-byte FullBox header before its children.
pub(super) const META: [u8; BOX_TYPE_SIZE] = *b"meta";

/// Repair the faults a permissive `moov` walk tolerates.
pub(super) fn sanitize_moov(data: &mut [u8], base: u64, warnings: &mut VecDeque<Warning>) {
    // The `moov`'s own size field may be the damaged one: the walk clamped the
    // box to the bytes the input holds, so the bytes are made to say the same.
    if data.len() >= BOX_HEADER_MIN_SIZE {
        let Ok(declared) = broadcast_core::wire::Reader::at(data, 0).u32("moov size") else {
            return;
        };
        let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
        if declared != 0 && declared != 1 && declared > len {
            let mut fourcc = [0u8; BOX_TYPE_SIZE];
            fourcc.copy_from_slice(&data[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
            data[0..BOX_TYPE_OFFSET].copy_from_slice(&len.to_be_bytes());
            warnings.push_back(Warning::ClampedBox {
                box_type: fourcc,
                offset: base,
            });
        }
    }
    let body_start = crate::box_types::BoxHeader::parse(data)
        .map(|header| header.header_size())
        .unwrap_or(BOX_HEADER_MIN_SIZE);
    clamp_children(data, body_start, data.len(), base, warnings, 0);
}

pub(super) fn clamp_children(
    data: &mut [u8],
    start: usize,
    end: usize,
    base: u64,
    warnings: &mut VecDeque<Warning>,
    depth: u32,
) {
    if depth > SANITIZE_MAX_DEPTH {
        return;
    }
    let mut at = start;
    while at + BOX_HEADER_MIN_SIZE <= end {
        let Ok(size) = broadcast_core::wire::Reader::at(data, at).u32("box size") else {
            return;
        };
        if size == 0 {
            return;
        }
        if size == 1 {
            return;
        }
        let mut size = usize::try_from(size).unwrap_or(usize::MAX);
        if size < BOX_HEADER_MIN_SIZE {
            return;
        }
        let mut fourcc = [0u8; BOX_TYPE_SIZE];
        fourcc.copy_from_slice(&data[at + BOX_TYPE_OFFSET..at + BOX_HEADER_MIN_SIZE]);
        if at.saturating_add(size) > end {
            let clamped = end.saturating_sub(at);
            let Ok(clamped32) = u32::try_from(clamped) else {
                return;
            };
            data[at..at + BOX_TYPE_OFFSET].copy_from_slice(&clamped32.to_be_bytes());
            warnings.push_back(Warning::ClampedBox {
                box_type: fourcc,
                offset: base.saturating_add(u64::try_from(at).unwrap_or(u64::MAX)),
            });
            size = clamped;
        }
        let child_body = if fourcc == META {
            at + META_BODY_START
        } else {
            at + BOX_HEADER_MIN_SIZE
        };
        if SANITIZE_CONTAINERS.contains(&fourcc) || fourcc == META {
            clamp_children(data, child_body, at + size, base, warnings, depth + 1);
        }
        at = at.saturating_add(size);
    }
}

/// Locate a child box of a visual sample entry by four-CC. The visual sample
/// entry header is `visual_sample_entry_header_len()` bytes after the box
/// header (ISO/IEC 14496-12:2026 §12.1.3).
pub(super) fn find_entry_child(entry: &[u8], fourcc: &[u8; BOX_TYPE_SIZE]) -> Option<Vec<u8>> {
    let start =
        BOX_HEADER_MIN_SIZE + crate::sample_entries::VisualSampleEntryFields::serialized_len();
    let mut cursor = start;
    while cursor + BOX_HEADER_MIN_SIZE <= entry.len() {
        let size = usize::try_from(
            broadcast_core::wire::Reader::at(entry, cursor)
                .u32("entry child size")
                .ok()?,
        )
        .ok()?;
        if size < BOX_HEADER_MIN_SIZE || cursor + size > entry.len() {
            return None;
        }
        let typ = &entry[cursor + BOX_TYPE_OFFSET..cursor + BOX_HEADER_MIN_SIZE];
        if typ == fourcc {
            return Some(entry[cursor..cursor + size].to_vec());
        }
        cursor += size;
    }
    None
}
