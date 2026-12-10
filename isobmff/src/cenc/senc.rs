use super::*;

// senc — SampleEncryptionBox (Common Encryption, de facto)
// ---------------------------------------------------------------------------

/// Per-sample encryption metadata for one sample.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleEncryptionEntry {
    /// The IV bytes of one protected sample, in the width declared by the box.
    pub initialization_vector: Vec<u8>,
    /// The clear and protected byte runs of one subsample-encrypted sample.
    pub subsamples: Vec<SubSampleEntry>,
}

/// Sub-sample range (clear + protected regions) — Common Encryption (de facto)
///
/// Used when the `UseSubSampleEncryption` flag (bit 1) is set in the `senc` flags.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubSampleEntry {
    /// The number of leading clear bytes in this subsample.
    pub bytes_of_clear_data: u16,
    /// The number of encrypted bytes following the clear bytes in this subsample.
    pub bytes_of_protected_data: u32,
}

/// Flag: UseSubSampleEncryption (bit 1 of `senc` flags field).
pub const SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION: u32 = 0x000002;

/// Flag `0x000001` of the `senc` box: **override** the `TrackEncryptionBox`
/// parameters. When set, an `AlgorithmID(24) IV_size(8) KID(128)` triple
/// (20 bytes) precedes `sample_count` — the PIFF 1.1 / ISO/IEC 23001-7:2012 v0
/// form, still emitted by Smooth-derived and older PIFF tooling.
///
/// This crate does not implement the override (it decrypts with the track-wide
/// `tenc`), and reading such a box as if the flag were clear consumes the 20
/// override bytes as `sample_count` and the first entries, yielding garbage IVs
/// or a spurious length error. [`SampleEncryptionBox::parse_body`] rejects the
/// flag explicitly so the failure is a clear `Err` rather than wrong plaintext
/// with `Ok`.
pub const SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION: u32 = 0x000001;

/// The fixed size of the `senc` override triple
/// ([`SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION`]): `AlgorithmID(24) + IV_size(8) +
/// KID(128)` = 20 bytes.
#[cfg(test)]
pub const SENC_OVERRIDE_FIELDS_LEN: usize = 20;

/// Four-CC of the Sample Encryption Box (`senc`, Common Encryption (de facto)).
pub const SENC: [u8; 4] = *b"senc";

/// Sample Encryption Box (`senc`) — Common Encryption (de facto)
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleEncryptionBox {
    /// The `senc` version; version 1 uses the multi-key entry layout.
    pub version: u8,
    /// The flags naming the per-sample IV size field and subsample encryption.
    pub flags: u32,
    /// The IV width signalled in the `senc` flags, used when the box has no explicit IV field.
    pub per_sample_iv_size: u8,
    /// The table entries in wire order, one per described run, sample, chunk or reference.
    pub entries: Vec<SampleEncryptionEntry>,
}

/// Bytes an entry's `sample_count` field occupies in a `senc` body — ISO/IEC
/// 23001-7 §12.3.
pub(super) const SENC_SAMPLE_COUNT_LEN: usize = 4;
/// Bytes a `senc` entry's `subsample_count` field occupies when the
/// [`SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION`] flag is set — Common Encryption (de facto)
pub(super) const SENC_SUBSAMPLE_COUNT_LEN: usize = 2;

impl SampleEncryptionBox {
    /// Parse a `senc` box from its full box bytes (8-byte header + FullBox +
    /// body), given the track's `tenc.default_per_sample_iv_size`.
    pub fn parse_box(bytes: &[u8], per_sample_iv_size: u8) -> Result<Self> {
        let (compact, version, flags) = senc_header(bytes)?;
        Self::parse_body(
            &compact[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..],
            version,
            flags,
            per_sample_iv_size,
        )
    }

