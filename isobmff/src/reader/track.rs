use super::*;


/// Total order over two heads: the configured primary key, ties broken by
/// `moov` track order.
pub(super) fn compare_samples(
    order: SampleOrder,
    sample: &SampleRef,
    timescale: Timescale,
    track_index: usize,
    other: &SampleRef,
    other_timescale: Timescale,
    other_track_index: usize,
) -> Ordering {
    let primary = match order {
        SampleOrder::DecodeTime => {
            let left = u128::from(sample.decode_time) * u128::from(other_timescale.get());
            let right = u128::from(other.decode_time) * u128::from(timescale.get());
            left.cmp(&right)
        }
        SampleOrder::File => sample.offset.cmp(&other.offset),
    };
    primary.then_with(|| track_index.cmp(&other_track_index))
}

/// One past the sample's last byte.
pub(super) fn extent(sample: &SampleRef) -> u64 {
    sample.offset.saturating_add(u64::from(sample.size))
}

/// One-based `stsd` entry a sample uses when neither its `tfhd` nor its
/// `trex` names one (ISO/IEC 14496-12:2026 §8.8.7.1).
pub(super) const DEFAULT_DESCRIPTION_INDEX: u32 = 1;

/// Resolve a track's CENC defaults from the `sinf` of its sample entries,
/// with the `seig` sample groups of its `stbl` (ISO/IEC 23001-7): key rotation
/// is carried per sample, never decrypted here.
pub(super) fn track_crypto(trak: &TrackBox, raw: &[RawEntry]) -> Result<Option<TrackCrypto>> {
    let mut tenc = None;
    let mut protected = false;
    for entry in raw {
        let Some(sinf) = sinf_of_sample_entry(&entry.body) else {
            continue;
        };
        let parsed = crate::cenc::ProtectionSchemeInfoBox::parse(sinf)?;
        protected |= parsed.scheme_type.as_ref().is_some_and(|scheme| {
            broadcast_core::cenc::CencScheme::from_four_cc(&scheme.scheme_type).is_some()
        });
        if let Some(found) = parsed
            .scheme_info
            .as_ref()
            .and_then(|info| info.tenc.clone())
        {
            tenc = Some(found);
            break;
        }
    }
    if tenc.is_none() && !protected {
        return Ok(None);
    }
    let groups = match sample_table(trak) {
        Some(stbl) => crate::sample_table::stbl_key_groups(stbl)?,
        None => None,
    };
    Ok(Some(TrackCrypto { tenc, groups }))
}

/// One fragment sample's `senc` entry and `seig` group entry.
pub(super) type FragmentSampleCrypto = (
    Option<SampleAux>,
    Option<alloc::sync::Arc<SampleEncryptionGroupEntry>>,
);

/// One `traf`'s per-sample CENC auxiliary information, from its `senc` box
/// (Common Encryption, de facto), and the `seig` group entry of each sample, one
/// pair per sample of the track fragment.
///
/// A sample's IV width is its `seig` group's `Per_Sample_IV_Size`, else the
/// track's `tenc.default_per_sample_iv_size` (§12.2), the same rule the
/// decrypt path uses. A constant-IV track has no `senc` and yields no
/// per-sample data, and an unprotected track yields none either.
pub(super) fn fragment_aux(
    traf: &TrackFragmentBox,
    crypto: Option<&TrackCrypto>,
    count: usize,
) -> Result<(Vec<FragmentSampleCrypto>, bool)> {
    let Some(crypto) = crypto else {
        return Ok((
            core::iter::repeat_with(|| (None, None))
                .take(count)
                .collect(),
            true,
        ));
    };
    let fragment_groups =
        crate::seig::KeyGroups::from_bodies(traf.order.iter().filter_map(|child| match child {
            TrafChild::Opaque(opaque) => Some((opaque.box_type, opaque.data.as_slice())),
            _ => None,
        }))?;
    let mut groups = Vec::with_capacity(count);
    for sample in 0..count {
        let sample = u32::try_from(sample)
            .map_err(|_| Error::InvalidInput("fragment sample count leaves 32 bits"))?;
        groups.push(
            crate::seig::fragment_entry_for(
                sample,
                fragment_groups.as_ref(),
                crypto.groups.as_ref(),
            )?
            .cloned(),
        );
    }
    let senc = traf.order.iter().find_map(|child| match child {
        TrafChild::Opaque(opaque) if opaque.box_type == crate::cenc::SENC => Some(opaque),
        _ => None,
    });
    let Some(senc) = senc else {
        return Ok((
            groups.into_iter().map(|group| (None, group)).collect(),
            true,
        ));
    };
    let data = &senc.data;
    if data.len() < FULLBOX_EXTRA_SIZE {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                FULLBOX_EXTRA_SIZE,
                data.len(),
                "senc header",
            ),
        ));
    }
    let version_and_flags =
        broadcast_core::wire::Reader::at(data, 0).u32("senc version and flags")?;
    let flags = version_and_flags & crate::box_types::FULLBOX_FLAGS_MASK;
    let default_iv = crypto.default_iv_size();
    let layouts: Vec<crate::cenc::SencLayout<'_>> = groups
        .iter()
        .map(|group| {
            crate::cenc::SencLayout::of(
                group.as_deref(),
                default_iv,
                crate::cenc::KeyIndexWidth::Wide,
            )
        })
        .collect();
    let aux = crate::cenc::read_aux_entries(&data[FULLBOX_EXTRA_SIZE..], flags, &layouts)?;
    let (parsed, width_settled) = (aux.entries, aux.width_settled);
    if parsed.len() < count {
        return Err(Error::InvalidInput(
            "senc has fewer entries than the fragment's samples",
        ));
    }
    Ok((
        parsed
            .into_iter()
            .zip(groups)
            .map(|(mut aux, group)| {
                aux.encryption_group = group.clone();
                (Some(aux), group)
            })
            .collect(),
        width_settled,
    ))
}