    /// Parse a `senc` box from FullBox body bytes, given the per-sample IV size.
    ///
    /// `sample_count` is an untrusted 32-bit field straight off the wire, so it
    /// is bounded against the box body's own length **before** anything is
    /// allocated: each entry occupies at least its per-sample IV plus (when
    /// `UseSubSampleEncryption` is set) its 2-byte `subsample_count`, so a body
    /// too short to hold `sample_count` such minima is rejected outright.
    /// Without that bound a 20-byte box declaring `sample_count == 0xFFFFFFFF`
    /// asks for ~4.3 billion entries up front (hundreds of GB) and aborts the
    /// process — a remote denial of service, since this parser reads
    /// third-party media.
    ///
    /// A `senc` whose entries would carry *no* bytes at all (no per-sample IV
    /// **and** no subsample map) is rejected for the same reason: it declares a
    /// sample count the wire cannot corroborate at any length, while carrying
    /// no per-sample information for a decryptor to use. Common Encryption (de facto)
    /// gives the box exactly two jobs — per-sample IVs and subsample maps — so
    /// a track with a constant IV and whole-sample protection has no `senc` to
    /// write in the first place.
    pub fn parse_body(
        bytes: &[u8],
        version: u8,
        flags: u32,
        per_sample_iv_size: u8,
    ) -> Result<Self> {
        // `senc` flag 0x000001 (`override TrackEncryptionBox parameters`, the
        // PIFF 1.1 / ISO 23001-7:2012 v0 form) inserts a 20-byte
        // AlgorithmID/IV_size/KID triple before `sample_count`. This crate
        // decrypts with the track-wide `tenc` only, so it cannot honour the
        // override; reading the box as if the flag were clear would take those
        // 20 bytes as `sample_count` and the first entries and produce garbage
        // IVs — or a spurious length error. Reject explicitly (audit r05-W9).
        if (flags & SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION) != 0 {
            return Err(Error::UnsupportedFeature(concat!(
                "senc flag 0x000001 (override TrackEncryptionBox parameters, PIFF 1.1 / ",
                "ISO/IEC 23001-7:2012 v0) is not supported: the track-wide tenc is the only ",
                "encryption metadata this crate decrypts with",
            )));
        }
        need_in(bytes, SENC_SAMPLE_COUNT_LEN, "senc sample_count")?;
        let sample_count = Reader::at(bytes, 0).u32("sample_count")? as usize;
        let offset = SENC_SAMPLE_COUNT_LEN;
        let iv_sz = per_sample_iv_size as usize;
        let use_subs = (flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION) != 0;

        // Bound the untrusted `sample_count` against what the body can hold
        // before allocating for it (see the doc comment above).
        let min_entry_len = iv_sz
            + if use_subs {
                SENC_SUBSAMPLE_COUNT_LEN
            } else {
                0
            };
        if min_entry_len == 0 {
            if sample_count != 0 {
                return Err(Error::InvalidInput(
                    "senc declares samples but carries no per-sample data (per_sample_iv_size == 0 \
                     with UseSubSampleEncryption clear), so sample_count cannot be verified against \
                     the box length",
                ));
            }
        } else {
            let need = sample_count
                .checked_mul(min_entry_len)
                .and_then(|n| n.checked_add(offset))
                .ok_or(Error::InvalidInput("senc sample_count overflows the body"))?;
            need_in(
                bytes,
                need,
                "senc entries (sample_count exceeds what the box can hold)",
            )?;
        }

        let entries = read_senc_entries(bytes, offset, use_subs, sample_count, |_| iv_sz)?;
        Ok(Self {
            version,
            flags,
            per_sample_iv_size,
            entries,
        })
    }
}

/// A `senc` box in compact form, with its FullBox version and flags.
pub(super) fn senc_header(bytes: &[u8]) -> Result<(alloc::borrow::Cow<'_, [u8]>, u8, u32)> {
    let compact = crate::box_types::compact_form(bytes)?;
    need_in(
        &compact,
        BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE,
        "senc header",
    )?;
    let (version, flags) = fullbox_version_flags(&compact[FULLBOX_VERSION_OFFSET..]);
    Ok((compact, version, flags))
}

/// `count` `senc` entries from `offset`, entry `i` carrying `iv_size(i)` IV
/// bytes (Common Encryption, de facto).
pub(super) fn read_senc_entries(
    bytes: &[u8],
    mut offset: usize,
    use_subs: bool,
    count: usize,
    iv_size: impl Fn(usize) -> usize,
) -> Result<Vec<SampleEncryptionEntry>> {
    let mut entries = Vec::with_capacity(count);
    for index in 0..count {
        let (entry, next) = read_senc_entry(bytes, offset, use_subs, iv_size(index))?;
        offset = next;
        entries.push(entry);
    }
    Ok(entries)
}

/// The `senc` entry at `offset` and the offset after it.
pub(super) fn read_senc_entry(
    bytes: &[u8],
    mut offset: usize,
    use_subs: bool,
    iv_sz: usize,
) -> Result<(SampleEncryptionEntry, usize)> {
    need_in(bytes, offset + iv_sz, "senc IV")?;
    let iv = bytes[offset..offset + iv_sz].to_vec();
    offset += iv_sz;
    let mut subsamples = Vec::new();
    if use_subs {
        need_in(
            bytes,
            offset + SENC_SUBSAMPLE_COUNT_LEN,
            "senc subsample_count",
        )?;
        let sub_count = Reader::at(bytes, offset).u16("sub_count")? as usize;
        offset += SENC_SUBSAMPLE_COUNT_LEN;
        need_in(
            bytes,
            offset + sub_count.saturating_mul(SENC_SUBSAMPLE_LEN),
            "senc subsample",
        )?;
        for _ in 0..sub_count {
            let bytes_clear = Reader::at(bytes, offset).u16("bytes_clear")?;
            offset += SENC_SUBSAMPLE_CLEAR_LEN;
            let bytes_protected = Reader::at(bytes, offset).u32("bytes_protected")?;
            offset += SENC_SUBSAMPLE_PROTECTED_LEN;
            subsamples.push(SubSampleEntry {
                bytes_of_clear_data: bytes_clear,
                bytes_of_protected_data: bytes_protected,
            });
        }
    }
    Ok((
        SampleEncryptionEntry {
            initialization_vector: iv,
            subsamples,
        },
        offset,
    ))
}

/// A `senc` box read in place: its entries are decoded one at a time at a
/// byte offset, never expanded into a table.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SencEntries<'a> {
    body: &'a [u8],
    use_subs: bool,
    count: u32,
}

impl<'a> SencEntries<'a> {
    /// Offset of the first entry in the body.
    pub(crate) const FIRST_ENTRY: usize = SENC_SAMPLE_COUNT_LEN;

    /// Open a whole `senc` box (header included).
    pub(crate) fn open(box_bytes: &'a [u8]) -> Result<Self> {
        let body = crate::box_types::box_body(
            box_bytes,
            FULLBOX_EXTRA_SIZE + SENC_SAMPLE_COUNT_LEN,
            "senc header",
        )?;
        Self::open_body(body)
    }

    /// Open a `senc` box's body, the bytes after its header.
    pub(crate) fn open_body(body: &'a [u8]) -> Result<Self> {
        need_in(
            body,
            FULLBOX_EXTRA_SIZE + SENC_SAMPLE_COUNT_LEN,
            "senc header",
        )?;
        let flags = fullbox_flags(body);
        if (flags & SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION) != 0 {
            return Err(Error::UnsupportedFeature(
                "senc flag 0x000001 (override TrackEncryptionBox parameters) is not supported: \
                 the track-wide tenc is the only encryption metadata this crate decrypts with",
            ));
        }
        let body = &body[FULLBOX_EXTRA_SIZE..];
        Ok(Self {
            body,
            use_subs: (flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION) != 0,
            count: Reader::at(body, 0).u32("sample_count")?,
        })
    }

    /// The length of the box body after the FullBox header.
    pub(crate) fn body_len(&self) -> usize {
        self.body.len()
    }

    /// Whether each entry carries a subsample map.
    pub(crate) fn uses_subsamples(&self) -> bool {
        self.use_subs
    }

    /// The `sample_count` the box declares.
    pub(crate) fn count(&self) -> u32 {
        self.count
    }

    /// The offset after the entry at `offset` read under `layout`.
    pub(crate) fn skip(&self, offset: usize, layout: SencLayout<'_>) -> Result<usize> {
        match layout {
            SencLayout::Single(iv_sz) => {
                let mut next = offset.saturating_add(iv_sz);
                need_in(self.body, next, "senc IV")?;
                if self.use_subs {
                    need_in(
                        self.body,
                        next.saturating_add(SENC_SUBSAMPLE_COUNT_LEN),
                        "senc subsample_count",
                    )?;
                    let sub_count = usize::from(Reader::at(self.body, next).u16("sub_count")?);
                    next += SENC_SUBSAMPLE_COUNT_LEN;
                    next = next.saturating_add(sub_count * SENC_SUBSAMPLE_LEN);
                    need_in(self.body, next, "senc subsample")?;
                }
                Ok(next)
            }
            SencLayout::Multi(keys, width) => {
                MultiKeySampleInfo::parse_at(self.body, offset, keys, width).map(|(_, next)| next)
            }
        }
    }