/// The track-description facts that live in `mdia`, `trak` and the track's
/// `udta`, gathered once so both track-info builders agree.
#[derive(Default)]
pub(super) struct TrackDescription {
    pub(super)     extended_language: Option<crate::track_desc::ExtendedLanguageBox>,
    pub(super)     track_groups: Option<crate::track_desc::TrackGroupBox>,
    pub(super)     kinds: Vec<crate::track_desc::KindBox>,
    pub(super)     labels: Vec<crate::audio_boxes::LabelBox>,
    pub(super)     loudness: Option<crate::audio_boxes::LoudnessBox>,
    pub(super)     track_selection: Option<crate::track_desc::TrackSelectionBox>,
    pub(super)     media_header: Option<crate::init_segment::MediaInformationHeader>,
    pub(super)     subtracks: Vec<crate::track_desc::SubTrackBox>,
    pub(super)     hint_information: Option<crate::hint::HintInformationBox>,
    pub(super)     hint_statistics: Option<crate::hint::HintStatisticsBox>,
}

/// The track's decoder pre-roll from its `roll`/`prol` sample group (§10.1).
///
/// A description only applies when the sibling `sbgp` maps at least one sample
/// to it (a description index is one-based; zero means no group).
pub(super) fn track_pre_roll(trak: &TrackBox) -> Option<u32> {
    let stbl = sample_table(trak)?;
    let mut group: Option<(u32, u32)> = None;
    for child in &stbl.children {
        let StblChild::Opaque(bytes) = child else {
            continue;
        };
        if bytes.len() < BOX_HEADER_MIN_SIZE
            || &bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != b"sgpd"
        {
            continue;
        }
        if let Ok(sgpd) = SampleGroupDescriptionBox::parse(bytes.as_slice())
            && let Some(samples) = sgpd
                .entries
                .first()
                .and_then(|entry| entry.pre_roll_samples())
        {
            group = Some((sgpd.grouping_type, samples));
            break;
        }
    }
    let (grouping_type, samples) = group?;
    for child in &stbl.children {
        let StblChild::Opaque(bytes) = child else {
            continue;
        };
        if bytes.len() < BOX_HEADER_MIN_SIZE
            || &bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != b"sbgp"
        {
            continue;
        }
        if let Ok(sbgp) = SampleToGroupBox::parse(bytes.as_slice())
            && sbgp.grouping_type == grouping_type
            && sbgp
                .entries
                .iter()
                .any(|entry| entry.group_description_index > 0)
        {
            return Some(samples);
        }
    }
    None
}