    /// The entry at `offset` read under `layout`, and the offset after it.
    pub(crate) fn entry_at(
        &self,
        offset: usize,
        layout: SencLayout<'_>,
    ) -> Result<(crate::writer::SampleAux, usize)> {
        read_aux_entry(self.body, offset, self.use_subs, layout)
    }
}

/// How one sample's `senc` entry is laid out: a single IV of a fixed width,
/// or the keyed lists of a multi-key `seig` group.
#[derive(Debug, Clone, Copy)]
pub(crate) enum SencLayout<'a> {
    Single(usize),
    Multi(&'a [SeigKey], KeyIndexWidth),
}

impl<'a> SencLayout<'a> {
    /// The layout a sample takes from its `seig` group, else from the track's
    /// default IV width.
    pub(crate) fn of(
        group: Option<&'a SampleEncryptionGroupEntry>,
        default_iv_size: u8,
        width: KeyIndexWidth,
    ) -> Self {
        match group {
            Some(group) if group.is_multi_key() => Self::Multi(group.keys(), width),
            Some(group) => Self::Single(usize::from(
                group
                    .single_key()
                    .map_or(default_iv_size, SeigKey::per_sample_iv_size),
            )),
            None => Self::Single(usize::from(default_iv_size)),
        }
    }
}

/// The `senc` entry at `offset` of a body, as one sample's auxiliary
/// information (no `seig` group attached), and the offset after it.
pub(super) fn read_aux_entry(
    bytes: &[u8],
    offset: usize,
    use_subs: bool,
    layout: SencLayout<'_>,
) -> Result<(crate::writer::SampleAux, usize)> {
    match layout {
        SencLayout::Single(iv_sz) => {
            let (entry, next) = read_senc_entry(bytes, offset, use_subs, iv_sz)?;
            Ok((
                crate::writer::SampleAux {
                    initialization_vector: entry.initialization_vector,
                    subsamples: entry.subsamples,
                    encryption_group: None,
                    multi_key: None,
                },
                next,
            ))
        }
        SencLayout::Multi(keys, width) => {
            let (info, next) = MultiKeySampleInfo::parse_at(bytes, offset, keys, width)?;
            Ok((
                crate::writer::SampleAux {
                    multi_key: Some(alloc::sync::Arc::new(info)),
                    ..Default::default()
                },
                next,
            ))
        }
    }
}

/// Which key index width a box with multi-key entries uses: the first of
/// [`KeyIndexWidth::Wide`] and [`KeyIndexWidth::Narrow`] under which `walk`
/// ends exactly at `body_len`, and whether one did. When neither does, the
/// first width `walk` can read is returned with `false` (the caller reports
/// it); when neither can be read, `walk`'s error for [`KeyIndexWidth::Wide`].
pub(crate) fn detect_key_index_width(
    body_len: usize,
    walk: impl Fn(KeyIndexWidth) -> Result<usize>,
) -> Result<(KeyIndexWidth, bool)> {
    let wide = walk(KeyIndexWidth::Wide);
    if matches!(wide, Ok(end) if end == body_len) {
        return Ok((KeyIndexWidth::Wide, true));
    }
    let narrow = walk(KeyIndexWidth::Narrow);
    if matches!(narrow, Ok(end) if end == body_len) {
        return Ok((KeyIndexWidth::Narrow, true));
    }
    match (wide, narrow) {
        (Ok(_), _) => Ok((KeyIndexWidth::Wide, false)),
        (Err(_), Ok(_)) => Ok((KeyIndexWidth::Narrow, false)),
        (Err(error), Err(_)) => Err(error),
    }
}

/// The entries of a `senc` body read under [`read_aux_entries`], and whether the
/// key index width of its multi-key entries was settled by the box's size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuxEntries {
    pub entries: Vec<crate::writer::SampleAux>,
    /// `false` when the box has multi-key entries and neither key index width
    /// made them add up to the box's size.
    pub width_settled: bool,
}

/// The first `layouts.len()` entries of a `senc` body whose entries differ in
/// layout (IV width per `seig` group, or the multi-key form), never more than
/// the box declares. The caller's sample count bounds the work.
///
/// `layouts` carry no key index width of their own: when any is multi-key the
/// width is [`detect_key_index_width`]'s, over the whole box.
pub(crate) fn read_aux_entries(
    bytes: &[u8],
    flags: u32,
    layouts: &[SencLayout<'_>],
) -> Result<AuxEntries> {
    if (flags & SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION) != 0 {
        return Err(Error::UnsupportedFeature(
            "senc flag 0x000001 (override TrackEncryptionBox parameters) is not supported: \
             the track-wide tenc is the only encryption metadata this crate decrypts with",
        ));
    }
    need_in(bytes, SENC_SAMPLE_COUNT_LEN, "senc sample_count")?;
    let declared = Reader::at(bytes, 0).u32("count")? as usize;
    let use_subs = (flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION) != 0;
    let read = |width: KeyIndexWidth| -> Result<(Vec<crate::writer::SampleAux>, usize)> {
        let mut offset = SENC_SAMPLE_COUNT_LEN;
        let mut entries = Vec::with_capacity(declared.min(layouts.len()));
        for layout in layouts.iter().take(declared) {
            let layout = match *layout {
                SencLayout::Multi(keys, _) => SencLayout::Multi(keys, width),
                single => single,
            };
            let (entry, next) = read_aux_entry(bytes, offset, use_subs, layout)?;
            offset = next;
            entries.push(entry);
        }
        Ok((entries, offset))
    };
    let multi = layouts
        .iter()
        .take(declared)
        .any(|layout| matches!(layout, SencLayout::Multi(..)));
    if !multi {
        let (entries, _) = read(KeyIndexWidth::Wide)?;
        return Ok(AuxEntries {
            entries,
            width_settled: true,
        });
    }
    let whole_box = declared <= layouts.len();
    let (width, settled) = detect_key_index_width(bytes.len(), |width| {
        read(width).map(|(_, end)| if whole_box { end } else { bytes.len() })
    })?;
    let (mut entries, _) = read(width)?;
    if !settled {
        for info in entries
            .iter_mut()
            .filter_map(|entry| entry.multi_key.as_mut())
        {
            alloc::sync::Arc::make_mut(info).width_guessed = true;
        }
    }
    Ok(AuxEntries {
        entries,
        width_settled: settled,
    })
}

impl Serialize for SampleEncryptionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + SENC_SAMPLE_COUNT_LEN;
        for e in &self.entries {
            n += e.initialization_vector.len();
            if (self.flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION) != 0 {
                n += SENC_SUBSAMPLE_COUNT_LEN;
                n += e.subsamples.len() * SENC_SUBSAMPLE_LEN;
            }
        }
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleEncryptionBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"senc",
            need,
            self.version,
            self.flags,
            false,
        )?;
        let sample_count = broadcast_core::len::fit_u32(self.entries.len(), "sample_count")?;
        buf[c..c + SENC_SAMPLE_COUNT_LEN].copy_from_slice(&sample_count.to_be_bytes());
        c += SENC_SAMPLE_COUNT_LEN;
        for e in &self.entries {
            buf[c..c + e.initialization_vector.len()].copy_from_slice(&e.initialization_vector);
            c += e.initialization_vector.len();
            if (self.flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION) != 0 {
                let subsample_count =
                    broadcast_core::len::fit_u16(e.subsamples.len(), "subsample_count")?;
                buf[c..c + SENC_SUBSAMPLE_COUNT_LEN]
                    .copy_from_slice(&subsample_count.to_be_bytes());
                c += SENC_SUBSAMPLE_COUNT_LEN;
                for s in &e.subsamples {
                    buf[c..c + SENC_SUBSAMPLE_CLEAR_LEN]
                        .copy_from_slice(&s.bytes_of_clear_data.to_be_bytes());
                    c += SENC_SUBSAMPLE_CLEAR_LEN;
                    buf[c..c + SENC_SUBSAMPLE_PROTECTED_LEN]
                        .copy_from_slice(&s.bytes_of_protected_data.to_be_bytes());
                    c += SENC_SUBSAMPLE_PROTECTED_LEN;
                }
            }
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// senc entries of a multi-key `seig` group
// ---------------------------------------------------------------------------

/// One IV of a multi-key sample, with the one-based index of the
/// [`SeigKey`] it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct KeyIv {
    /// The one-based index of the `seig` key protecting this IV or subsample.
    pub key_index: u16,
    /// The IV bytes of one protected sample, in the width declared by the box.
    pub initialization_vector: Vec<u8>,
}