/// Attach each track's iTunes gapless facts.
///
/// A per-track item always applies to its own track. A movie-level item is
/// only unambiguous when the file carries one audio track; with several, it is
/// left unapplied rather than guessed at.
pub(super) fn apply_itunsmpb(tracks: &mut [TrackInfo], metadata: &crate::metadata::MovieMetadata) {
    let movie_item = metadata.movie.itunsmpb();
    let audio: Vec<TrackId> = tracks
        .iter()
        .filter(|track| &track.handler == b"soun")
        .map(|track| track.track_id)
        .collect();
    for track in tracks.iter_mut() {
        let own = metadata
            .tracks
            .iter()
            .find(|(id, _)| *id == track.track_id)
            .and_then(|(_, metadata)| metadata.itunsmpb());
        let from_movie = if audio.len() == 1 && audio[0] == track.track_id {
            movie_item.clone()
        } else {
            None
        };
        track.itunsmpb = own.or(from_movie);
    }
}

pub(super) fn track_description(trak: &TrackBox, limits: &Limits) -> TrackDescription {
    use crate::metadata::UdtaChild;
    let mut out = TrackDescription {
        extended_language: trak.mdia.as_ref().and_then(|mdia| mdia.elng.clone()),
        media_header: trak
            .mdia
            .as_ref()
            .and_then(|mdia| mdia.minf.as_ref())
            .and_then(|minf| minf.media_header()),
        track_groups: trak.trgr.clone(),
        ..TrackDescription::default()
    };
    let udta = trak
        .opaque
        .iter()
        .find(|child| child.box_type == crate::metadata::udta::UDTA)
        .and_then(|child| crate::metadata::Udta::parse_body(&child.data, limits).ok());
    if let Some(udta) = udta {
        for child in udta.children {
            match child {
                UdtaChild::Kind(kind) => out.kinds.push(kind),
                UdtaChild::Label(label) => out.labels.push(label),
                UdtaChild::Loudness(loudness) => out.loudness = Some(loudness),
                UdtaChild::TrackSelection(selection) => out.track_selection = Some(selection),
                UdtaChild::SubTrack(subtrack) => out.subtracks.push(subtrack),
                UdtaChild::HintInformation(hint) => out.hint_information = Some(*hint),
                UdtaChild::HintStatistics(statistics) => out.hint_statistics = Some(*statistics),
                _ => {}
            }
        }
    }
    out
}

pub(super) fn build_track_info(
    trak: &TrackBox,
    raw: Vec<RawEntry>,
    registry: Option<&crate::registry::BoxRegistry>,
    limits: &Limits,
) -> Result<TrackInfo> {
    let mdia: &MediaBox = trak
        .mdia
        .as_ref()
        .ok_or(Error::UnexpectedBox { expected: "mdia" })?;
    let mdhd = mdia
        .mdhd
        .as_ref()
        .ok_or(Error::UnexpectedBox { expected: "mdhd" })?;
    let hdlr = mdia
        .hdlr
        .as_ref()
        .ok_or(Error::UnexpectedBox { expected: "hdlr" })?;
    let stsd = mdia
        .minf
        .as_ref()
        .and_then(|minf| minf.stbl.as_ref())
        .and_then(sample_description);
    let mut entries = Vec::with_capacity(raw.len());
    for (index, raw) in raw.into_iter().enumerate() {
        let typed = stsd
            .and_then(|box_| box_.entries.get(index))
            .cloned()
            .and_then(|entry| match entry {
                SampleEntryVariant::Unknown(_) => None,
                known => Some(known),
            });
        // A known four-CC whose `stsd` body failed to parse is kept raw: parse
        // the entry again to recover both its typed form and, when it still
        // fails, the parser's own message for the abandon reason.
        let mut error = None;
        let typed = match typed {
            Some(typed) => Some(typed),
            None => match sample_entry_variant(&raw.body) {
                Ok(SampleEntryVariant::Unknown(_)) => None,
                Ok(known) => Some(known),
                Err(err) => {
                    error = Some(err.to_string());
                    None
                }
            },
        };
        let registered = match registry {
            Some(registry) => registry.parse(Some(STSD), &raw.body, limits)?,
            None => None,
        };
        entries.push(SampleEntryInfo {
            fourcc: raw.fourcc,
            body: raw.body,
            typed,
            error,
            registered,
        });
    }
    let references = match trak.track_references()? {
        Some(reference) => reference.references,
        None => Vec::new(),
    };
    let edits = match trak.edts.as_ref().and_then(|edts| edts.elst.as_ref()) {
        Some(elst) => elst.entries.clone(),
        None => Vec::new(),
    };
    let tapt = trak
        .opaque
        .iter()
        .find(|b| b.box_type == crate::quicktime::aperture::TAPT)
        .and_then(|b| crate::quicktime::TrackApertureModeDimensionsBox::parse_body(&b.data).ok());
    let preload = trak
        .opaque
        .iter()
        .find(|b| b.box_type == crate::quicktime::preload::LOAD)
        .and_then(|b| crate::quicktime::PreloadBox::parse_body(&b.data).ok());
    let desc = track_description(trak, limits);
    Ok(TrackInfo {
        track_id: trak.tkhd.track_id,
        handler: hdlr.handler_type,
        timescale: mdhd.timescale.ok_or_else(zero_timescale)?,
        duration: mdhd.duration,
        header: trak.tkhd.clone(),
        references,
        edits,
        entries,
        tapt,
        preload,
        extended_language: desc.extended_language,
        track_groups: desc.track_groups,
        kinds: desc.kinds,
        labels: desc.labels,
        loudness: desc.loudness,
        track_selection: desc.track_selection,
        media_header: desc.media_header,
        subtracks: desc.subtracks,
        pre_roll: track_pre_roll(trak),
        itunsmpb: None,
        hint_information: desc.hint_information,
        hint_statistics: desc.hint_statistics,
        encryption_groups: Vec::new(),
    })
}