/// A subsample of a multi-key sample: the one-based index of the
/// [`SeigKey`] protecting its encrypted range (0 names no key), and the
/// clear and protected byte counts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct KeyedSubSample {
    /// The one-based index of the `seig` key protecting this IV or subsample.
    pub key_index: u16,
    /// The number of leading clear bytes in this subsample.
    pub bytes_of_clear_data: u16,
    /// The number of encrypted bytes following the clear bytes in this subsample.
    pub bytes_of_protected_data: u32,
}

/// One sample's `senc` entry when its `seig` group is the multi-key form: a
/// counted list of IVs, each naming its key, then a 32-bit subsample count
/// (always present, as in the version 1 syntax) and the subsamples, each
/// naming its key.
///
/// Layout: ISO/IEC 23001-7:2016/Amd 1:2019 7.2.2 (version 1) and 7.1
/// (`aux_info_type_parameter` 1), in
/// `private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md`. The
/// amendment prints the key index in front of each IV as 8 bits
/// (`multi_subindex_IV`); every multi-key file of MPEG's conformance suite
/// carries 16, and `saiz` arithmetic confirms it
/// (`private/specs-verified/de-facto/isobmff/seig-sample-encryption-group.md`
/// section 5), so a built entry takes 16 ([`KeyIndexWidth::Wide`]); a parsed
/// one keeps the width it was read with and writes it back. An IV is as wide as the
/// `Per_Sample_IV_Size` of the key it names, so a constant-IV key contributes
/// none.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MultiKeySampleInfo {
    /// The per-sample IVs, each naming the key that protects it.
    pub ivs: Vec<KeyIv>,
    /// The clear and protected byte runs of one subsample-encrypted sample.
    pub subsamples: Vec<KeyedSubSample>,
    /// The width of the key index in front of each IV: the one this entry was
    /// read with, and the one it is written with, so a box that carries 8-bit
    /// indices is rewritten byte for byte.
    pub index_width: KeyIndexWidth,
    /// `index_width` was a guess: the box's size matched neither width. How the
    /// entry was read, not what it states, so it is left out of equality; a
    /// decryption refuses an entry with it set rather than rely on the guess.
    pub width_guessed: bool,
}

impl PartialEq for MultiKeySampleInfo {
    fn eq(&self, other: &Self) -> bool {
        self.ivs == other.ivs
            && self.subsamples == other.subsamples
            && self.index_width == other.index_width
    }
}

impl Eq for MultiKeySampleInfo {}

/// Width of the IV count of a multi-key `senc` entry.
pub(super) const MULTI_KEY_IV_COUNT_LEN: usize = 2;
/// Width of the key index in front of each subsample, and in front of each IV
/// in the form the conformance files and this crate's writer use.
pub(super) const MULTI_KEY_INDEX_LEN: usize = 2;
/// Width of the key index in front of each IV in the form Amd 1 7.2.2 prints.
pub(super) const MULTI_KEY_NARROW_INDEX_LEN: usize = 1;
/// Width of the subsample count of a multi-key `senc` entry.
pub(super) const MULTI_KEY_SUBSAMPLE_COUNT_LEN: usize = 4;
/// Whole width of one keyed subsample.
pub(super) const MULTI_KEY_SUBSAMPLE_LEN: usize = MULTI_KEY_INDEX_LEN + SENC_SUBSAMPLE_LEN;

/// Width of the key index in front of each IV of a multi-key `senc` entry
/// (the `multi_subindex_IV` of Amd 1 7.1 and 7.2.2). The held text prints 8
/// bits; every multi-key file of MPEG's conformance suite carries 16. A box
/// states neither: the reader reads the box with each width
/// and keeps the one whose entries add up to the box's own size, which is the
/// sum of the sample auxiliary information sizes `saiz` states. The subsample
/// key index is 16 bits in both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum KeyIndexWidth {
    /// 8 bits, as Amd 1 prints `multi_subindex_IV`.
    Narrow,
    /// 16 bits, as the conformance files carry it; the form a built entry
    /// takes.
    #[default]
    Wide,
}