/// One track's `stbl` box, from the supplied `moov` bytes.
pub(super) fn track_stbl<'a>(moov: &'a [u8], track_index: usize, limits: &Limits) -> Result<Option<&'a [u8]>> {
    track_minf_child(moov, track_index, b"stbl", limits)
}

/// One track's `dref` box (`minf`/`dinf`/`dref`), bytes in `moov`.
pub(super) fn track_dref<'a>(moov: &'a [u8], track_index: usize, limits: &Limits) -> Result<Option<&'a [u8]>> {
    let Some(dinf) = track_minf_child(moov, track_index, b"dinf", limits)? else {
        return Ok(None);
    };
    child(parse_box(dinf)?.0.body, b"dref", STSD_DEPTH, limits)
}

/// One child of a track's `minf`, bytes in `moov`.
pub(super) fn track_minf_child<'a>(
    moov: &'a [u8],
    track_index: usize,
    fourcc: &[u8; BOX_TYPE_SIZE],
    limits: &Limits,
) -> Result<Option<&'a [u8]>> {
    let movie = parse_box(moov)?.0;
    let Some(trak) = nth_child(movie.body, b"trak", track_index, TRAK_DEPTH, limits)? else {
        return Ok(None);
    };
    let trak_body = parse_box(trak)?.0.body;
    let Some(mdia) = child(trak_body, b"mdia", MDIA_DEPTH, limits)? else {
        return Ok(None);
    };
    let mdia_body = parse_box(mdia)?.0.body;
    let Some(minf) = child(mdia_body, b"minf", MINF_DEPTH, limits)? else {
        return Ok(None);
    };
    let minf_body = parse_box(minf)?.0.body;
    child(minf_body, fourcc, STBL_DEPTH, limits)
}

/// The byte range of one track's `trak` box, for a report that names it.
pub(super) fn trak_range(
    moov: &[u8],
    track_index: usize,
    limits: &Limits,
    base_offset: u64,
) -> Option<ByteRange> {
    let movie = parse_box(moov).ok()?.0;
    let trak = nth_child(movie.body, b"trak", track_index, TRAK_DEPTH, limits).ok()??;
    let base = moov.as_ptr() as usize;
    let delta = (trak.as_ptr() as usize).checked_sub(base)?;
    Some(ByteRange::new(
        base_offset.saturating_add(u64::try_from(delta).unwrap_or(u64::MAX)),
        u64::try_from(trak.len()).unwrap_or(u64::MAX),
    ))
}

/// The byte range of one track's `stbl` box, for a report that names it.
pub(super) fn stbl_range(
    moov: &[u8],
    track_index: usize,
    limits: &Limits,
    base_offset: u64,
) -> Option<ByteRange> {
    range_in(
        moov,
        track_stbl(moov, track_index, limits).ok()??,
        base_offset,
    )
}

/// The byte range of one track's `dref` box, for a report that names it.
pub(super) fn dref_range(
    moov: &[u8],
    track_index: usize,
    limits: &Limits,
    base_offset: u64,
) -> Option<ByteRange> {
    range_in(
        moov,
        track_dref(moov, track_index, limits).ok()??,
        base_offset,
    )
}