impl KeyIndexWidth {
    /// The width's label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Narrow => "8-bit",
            Self::Wide => "16-bit",
        }
    }

    const fn len(self) -> usize {
        match self {
            Self::Narrow => MULTI_KEY_NARROW_INDEX_LEN,
            Self::Wide => MULTI_KEY_INDEX_LEN,
        }
    }
}

broadcast_core::impl_spec_display!(KeyIndexWidth);

impl MultiKeySampleInfo {
    /// Parse the entry at `offset` of a `senc` body (after `sample_count`), for
    /// a sample whose group has `keys`, with `width` bits in front of each IV;
    /// returns it and the offset after it.
    pub fn parse_at(
        bytes: &[u8],
        offset: usize,
        keys: &[SeigKey],
        width: KeyIndexWidth,
    ) -> Result<(Self, usize)> {
        let mut c = offset;
        need_in(bytes, c + MULTI_KEY_IV_COUNT_LEN, "senc multi-key IV count")?;
        let iv_count = usize::from(Reader::at(bytes, c).u16("iv_count")?);
        c += MULTI_KEY_IV_COUNT_LEN;
        let mut ivs = Vec::with_capacity(iv_count.min(keys.len()));
        for _ in 0..iv_count {
            need_in(bytes, c + width.len(), "senc multi-key IV index")?;
            let key_index = match width {
                KeyIndexWidth::Narrow => u16::from(Reader::at(bytes, c).u8("key_index")?),
                KeyIndexWidth::Wide => Reader::at(bytes, c).u16("key_index")?,
            };
            c += width.len();
            let width = usize::from(
                usize::from(key_index)
                    .checked_sub(1)
                    .and_then(|position| keys.get(position))
                    .ok_or(Error::InvalidInput(
                        "senc multi-key IV names a key its seig entry does not list",
                    ))?
                    .per_sample_iv_size(),
            );
            need_in(bytes, c + width, "senc multi-key IV")?;
            ivs.push(KeyIv {
                key_index,
                initialization_vector: bytes[c..c + width].to_vec(),
            });
            c += width;
        }
        need_in(
            bytes,
            c + MULTI_KEY_SUBSAMPLE_COUNT_LEN,
            "senc multi-key subsample_count",
        )?;
        let count = Reader::at(bytes, c).u32("subsample_count")? as usize;
        c += MULTI_KEY_SUBSAMPLE_COUNT_LEN;
        if count > bytes.len().saturating_sub(c) / MULTI_KEY_SUBSAMPLE_LEN {
            return Err(Error::InvalidInput(
                "senc multi-key subsample_count exceeds what the box can hold",
            ));
        }
        let mut subsamples = Vec::with_capacity(count);
        for _ in 0..count {
            let key_index = Reader::at(bytes, c).u16("key_index")?;
            let clear = Reader::at(bytes, c + MULTI_KEY_INDEX_LEN).u16("bytes_clear")?;
            let protected = Reader::at(bytes, c + MULTI_KEY_INDEX_LEN + SENC_SUBSAMPLE_CLEAR_LEN)
                .u32("bytes_protected")?;
            c += MULTI_KEY_SUBSAMPLE_LEN;
            subsamples.push(KeyedSubSample {
                key_index,
                bytes_of_clear_data: clear,
                bytes_of_protected_data: protected,
            });
        }
        Ok((
            Self {
                ivs,
                subsamples,
                index_width: width,
                width_guessed: false,
            },
            c,
        ))
    }

    /// The bytes [`MultiKeySampleInfo::write_into`] writes.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        let ivs: usize = self
            .ivs
            .iter()
            .map(|iv| self.index_width.len() + iv.initialization_vector.len())
            .sum();
        let subsamples =
            MULTI_KEY_SUBSAMPLE_COUNT_LEN + self.subsamples.len() * MULTI_KEY_SUBSAMPLE_LEN;
        MULTI_KEY_IV_COUNT_LEN + ivs + subsamples
    }

    /// Write the entry at `buf[offset..]`; returns the offset after it.
    pub fn write_into(&self, buf: &mut [u8], offset: usize) -> Result<usize> {
        let end = offset + self.encoded_len();
        need_out(buf, end, "multi-key senc entry")?;
        let mut c = offset;
        let iv_count = broadcast_core::len::fit_u16(self.ivs.len(), "multi-key iv_count")?;
        buf[c..c + MULTI_KEY_IV_COUNT_LEN].copy_from_slice(&iv_count.to_be_bytes());
        c += MULTI_KEY_IV_COUNT_LEN;
        for iv in &self.ivs {
            match self.index_width {
                KeyIndexWidth::Narrow => {
                    buf[c] = broadcast_core::len::fit_u8(
                        usize::from(iv.key_index),
                        "multi-key 8-bit key index",
                    )?;
                }
                KeyIndexWidth::Wide => {
                    buf[c..c + MULTI_KEY_INDEX_LEN].copy_from_slice(&iv.key_index.to_be_bytes())
                }
            }
            c += self.index_width.len();
            buf[c..c + iv.initialization_vector.len()].copy_from_slice(&iv.initialization_vector);
            c += iv.initialization_vector.len();
        }
        let count =
            broadcast_core::len::fit_u32(self.subsamples.len(), "multi-key subsample_count")?;
        buf[c..c + MULTI_KEY_SUBSAMPLE_COUNT_LEN].copy_from_slice(&count.to_be_bytes());
        c += MULTI_KEY_SUBSAMPLE_COUNT_LEN;
        for sub in &self.subsamples {
            buf[c..c + MULTI_KEY_INDEX_LEN].copy_from_slice(&sub.key_index.to_be_bytes());
            c += MULTI_KEY_INDEX_LEN;
            buf[c..c + SENC_SUBSAMPLE_CLEAR_LEN]
                .copy_from_slice(&sub.bytes_of_clear_data.to_be_bytes());
            c += SENC_SUBSAMPLE_CLEAR_LEN;
            buf[c..c + SENC_SUBSAMPLE_PROTECTED_LEN]
                .copy_from_slice(&sub.bytes_of_protected_data.to_be_bytes());
            c += SENC_SUBSAMPLE_PROTECTED_LEN;
        }
        Ok(c)
    }
}

/// `senc` version of the multi-key form: every sample's entry is a
/// [`MultiKeySampleInfo`] (ISO/IEC 23001-7:2016/Amd 1:2019 7.2.2,
/// `private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md`).
pub const SENC_VERSION_MULTI_KEY: u8 = 1;

/// The `aux_info_type_parameter` of the `saiz`/`saio` pair whose entries are
/// the multi-IV form of the sample auxiliary information (Amd 1 7.1).
pub const AUX_INFO_TYPE_PARAMETER_MULTI_KEY: u32 = 1;

/// A version 1 `senc` (ISO/IEC 23001-7:2016/Amd 1:2019 7.2.2): one
/// [`MultiKeySampleInfo`] per sample, each with its subsample count always
/// present. Read a version 1 box in place through the sample's `seig` keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyedSampleEncryptionBox {
    flags: u32,
    entries: Vec<MultiKeySampleInfo>,
}

impl KeyedSampleEncryptionBox {
    /// A box over `entries` with these FullBox flags.
    #[must_use]
    pub fn new(flags: u32, entries: Vec<MultiKeySampleInfo>) -> Self {
        Self { flags, entries }
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// One entry per sample.
    #[must_use]
    pub fn entries(&self) -> &[MultiKeySampleInfo] {
        &self.entries
    }
}

impl Serialize for KeyedSampleEncryptionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let entries: usize = self
            .entries
            .iter()
            .map(MultiKeySampleInfo::encoded_len)
            .sum();
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + SENC_SAMPLE_COUNT_LEN + entries,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "KeyedSampleEncryptionBox")?;
        let mut c = crate::box_types::write_full_box_header(
            buf,
            b"senc",
            need,
            SENC_VERSION_MULTI_KEY,
            self.flags,
            false,
        )?;
        let count = broadcast_core::len::fit_u32(self.entries.len(), "sample_count")?;
        buf[c..c + SENC_SAMPLE_COUNT_LEN].copy_from_slice(&count.to_be_bytes());
        c += SENC_SAMPLE_COUNT_LEN;
        for entry in &self.entries {
            c = entry.write_into(buf, c)?;
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