/// Where `inner`, a slice of `moov`, lies in the file.
pub(super) fn range_in(moov: &[u8], inner: &[u8], base_offset: u64) -> Option<ByteRange> {
    let base = moov.as_ptr() as usize;
    let delta = (inner.as_ptr() as usize).checked_sub(base)?;
    Some(ByteRange::new(
        base_offset.saturating_add(u64::try_from(delta).unwrap_or(u64::MAX)),
        u64::try_from(inner.len()).unwrap_or(u64::MAX),
    ))
}

/// The bytes a `stsd` entry is carried as. An entry that states more than the
/// table holds (or runs to the end with `size == 0`) is carried with an
/// explicit `size` equal to the bytes actually present and its `usertype`
/// kept, so the carried bytes walk cleanly as one box: `size == 0` is legal
/// only for a last top-level box (ISO/IEC 14496-12:2026 §4.2), never inside
/// `stsd`. Nothing is dropped; the overrun is reported separately.
pub(super) fn carried_entry(item: &BoxItem<'_>) -> Vec<u8> {
    let fits = item.header.size != 0
        && usize::try_from(item.header.size).is_ok_and(|declared| declared <= item.bytes.len());
    if fits {
        return item.bytes.to_vec();
    }
    let tail = item
        .bytes
        .get(item.header.header_size()..)
        .unwrap_or_default();
    let usertype = item.header.usertype.as_ref().map_or(&[][..], |u| &u[..]);
    let compact = BOX_HEADER_MIN_SIZE + usertype.len() + tail.len();
    let total = crate::box_types::box_len(compact);
    let mut out = alloc::vec![0u8; total];
    let Ok(written) =
        crate::box_types::write_box_header(&mut out, &item.header.box_type.get(), total)
    else {
        return item.bytes.to_vec();
    };
    out[written..written + usertype.len()].copy_from_slice(usertype);
    out[written + usertype.len()..].copy_from_slice(tail);
    out
}

pub(super) fn raw_stsd_entries(
    moov: &[u8],
    track_index: usize,
    limits: &Limits,
    base_offset: u64,
) -> Result<Vec<RawEntry>> {
    let Some(stbl) = track_stbl(moov, track_index, limits)? else {
        return Ok(Vec::new());
    };
    let stbl_body = parse_box(stbl)?.0.body;
    let stsd = child(stbl_body, b"stsd", STSD_DEPTH, limits)?
        .ok_or(Error::UnexpectedBox { expected: "stsd" })?;
    let stsd_body = parse_box(stsd)?.0.body;
    let count = usize::try_from(
        broadcast_core::wire::Reader::at(stsd_body, STSD_ENTRY_COUNT_OFFSET)
            .u32("stsd entry_count")?,
    )
    .unwrap_or(usize::MAX);
    let entries_start = STSD_ENTRY_COUNT_OFFSET + core::mem::size_of::<u32>();
    let entries = stsd_body.get(entries_start..).unwrap_or(&[]);
    let base = moov.as_ptr() as usize;
    let mut out = Vec::new();
    for item in BoxIter::clamped(entries).take(count) {
        let Ok(item) = item else {
            break;
        };
        let offset = base_offset
            .saturating_add(u64::try_from(item.bytes.as_ptr() as usize - base).unwrap_or(u64::MAX));
        out.push(RawEntry {
            fourcc: item.four_cc(),
            body: carried_entry(&item),
            offset,
        });
    }
    Ok(out)
}

pub(super) fn child<'a>(
    body: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    depth: u32,
    limits: &Limits,
) -> Result<Option<&'a [u8]>> {
    check_depth(depth, limits)?;
    for item in BoxIter::new(body) {
        let item = item?;
        if item.header.box_type.is(fourcc) {
            return Ok(Some(item.bytes));
        }
    }
    Ok(None)
}

pub(super) fn nth_child<'a>(
    body: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    index: usize,
    depth: u32,
    limits: &Limits,
) -> Result<Option<&'a [u8]>> {
    check_depth(depth, limits)?;
    let mut seen = 0usize;
    for item in BoxIter::new(body) {
        let item = item?;
        if item.header.box_type.is(fourcc) {
            if seen == index {
                return Ok(Some(item.bytes));
            }
            seen += 1;
        }
    }
    Ok(None)
}

pub(super) fn check_depth(depth: u32, limits: &Limits) -> Result<()> {
    if depth > limits.max_depth {
        return Err(Error::limit_exceeded(
            "box tree depth",
            u64::from(limits.max_depth),
            u64::from(depth),
        ));
    }
    Ok(())
}

/// Four-CC of the sample description box.
pub(super) const STSD: [u8; BOX_TYPE_SIZE] = *b"stsd";
