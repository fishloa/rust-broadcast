#[cfg(feature = "hls")]
use super::psi::*;
use super::*;

/// Mux a whole [`Media`] through a fresh [`TsMuxStage`] — the bridge a unit
/// test that already holds the IR uses.
#[cfg(test)]
pub(crate) fn mux_media_with(media: &Media, psi_interval: Option<Duration>) -> Result<Vec<u8>> {
    let mut stage = TsMuxStage::new(psi_interval, u64::MAX, Duration::from_secs(10));
    let outputs = crate::collect::drive(&mut stage, media, Instant::ZERO)?;
    let mut bytes = Vec::new();
    for output in outputs {
        if let MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    Ok(bytes)
}

pub(super) fn insertion_point(pending: &VecDeque<TaggedPacket>, key: (u64, u32)) -> usize {
    let mut low = 0usize;
    let mut high = pending.len();
    while low < high {
        let middle = low + (high - low) / 2;
        let held = &pending[middle];
        if (held.order, held.track_index) <= key {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

/// Insert `packet` into `pending` after every packet with the same or an
/// earlier interleave key, keeping the sequence ordered by key with equal keys
/// in insertion order (the stable order the batch mux produces).
pub(super) fn insert_packet(
    pending: &mut VecDeque<TaggedPacket>,
    sort_key: u64,
    track_index: u32,
    packet: [u8; TS_PACKET_SIZE],
) {
    let at = insertion_point(pending, (sort_key, track_index));
    pending.insert(
        at,
        TaggedPacket {
            order: sort_key,
            track_index,
            packet,
            psi: None,
        },
    );
}

/// Insert a PSI placeholder for the snapshot `set` at `sort_key`, ordered
/// among that key's packets by `track_index` like a packet of that track.
pub(super) fn insert_psi_marker(
    pending: &mut VecDeque<TaggedPacket>,
    sort_key: u64,
    track_index: u32,
    set: u32,
) {
    let at = insertion_point(pending, (sort_key, track_index));
    pending.insert(
        at,
        TaggedPacket {
            order: sort_key,
            track_index,
            packet: [STUFFING_BYTE; TS_PACKET_SIZE],
            psi: Some(set),
        },
    );
}

/// Plan the carriable elementary streams of `specs` (PID + `stream_type` +
/// per-codec framing state), failing when no track carries a codec the TS
/// layer can represent at all.
///
/// Returns the plans in track order plus the parallel indices of the planned
/// tracks within `specs` (so a caller can select the matching samples).
pub(crate) fn plan_elementary_streams(specs: &[TrackSpec]) -> Result<(Vec<EsPlan>, Vec<usize>)> {
    let (plans, planned_idx, _) = plan_plans(specs)?;
    if plans.is_empty() {
        if let Some((codec, reason)) = specs.iter().find_map(|s| refused_codec(&s.config)) {
            return Err(Error::UnsupportedTsCodec { codec, reason });
        }
        return Err(Error::InvalidInput(concat!(
            "no track carries a TS-representable codec (AVC/HEVC/VVC/MPEG-2-video/AAC/",
            "MPEG-audio/AC-3/E-AC-3/AC-4/DTS/MPEG-H/Data)"
        )));
    }
    Ok((plans, planned_idx))
}

/// The reason a codec has no transport-stream carriage in this crate, for the
/// codecs whose absence is a decision rather than a gap in this muxer.
pub(super) fn refused_codec(config: &CodecConfig) -> Option<(&'static str, &'static str)> {
    match config {
        CodecConfig::Av1 { .. } => Some((
            "AV1",
            "its carriage is specified only by the Alliance for Open Media's draft \
             `Carriage of AV1 in MPEG-2 TS`, which is not a published final specification",
        )),
        CodecConfig::Opus { .. } => Some((
            "Opus",
            "its carriage is specified only by the Opus project's `Opus in MPEG2 Transport \
             Streams (Unfinished Draft)`, which is not a published final specification",
        )),
        CodecConfig::Vp9 { .. } => Some((
            "VP9",
            "no MPEG-2 transport stream carriage of VP9 is specified anywhere",
        )),
        CodecConfig::Flac { .. } => Some((
            "FLAC",
            "no published specification assigns FLAC a stream_type or an MPEG-2 transport \
             stream carriage",
        )),
        _ => None,
    }
}

/// [`plan_elementary_streams`] without the "nothing carriable" rejection, for
/// a caller that only announced tracks and has not fed a sample yet.
pub(super) type PlannedStreams = (Vec<EsPlan>, Vec<usize>, Vec<(TrackId, DroppedDescriptor)>);

pub(super) fn plan_plans(specs: &[TrackSpec]) -> Result<PlannedStreams> {
    plan_plans_with(specs, &mut IdAllocator::positional())
}

/// The PMT's elementary-stream entries: one per planned track, in track
/// order, then one per declared component that no planned track covers (issue
/// #5105), under [`PidPolicy::Preserve`] only. A declared component whose PID
/// a planned track already holds is covered by that track and not repeated.
/// Under [`PidPolicy::Allocate`] the list is ignored: an allocated track's PID
/// is not the source PID the component names.
pub(super) fn pmt_entries(
    plans: &[EsPlan],
    policy: PidPolicy,
    declared: &[DeclaredComponent],
) -> Result<Vec<PmtEntry>> {
    if policy != PidPolicy::Preserve {
        return Ok(plans.iter().map(PmtEntry::from_plan).collect());
    }
    // A declared component fixes its position in the PMT: a track that fills
    // it later lands in the same slot (issue #5105), so announcing it does not
    // reorder the PMT and bump `version_number`.
    let mut entries: Vec<PmtEntry> = Vec::with_capacity(plans.len().max(declared.len()));
    let mut taken = alloc::vec![false; plans.len()];
    for component in declared {
        let pid = component.elementary_pid();
        let plan_index = plans.iter().enumerate().find_map(|(i, plan)| {
            if plan.pid == pid && !taken[i] {
                Some(i)
            } else {
                None
            }
        });
        if let Some(i) = plan_index {
            taken[i] = true;
            entries.push(PmtEntry::from_plan(&plans[i]));
            continue;
        }
        let mut descriptors = Vec::new();
        merge_es_info_into(component.es_info_descriptors(), &mut descriptors)?;
        entries.push(PmtEntry {
            stream_type: component.stream_type().to_u8(),
            pid,
            descriptors,
        });
    }
    for (i, plan) in plans.iter().enumerate() {
        if !taken[i] {
            entries.push(PmtEntry::from_plan(plan));
        }
    }
    Ok(entries)
}

/// Merge a declared component's `ES_info` loop through the module's policy:
/// `CA_descriptor` denied, everything else verbatim, under the 1023-byte
/// `ES_info_length` cap (§2.4.4.9).
fn merge_es_info_into(inherited: &[u8], out: &mut Vec<u8>) -> Result<()> {
    for item in RawDescriptorLoop::new(inherited).entries() {
        let Ok(entry) = item else {
            break;
        };
        if entry.tag != DESCRIPTOR_TAG_CA {
            out.extend_from_slice(entry.raw);
        }
    }
    if out.len() > dvb_si::tables::pmt::MAX_DESCRIPTOR_LOOP_LEN {
        return Err(Error::BufferCapExceeded {
            what: "PMT ES_info descriptor loop",
            cap: dvb_si::tables::pmt::MAX_DESCRIPTOR_LOOP_LEN,
        });
    }
    Ok(())
}

/// [`plan_plans`] assigning PIDs and `stream_id`s through `ids`: a positional
/// allocator numbers the carriable tracks in order, a retaining one keeps each
/// track's identifiers for as long as the track lives.
pub(super) fn plan_plans_with(
    specs: &[TrackSpec],
    ids: &mut IdAllocator,
) -> Result<PlannedStreams> {
    let mut plans: Vec<EsPlan> = Vec::new();
    let mut planned_idx: Vec<usize> = Vec::new();
    let mut dropped: Vec<(TrackId, DroppedDescriptor)> = Vec::new();
    for (idx, spec) in specs.iter().enumerate() {
        // A data track carries the identity of the container it came from;
        // the TS muxer places only a TS elementary-stream identity. The other
        // identities are a named refusal, not a silent skip: an opaque track
        // the caller meant to carry must not vanish from the output.
        if let CodecConfig::Data { identity } = &spec.config
            && !matches!(identity, DataIdentity::Ts { .. })
        {
            return Err(Error::DataIdentityMismatch {
                track: spec.track_id,
                have: identity.name(),
                want: "ts",
            });
        }
        let Some(kind) = EsKind::from_config(&spec.config) else {
            continue; // uncarriable codec: skip, never fatal.
        };
        let (pid, stream_id) = ids.assign(spec.track_id, kind, spec.source_pid)?;
        let asc = match &spec.config {
            CodecConfig::Aac { esds, .. } => Some(esds.audio_specific_config()?),
            _ => None,
        };
        let avc_sps_pps = match &spec.config {
            CodecConfig::Avc { config, .. } => {
                let r = &config.config;
                let mut sets = Vec::new();
                for sps in &r.sps {
                    sets.push(sps.get().to_vec());
                }
                for pps in &r.pps {
                    sets.push(pps.get().to_vec());
                }
                sets
            }
            _ => Vec::new(),
        };
        let hevc_vps_sps_pps = match &spec.config {
            CodecConfig::Hevc { config, .. } => hevc_parameter_sets(&config.config),
            _ => Vec::new(),
        };
        let vvc_param_sets = match &spec.config {
            CodecConfig::Vvc { config, .. } => vvc_parameter_sets(&config.config),
            _ => Vec::new(),
        };
        // MPEG-H's ES_info descriptor is synthesized fresh from the typed
        // `mpegh3daProfileLevelIndication` field, rather than trusting a raw
        // byte loop preserved from demux (issue #579; ETSI TS 101 154
        // §4.1.8.31); [`merge_es_info_descriptors`] drops any inherited
        // duplicate of the same tag in its favour (issue #775).
        let synthesized: Vec<Vec<u8>> = match &spec.config {
            CodecConfig::MpegH { config, .. } => {
                alloc::vec![mpegh_3daudio_descriptor(
                    config.mpegh3da_profile_level_indication,
                    config.reference_channel_layout,
                )?]
            }
            CodecConfig::Ac4 { config, .. } => {
                alloc::vec![ac4_descriptor(&config.ac4_dsi)?]
            }
            // ETSI TS 101 154 V2.10.1 §4.1.8.33: the VVC_video_descriptor
            // shall be present in the PMT for stream_type 0x33, derived from
            // the SPS (H.222.0 §2.6.129–2.6.130).
            CodecConfig::Vvc { config, .. } => match vvc_video_descriptor(&config.config) {
                Some(d) => alloc::vec![d],
                None => Vec::new(),
            },
            _ => Vec::new(),
        };
        // A mapped data track's descriptor loop is on its identity, so a
        // `DataIdentityStage`-rewritten track reaches the PMT with the target
        // descriptors. A spec that carries the loop only on
        // `TrackSpec::es_info_descriptors` (the demux mirror) still works: the
        // identity's copy is preferred when it has one.
        let inherited = match &spec.config {
            CodecConfig::Data {
                identity: DataIdentity::Ts { descriptors, .. },
            } if !descriptors.is_empty() => descriptors.as_slice(),
            _ => spec.es_info_descriptors.as_slice(),
        };
        let (descriptors, dropped_tail) = merge_es_info_descriptors(inherited, &synthesized)?;
        if let Some(tail) = dropped_tail {
            dropped.push((spec.track_id, tail));
        }
        plans.push(EsPlan {
            pid,
            stream_id,
            kind,
            asc,
            avc_sps_pps,
            hevc_vps_sps_pps,
            vvc_param_sets,
            descriptors,
        });
        planned_idx.push(idx);
    }
    Ok((plans, planned_idx, dropped))
}

/// Which `stream_id` family (ISO/IEC 13818-1 Table 2-22) a track takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IdFamily {
    Video,
    Audio,
    PrivateStream1,
    Unwritten,
}

impl IdFamily {
    pub(super) fn of(kind: EsKind) -> Self {
        if kind.is_video() {
            return Self::Video;
        }
        match kind {
            EsKind::Data {
                carriage: DataCarriage::Pes,
                ..
            }
            | EsKind::Ac4 => Self::PrivateStream1,
            EsKind::Data {
                carriage: DataCarriage::Sections,
                ..
            } => Self::Unwritten,
            _ => Self::Audio,
        }
    }
}

/// One track's elementary-stream identifiers. `track` is `None` once the track
/// was removed: the PID stays spent, the `stream_id` becomes reusable.
#[derive(Debug, Clone)]
pub(super) struct IdEntry {
    track: Option<TrackId>,
    family: IdFamily,
    pid: Pid,
    stream_id: StreamId,
}

/// Hands out elementary PIDs and `stream_id`s. A retaining allocator gives a
/// track the same pair for as long as it lives and never gives a retired
/// track's PID to another stream (a receiver keys its decoder on the PID, and
/// the PID's continuity counter belongs to one stream); a positional one
/// numbers the carriable tracks of one fixed track list in order.
#[derive(Debug, Clone)]
pub(super) struct IdAllocator {
    pub(super) retain: bool,
    /// Whether a track keeps its `TrackSpec::source_pid` (issue #5105).
    pub(super) policy: PidPolicy,
    pub(super) entries: Vec<IdEntry>,
    pub(super) next_pid: u16,
    pub(super) next_video: u8,
    pub(super) next_audio: u8,
    /// Tracks whose unusable `source_pid` was reported, and the reports not
    /// yet taken by the caller.
    pub(super) source_pid_reported: Vec<TrackId>,
    pub(super) source_pid_damage: VecDeque<Damage>,
}

impl IdAllocator {
    pub(super) fn positional() -> Self {
        Self::new(false, PidPolicy::Allocate)
    }

    pub(super) fn retaining() -> Self {
        Self::new(true, PidPolicy::Allocate)
    }

    pub(super) fn new(retain: bool, policy: PidPolicy) -> Self {
        Self {
            retain,
            policy,
            entries: Vec::new(),
            next_pid: ES_PID_BASE.value(),
            next_video: 0,
            next_audio: 0,
            source_pid_reported: Vec::new(),
            source_pid_damage: VecDeque::new(),
        }
    }

    #[cfg(feature = "hls")]
    fn knows(&self, track: TrackId) -> bool {
        self.entries.iter().any(|e| e.track == Some(track))
    }

    /// `new` goes on under the identifiers of `old`.
    #[cfg(feature = "hls")]
    fn rename(&mut self, old: TrackId, new: TrackId) {
        for entry in &mut self.entries {
            if entry.track == Some(old) {
                entry.track = Some(new);
            }
        }
    }

    pub(super) fn retire(&mut self, track: TrackId) {
        for entry in &mut self.entries {
            if entry.track == Some(track) {
                entry.track = None;
            }
        }
    }

    /// Whether `pid` is a usable elementary PID: outside the reserved range
    /// (`0x0000..=0x000F`), not the PAT/PMT of this muxer and not the null PID
    /// (ISO/IEC 13818-1 §2.4.4.9 Table 2-31).
    pub(super) fn usable_es_pid(pid: Pid) -> bool {
        pid != PAT_PID && pid != PMT_PID && pid != NULL_PID && pid.value() > RESERVED_PID_MAX
    }

    /// Whether any live entry already holds `pid`.
    fn live_holds(&self, pid: Pid) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.track.is_some() && entry.pid == pid)
    }

    fn allocate_pid(&mut self) -> Result<Pid> {
        loop {
            let candidate = Pid::try_new(self.next_pid).map_err(|_| Error::PidSpaceExhausted)?;
            self.next_pid += 1;
            if Self::usable_es_pid(candidate) && !self.live_holds(candidate) {
                return Ok(candidate);
            }
        }
    }

    pub(super) fn assign(
        &mut self,
        track: TrackId,
        kind: EsKind,
        source_pid: Option<Pid>,
    ) -> Result<(Pid, StreamId)> {
        let family = IdFamily::of(kind);
        if self.retain
            && let Some(entry) = self
                .entries
                .iter()
                .find(|e| e.track == Some(track) && e.family == family)
        {
            return Ok((entry.pid, entry.stream_id));
        }
        if self.retain {
            self.retire(track);
        }
        let preserve = self.policy == PidPolicy::Preserve;
        let preserved = preserve
            .then_some(source_pid)
            .flatten()
            .filter(|&p| Self::usable_es_pid(p) && !self.live_holds(p));
        if preserve
            && source_pid.is_some()
            && preserved.is_none()
            && !self.source_pid_reported.contains(&track)
        {
            self.source_pid_reported.push(track);
            self.source_pid_damage
                .push_back(pid_not_preserved_damage(track));
        }
        let stream_id = self.stream_id(family)?;
        let pid = match preserved {
            Some(pid) => pid,
            None => self.allocate_pid()?,
        };
        self.entries.push(IdEntry {
            track: Some(track),
            family,
            pid,
            stream_id,
        });
        Ok((pid, stream_id))
    }

    /// The next `stream_id` of `family`. A family's counter is monotonic; once
    /// it is spent the lowest value no live track holds is taken again, since
    /// only the PID identifies a stream to a receiver.
    pub(super) fn stream_id(&mut self, family: IdFamily) -> Result<StreamId> {
        let (base, max, counter, name) = match family {
            IdFamily::Video => (
                STREAM_ID_VIDEO_BASE,
                MAX_VIDEO_STREAMS,
                &mut self.next_video,
                "video",
            ),
            IdFamily::Audio => (
                STREAM_ID_AUDIO_BASE,
                MAX_AUDIO_STREAMS,
                &mut self.next_audio,
                "audio",
            ),
            IdFamily::PrivateStream1 => return Ok(StreamId::new(STREAM_ID_PRIVATE_1)),
            IdFamily::Unwritten => return Ok(StreamId::new(0)),
        };
        if *counter < max {
            let id = StreamId::new(base + *counter);
            *counter += 1;
            return Ok(id);
        }
        (0..max)
            .map(|offset| StreamId::new(base + offset))
            .find(|candidate| {
                !self
                    .entries
                    .iter()
                    .any(|e| e.track.is_some() && e.family == family && e.stream_id == *candidate)
            })
            .ok_or(Error::TooManyElementaryStreams { family: name, max })
    }
}

/// Merge a track's inherited PMT `ES_info` descriptor-loop bytes with this
/// muxer's own `synthesized` descriptors, per the module doc's ES_info
/// passthrough policy (issue #775):
///
/// - `CA_descriptor` (tag [`DESCRIPTOR_TAG_CA`]) is denied — dropped
///   unconditionally.
/// - Any other inherited descriptor whose **dedup key** ([`descriptor_dedup_key`])
///   matches one of `synthesized`'s is dropped too (dedup: the synthesized
///   copy — grounded in the current [`CodecConfig`] — is kept instead, once,
///   further down). For every tag except [`DESCRIPTOR_TAG_EXTENSION`] (`0x3F`)
///   the key is the tag alone; for `0x3F` it is `(0x3F, extension_descriptor_tag)`
///   (issue #775 follow-up, R4) — `extension_descriptor` is an umbrella tag
///   under which unrelated post-2013 registrations (MPEG-H's own
///   `MPEGH_3dAudio_descriptor` among them) each pick their own second-level
///   `extension_descriptor_tag` (ISO/IEC 13818-1 Table 2-45), so two `0x3F`
///   descriptors sharing only the outer tag are not duplicates and keying on
///   `0x3F` alone would wrongly collapse a second, unrelated synthesized (or
///   inherited) extension onto this one.
/// - Every other inherited descriptor passes through, in source order.
/// - `synthesized` is then appended.
///
/// The malformed tail of an inherited `ES_info` descriptor loop, in offsets
/// within that loop (not within the input): where the walk stopped and how
/// many bytes it left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DroppedDescriptor {
    pub(super) offset: usize,
    pub(super) len: usize,
}

/// Merge the inherited loop with the synthesized descriptors and return the
/// merged bytes plus the dropped tail, if the inherited loop ended with an
/// incomplete descriptor.
///
/// A malformed inherited loop is walked only up to its last complete descriptor, mirroring the demux
/// side's own defensive TLV walk (`ts_demux::Codec::refine_with_descriptors`).
///
/// Returns [`Error::BufferCapExceeded`] — naming the 1023-byte `ES_info_length`
/// cap (§2.4.4.9) — if the merged loop would overflow it, rather than
/// silently truncating into a malformed PMT.
pub(super) fn merge_es_info_descriptors(
    inherited: &[u8],
    synthesized: &[Vec<u8>],
) -> Result<(Vec<u8>, Option<DroppedDescriptor>)> {
    let synthesized_keys: Vec<(u8, Option<u8>)> = synthesized
        .iter()
        .filter_map(|d| {
            let tag = *d.first()?;
            // A descriptor's body starts after `tag`(1) + `length`(1).
            Some(descriptor_dedup_key(tag, d.get(2..).unwrap_or(&[])))
        })
        .collect();

    let mut dropped = None;
    let mut out = Vec::with_capacity(inherited.len() + total_param_len(synthesized));
    for item in RawDescriptorLoop::new(inherited).entries() {
        let entry = match item {
            Ok(entry) => entry,
            Err(err) => {
                let offset = match err {
                    mpeg_ts::Error::DescriptorBodyTruncated { offset, .. }
                    | mpeg_ts::Error::DescriptorHeaderTruncated { offset, .. } => offset,
                    _ => inherited.len(),
                };
                dropped = Some(DroppedDescriptor {
                    offset,
                    len: inherited.len().saturating_sub(offset),
                });
                break;
            }
        };
        let key = descriptor_dedup_key(entry.tag, entry.body);
        if entry.tag != DESCRIPTOR_TAG_CA && !synthesized_keys.contains(&key) {
            out.extend_from_slice(entry.raw);
        }
    }
    for d in synthesized {
        out.extend_from_slice(d);
    }

    if out.len() > dvb_si::tables::pmt::MAX_DESCRIPTOR_LOOP_LEN {
        return Err(Error::BufferCapExceeded {
            what: "PMT ES_info descriptor loop",
            cap: dvb_si::tables::pmt::MAX_DESCRIPTOR_LOOP_LEN,
        });
    }
    Ok((out, dropped))
}

/// Whether a private data stream's carriage puts a PTS on every PES, judged
/// from its ES_info descriptors:
/// - VBI and teletext (`VBI_data_descriptor`, `VBI_teletext_descriptor`,
///   `teletext_descriptor`): ETSI EN 301 775 §4.3, a VBI PES "always carries
///   a PTS" (`private/specs-verified/dvb/dvb-vbi/vbi.md`);
/// - SMPTE ST 2038 ANC data: an `anc_data_descriptor` preceded by a
///   `registration_descriptor` with `format_identifier` "VANC", as §4.1.3
///   requires; its PES header has `PTS_DTS_flags` '10'
///   (`private/specs-verified/smpte/st291/st_2038.md` §4.1.2, §4.1.3, Table 2);
///   without the registration, tag 0xC4 is someone else's private tag;
/// - DVB-TTML subtitles (`TTML_subtitling_descriptor`): ETSI EN 303 560
///   §5.2.2.2.1 Table 15
///   (`private/specs-verified/dvb/dvb-si/descriptors/en_303_560/15-pes-header-constraints-for-carriage-of-dvb-ttml-subtitles-in-a-pes.md`);
/// - Dolby Vision (`DOVI_video_stream_descriptor`): §4.3, "A PTS value shall
///   be present in every PES header"
///   (`private/specs-verified/dolby/vision/dolby-vision-streams-in-mpeg2-ts-v1.2.md`);
/// - DVB bitmap subtitles (`subtitling_descriptor`): ETSI EN 300 743 §5.1.2,
///   "Each PES header shall carry a PTS"
///   (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/02-pes-packet-carriage.md`).
pub(super) fn data_requires_pts(descriptors: &[u8]) -> bool {
    use dvb_si::descriptors::extension::{ExtensionBodyDef, TtmlSubtitling};
    let mut vanc_registered = false;
    for entry in RawDescriptorLoop::new(descriptors)
        .entries()
        .map_while(core::result::Result::ok)
    {
        let required = match entry.tag {
            dvb_si::descriptors::vbi_data::TAG
            | dvb_si::descriptors::vbi_teletext::TAG
            | dvb_si::descriptors::teletext::TAG
            | dvb_si::descriptors::dovi_video_stream::TAG
            | dvb_si::descriptors::subtitling::TAG => true,
            dvb_si::descriptors::registration::TAG => {
                vanc_registered |= entry.body.starts_with(&st291::VANC_FORMAT_IDENTIFIER_BYTES);
                false
            }
            st291::ANC_DATA_DESCRIPTOR_TAG => vanc_registered,
            dvb_si::descriptors::extension::TAG => {
                entry.body.first() == Some(&<TtmlSubtitling as ExtensionBodyDef>::TAG_EXTENSION)
            }
            _ => false,
        };
        if required {
            return true;
        }
    }
    false
}

/// The dedup key [`merge_es_info_descriptors`] compares an inherited
/// descriptor's tag against a synthesized one's (issue #775 follow-up, R4).
///
/// For every tag except [`DESCRIPTOR_TAG_EXTENSION`] (`extension_descriptor`,
/// `0x3F`, ISO/IEC 13818-1 Table 2-45) the tag alone identifies what the
/// descriptor is, so the key is `(tag, None)`. `0x3F` is different: it is an
/// umbrella under which independent post-2013 registrations each choose their
/// own second-level `extension_descriptor_tag` — the first body byte — so two
/// `0x3F` descriptors are the same registration only if that second-level tag
/// also matches; the key is `(0x3F, Some(extension_descriptor_tag))`. A `0x3F`
/// descriptor with an empty body (malformed: no `extension_descriptor_tag` on
/// the wire) keys as `(0x3F, None)`, matching only another equally-malformed
/// `0x3F` entry, never a well-formed one — this dedup is a same-registration
/// check, not a byte-for-byte one, and an absent tag cannot be shown to be the
/// same registration as a present one.
pub(super) fn descriptor_dedup_key(tag: u8, body: &[u8]) -> (u8, Option<u8>) {
    if tag == DESCRIPTOR_TAG_EXTENSION {
        (tag, body.first().copied())
    } else {
        (tag, None)
    }
}

/// Collect a HEVC `hvcC` record's parameter-set NALs in AU order — VPS, then
/// SPS, then PPS (ITU-T H.265 §7.4.2.1) — flattening [`HEVCDecoderConfigurationRecord::arrays`]
/// (which may list the three types in any order, one array per type). Used to
/// prepend missing parameter sets to a keyframe TS access unit (issue #627).
pub(super) fn vvc_parameter_sets(
    record: &isobmff::vvc_config::VvcDecoderConfigurationRecord,
) -> Vec<Vec<u8>> {
    let mut sets: Vec<(u8, &Vec<u8>)> = Vec::new();
    for array in &record.arrays {
        if (VVC_NAL_OPI..=VVC_NAL_PPS).contains(&array.nal_unit_type) {
            for nalu in &array.nalus {
                sets.push((array.nal_unit_type, nalu));
            }
        }
    }
    sets.sort_by_key(|(kind, _)| *kind);
    sets.into_iter().map(|(_, nal)| nal.clone()).collect()
}

/// The AC-4 descriptor (EN 300 468 V1.20.1 §D.7, `descriptor_tag_extension`
/// 0x15) carrying the track's `ac4_dsi()` as the `ac4_toc` run, so a receiver
/// or a demuxer recovers the stream's configuration from the PMT. The
/// `ac4_config_flag` fields (channel mode, dialogue enhancement) are left
/// absent: the IR does not carry them.
pub(super) fn ac4_descriptor(dsi: &[u8]) -> Result<Vec<u8>> {
    use broadcast_core::Serialize as _;
    use dvb_si::descriptors::extension::{Ac4, ExtensionBody, ExtensionDescriptor};

    let body = Ac4::new(false, true, None, None, Some(dsi), &[]);
    let descriptor = ExtensionDescriptor {
        tag_extension: <Ac4 as dvb_si::descriptors::extension::ExtensionBodyDef>::TAG_EXTENSION,
        body: ExtensionBody::Ac4(body),
    };
    descriptor
        .try_to_bytes()
        .map_err(|_| Error::InvalidInput("AC-4 descriptor does not encode"))
}

pub(super) fn hevc_parameter_sets(
    record: &isobmff::hevc_config::HEVCDecoderConfigurationRecord,
) -> Vec<Vec<u8>> {
    let mut vps = Vec::new();
    let mut sps = Vec::new();
    let mut pps = Vec::new();
    for array in &record.arrays {
        let bucket = match array.nal_unit_type {
            HEVC_NAL_VPS => &mut vps,
            HEVC_SPS_NUT => &mut sps,
            HEVC_NAL_PPS => &mut pps,
            _ => continue,
        };
        for nalu in &array.nalus {
            bucket.push(nalu.get().to_vec());
        }
    }
    vps.into_iter().chain(sps).chain(pps).collect()
}

/// Mux one more segment of a continuing stream: each track's first sample is
/// stamped at decode time `base_dts_ticks[track_idx]` (in that track's own
/// timescale) and every later one at the running sum of the previous samples'
/// durations, while the transport-stream continuity counters
/// (`continuity_counter`, ISO/IEC 13818-1 §2.4.3.3) continue from `cc` and its
/// updated state is left in `cc` for the next call.
///
/// The classic-HLS segmenter uses this so each segment's PES timestamps continue
/// the previous segment's timeline: concatenating the segments then yields one
/// monotonically increasing DTS/PTS timeline, so a demuxer recovers each sample's
/// original duration (DTS delta) — including across segment boundaries — instead
/// of seeing the clock reset to 0 at each segment. The shared [`TsContinuity`]
/// does the same for the `continuity_counter`, which would otherwise restart at
/// 0 on every PID at each boundary (TR 101 290 indicator 1.4).
///
/// A segmenter that emits one TS per segment — the classic-HLS path
/// ([`crate::ts_hls`]) — must pass the *same* [`TsContinuity`] to every segment:
/// HLS media segments without an `#EXT-X-DISCONTINUITY` between them form one
/// continuous transport stream, so a client concatenating them sees a CC jump
/// on every PID at each boundary otherwise (TR 101 290 indicator 1.4), and this
/// crate's own [`StreamingTsDemux`](crate::StreamingTsDemux) reports `InputDegraded` on it.
#[cfg(feature = "hls")]
pub(crate) fn mux_tracks_at_continuing(
    specs: &[TrackSpec],
    samples: &[&[Sample]],
    base_dts_ticks: &[u64],
    cc: &mut TsContinuity,
    state: &mut HlsMuxState,
    max_pcr_fill: Duration,
) -> Result<(Vec<u8>, u64)> {
    debug_assert_eq!(specs.len(), base_dts_ticks.len());
    let times: Vec<Vec<i64>> = samples
        .iter()
        .zip(base_dts_ticks)
        .map(|(ss, &base)| {
            let mut t = i64::try_from(base).unwrap_or(i64::MAX);
            ss.iter()
                .enumerate()
                .map(|(i, s)| {
                    let now = t;
                    let step = match s.timing.and_then(|t| t.duration()) {
                        Some(duration) => i64::from(duration),
                        None => {
                            let here = s.timing.and_then(|t| t.dts());
                            let next = ss
                                .get(i + 1)
                                .and_then(|next| next.timing.and_then(|t| t.dts()));
                            match (here, next) {
                                (Some(here), Some(next)) => crate::one_behind::one_behind_span(
                                    i128::from(here),
                                    i128::from(next),
                                )
                                .unwrap_or(crate::one_behind::SATURATED_SAMPLE_DURATION)
                                .into(),
                                _ => 0,
                            }
                        }
                    };
                    t = t.saturating_add(step);
                    now
                })
                .collect()
        })
        .collect();
    let times: Vec<&[i64]> = times.iter().map(Vec::as_slice).collect();
    mux_tracks_timed_with_cc(
        specs,
        samples,
        &times,
        cc,
        state,
        &mut PsiState::new(None),
        fill_limit_ticks(max_pcr_fill),
    )
}

/// PAT/PMT scheduling state threaded through [`mux_tracks_timed_with_cc`]
/// calls: the repetition interval, whether the leading PSI was already
/// written, and the media time (interleave key) the next repeat is due.
#[cfg(feature = "hls")]
#[derive(Debug, Clone)]
pub(super) struct PsiState {
    interval_ticks: Option<u64>,
    started: bool,
    due: Option<u64>,
}

#[cfg(feature = "hls")]
impl PsiState {
    pub(super) fn new(interval_ticks: Option<u64>) -> Self {
        Self {
            interval_ticks,
            started: false,
            due: None,
        }
    }
}

/// Per-stream state the classic TS-HLS path owns across segments (issue
/// #5105): the elementary-PID policy, the declared PMT components, and the
/// source-PID preservation reports already made and not yet taken.
#[cfg(feature = "hls")]
#[derive(Debug)]
pub(crate) struct HlsMuxState {
    pub(crate) pid_policy: PidPolicy,
    pub(crate) declared_components: Vec<DeclaredComponent>,
    pub(crate) pid_reported: Vec<TrackId>,
    pub(crate) pid_damage: VecDeque<Damage>,
    /// The PIDs given out under [`PidPolicy::Allocate`], so a track keeps its
    /// own when another one goes.
    ids: IdAllocator,
    /// Tracks that are gone and whose PID the next one of their codec takes.
    retired: Vec<TrackSpec>,
}

#[cfg(feature = "hls")]
impl HlsMuxState {
    pub(crate) fn rename(&mut self, old: TrackId, new: TrackId) {
        self.ids.rename(old, new);
    }

    /// The track is no longer in the stream.
    pub(crate) fn retire(&mut self, spec: TrackSpec) {
        self.retired.push(spec);
    }

    /// A track that joins the stream takes the PID of one of its codec that is
    /// gone, so a source that keeps changing its tracks does not use up the
    /// PIDs.
    pub(crate) fn succeed(&mut self, spec: &TrackSpec) {
        let codec = core::mem::discriminant(&spec.config);
        let same_id = self
            .retired
            .iter()
            .position(|r| r.track_id == spec.track_id);
        if self.ids.knows(spec.track_id) && same_id.is_none() {
            return;
        }
        let free = same_id.or_else(|| {
            let mut retired = self.retired.iter();
            retired.position(|r| core::mem::discriminant(&r.config) == codec)
        });
        if let Some(free) = free {
            let gone = self.retired.remove(free);
            self.ids.rename(gone.track_id, spec.track_id);
        }
    }
}

#[cfg(feature = "hls")]
impl Default for HlsMuxState {
    fn default() -> Self {
        Self {
            pid_policy: PidPolicy::Allocate,
            declared_components: Vec::new(),
            pid_reported: Vec::new(),
            pid_damage: VecDeque::new(),
            ids: IdAllocator::retaining(),
            retired: Vec::new(),
        }
    }
}

/// Per-PID transport-stream continuity-counter state
/// (`continuity_counter`, ISO/IEC 13818-1 §2.4.3.3), carried across successive
/// `mux_tracks_at_continuing` calls so a multi-segment output is one
/// continuous transport stream.
///
/// A PID is identified by its 13-bit value; the counter is the value the *next*
/// payload-bearing packet on that PID must carry. PSI PIDs (`PAT_PID` /
/// `PMT_PID`) are included.
///
/// Any change to the set of elementary streams (a different track list) between
/// calls is fine: a PID that did not exist before starts at 0, and one that is
/// gone is simply never used again.
#[derive(Debug, Default, Clone)]
pub struct TsContinuity {
    /// Indexed by PID (`0..=0x1FFF`); `None` until the PID's first payload.
    counters: Vec<Option<u8>>,
    /// The last PMT written through this state, for `version_number` tracking.
    pmt: Option<PmtRecord>,
}

/// The PMT most recently emitted: its content built at version 0 (the change
/// key) and the `version_number` it was written with.
#[derive(Debug, Clone)]
pub(super) struct PmtRecord {
    pmt_at_v0: Vec<u8>,
    version: u8,
}

impl TsContinuity {
    /// A fresh state: every PID's next packet carries CC 0.
    pub fn new() -> Self {
        Self::default()
    }

    /// The CC the next payload-bearing packet on `pid` must carry.
    pub(super) fn next_for(&self, pid: Pid) -> u8 {
        self.counters
            .get(usize::from(pid.value()))
            .copied()
            .flatten()
            .unwrap_or(0)
    }

    /// The PMT `version_number` for a section whose version-0 rendering is
    /// `pmt_at_v0`: unchanged content keeps the previous version, changed
    /// content increments it modulo 32 (§2.4.4.9), and the first PMT is 0.
    pub(super) fn pmt_version_for(&mut self, pmt_at_v0: Vec<u8>) -> u8 {
        let version = match &self.pmt {
            None => 0,
            Some(prev) if prev.pmt_at_v0 == pmt_at_v0 => prev.version,
            Some(prev) => (prev.version + 1) % SECTION_VERSION_MODULUS,
        };
        self.pmt = Some(PmtRecord { pmt_at_v0, version });
        version
    }

    /// Set the counter the next payload-bearing packet on `pid` must carry.
    pub(super) fn set_next_for(&mut self, pid: Pid, cc: u8) {
        let idx = usize::from(pid.value());
        if self.counters.len() <= idx {
            self.counters.resize(idx + 1, None);
        }
        self.counters[idx] = Some(cc & CC_MASK);
    }
}

#[cfg(feature = "hls")]
pub(super) fn emit_psi_pair(
    out: &mut Vec<u8>,
    pat: &[u8],
    pmt: &[u8],
    pat_cc: &mut u8,
    pmt_cc: &mut u8,
) {
    for (pid, section, cc) in [(PAT_PID, pat, pat_cc), (PMT_PID, pmt, pmt_cc)] {
        for packet in packetise_section(pid, section, *cc) {
            *cc = ContinuityCounter::from_wire_masked(packet[CC_OFFSET])
                .next()
                .value();
            out.extend_from_slice(&packet);
        }
    }
}

/// The shared body of [`mux_tracks`] and [`mux_tracks_at_continuing`], threading a
/// [`TsContinuity`] across calls. `dts_ticks[i][j]` is the decode time of
/// `samples[i][j]` in `tracks[i]`'s timescale, relative to the stream's origin
/// (negative values clamp to the origin).
#[cfg(feature = "hls")]
pub(super) fn mux_tracks_timed_with_cc(
    specs: &[TrackSpec],
    samples: &[&[Sample]],
    dts_ticks: &[&[i64]],
    continuity: &mut TsContinuity,
    state: &mut HlsMuxState,
    psi: &mut PsiState,
    max_pcr_fill_ticks: u64,
) -> Result<(Vec<u8>, u64)> {
    let psi_interval_ticks = psi.interval_ticks;
    debug_assert_eq!(specs.len(), samples.len());
    debug_assert_eq!(specs.len(), dts_ticks.len());

    // ── 1. Plan the elementary streams (PID + stream_type + framing) ──
    let mut preserving = IdAllocator::new(false, state.pid_policy);
    let ids = match state.pid_policy {
        PidPolicy::Allocate => &mut state.ids,
        PidPolicy::Preserve => &mut preserving,
    };
    let (plans, planned_idx, _) = plan_plans_with(specs, ids)?;
    if plans.is_empty() {
        if let Some((codec, reason)) = specs.iter().find_map(|s| refused_codec(&s.config)) {
            return Err(Error::UnsupportedTsCodec { codec, reason });
        }
        return Err(Error::InvalidInput(concat!(
            "no track carries a TS-representable codec (AVC/HEVC/VVC/MPEG-2-video/AAC/",
            "MPEG-audio/AC-3/E-AC-3/AC-4/DTS/MPEG-H/Data)"
        )));
    }
    while let Some(damage) = ids.source_pid_damage.pop_front() {
        let track = damage.location().track();
        if track.is_none_or(|t| !state.pid_reported.contains(&t)) {
            if let Some(t) = track {
                state.pid_reported.push(t);
            }
            state.pid_damage.push_back(damage);
        }
    }

    // PCR PID (§2.4.3.4 / §2.4.2.2): the first video ES; else the first
    // *continuous* audio ES (its PES packets arrive at the codec frame rate —
    // ≤ 100 ms apart — so a PCR anchored to it meets the repetition bound);
    // else the first non-section-carried ES (a section-carried Data stream is
    // packetised without an adaptation field at all — issue #576 — so it can
    // never itself carry the PCR); else (only if every ES is section-carried)
    // the first ES regardless.
    //
    // An opaque PES-carried `Data` stream (DVB subtitles / teletext) must not be
    // chosen while any audio ES exists: its PES packets appear only when a
    // subtitle event does, seconds apart, far beyond the §2.4.2.2 100 ms bound
    // (TR 101 290 indicator 2.3), and decoders lose clock lock (audit r05-W20).
    let pcr_pid = plans
        .iter()
        .find(|p| p.kind.is_video())
        .or_else(|| plans.iter().find(|p| p.kind.is_continuous_audio()))
        .or_else(|| plans.iter().find(|p| !p.kind.is_section_carried()))
        .map(|p| p.pid)
        .unwrap_or(plans[0].pid);

    // ── 2. Build the PSI (PAT + PMT) and packetise it first (PUSI order) ──
    let mut out: Vec<u8> = Vec::new();
    let pat = build_pat_section(PMT_PID)?;
    let entries = pmt_entries(&plans, state.pid_policy, &state.declared_components)?;
    let pmt_v0 = build_pmt_section_entries(pcr_pid, &entries, 0)?;
    let pmt_version = continuity.pmt_version_for(pmt_v0.clone());
    let pmt = if pmt_version == 0 {
        pmt_v0
    } else {
        build_pmt_section_entries(pcr_pid, &entries, pmt_version)?
    };
    let mut pat_cc = continuity.next_for(PAT_PID);
    let mut pmt_cc = continuity.next_for(PMT_PID);
    // A continuing stream (`PsiState::started`) already wrote its leading PSI
    // in an earlier call; only the periodic repeats below apply.
    if !psi.started {
        emit_psi_pair(&mut out, &pat, &pmt, &mut pat_cc, &mut pmt_cc);
        continuity.set_next_for(PAT_PID, pat_cc);
        continuity.set_next_for(PMT_PID, pmt_cc);
    }

    // ── 3. Elementary-stream PES → TS packets, tagged by DTS ──
    // Base DTS = PCR_LEAD_TICKS so the first PCR (DTS − lead) is non-negative.
    // Sized from the sample bytes (a PES packet adds a header, and adaptation
    // stuffing fills the last packet, hence the per-sample slack) so the vector
    // does not repeatedly double-and-copy its way up to the whole output
    // (audit r05-O4). A hint only: an under-estimate just grows as before.
    let packet_hint: usize = planned_idx
        .iter()
        .map(|&i| {
            samples[i]
                .iter()
                .map(|s| s.data.len() / TS_PAYLOAD_CAPACITY + PACKETS_PER_SAMPLE_SLACK)
                .sum::<usize>()
        })
        .sum();
    let mut tagged: Vec<TaggedPacket> = Vec::with_capacity(packet_hint);
    let mut pcr_stamps: Vec<u64> = Vec::new();
    let mut pcr_gap_breaks: u64 = 0;
    let mut pes: Vec<u8> = Vec::new();
    for (plan, &track_idx) in plans.iter().zip(&planned_idx) {
        let ts_scale = specs[track_idx].timescale;
        // Interleave keys only ever grow within one track, so the global sort
        // never reorders a track's own packets (issue #576).
        let mut last_key: u64 = 0;
        // The CC this PID's next packet carries, read from (and, after each
        // sample, written back to) the cross-call continuity state (§2.4.3.3).
        let mut cc: u8 = continuity.next_for(plan.pid);
        // Section-carried Data samples are already whole PSI/private
        // sections (issue #576) — packetised directly, never PES-wrapped.
        // The packetiser's own continuity_counter (independent of `cc`
        // above, which only tracks the PES path) persists across samples.
        let mut section_packetiser =
            SectionPacketiser::with_continuity(plan.pid, ContinuityCounter::from_wire_masked(cc));
        for (sample, &dts_local) in samples[track_idx].iter().zip(dts_ticks[track_idx]) {
            let dts_ticks_local = dts_local.max(0) as u64;
            let dts90 = rescale(dts_ticks_local, ts_scale) + PCR_LEAD_TICKS;
            // The interleave key is NOT wrapped at the 33-bit field (§2.4.3.7)
            // the way `dts90` is, so a long track's own packets never reorder
            // against each other past the wrap point.
            let sort_key = rescale_for_ordering(dts_ticks_local, ts_scale).max(last_key);
            last_key = sort_key;

            if plan.kind.is_section_carried() {
                for pkt in section_packetiser.packetise(&[&sample.data[..]]) {
                    tagged.push(TaggedPacket {
                        order: sort_key,
                        track_index: track_idx as u32,
                        packet: pkt,
                        psi: None,
                    });
                }
            } else {
                // media plane step 2c: `composition_offset()` derives PTS−DTS
                // from the sample's own absolute `dts`/`pts` when both are
                // known (§0 invariant), falling back to `0` — identical to
                // the old stored field's value for every real (non-`None`)
                // sample this muxer ever sees.
                let pts_local =
                    dts_local.max(0) + i64::from(sample.composition_offset()?.unwrap_or(0));
                let pts90 = rescale_signed(pts_local, ts_scale) + PCR_LEAD_TICKS;
                let es_payload = build_es_payload(plan, sample)?;
                let carry_pcr = plan.pid == pcr_pid;
                let gap_over = carry_pcr
                    && pcr_stamps.last().is_some_and(|&previous| {
                        sort_key.saturating_sub(previous) > max_pcr_fill_ticks
                    });
                pcr_gap_breaks += u64::from(gap_over);
                build_pes_bytes(plan, &es_payload, Some((pts90, dts90)), &mut pes)?;
                packetise_pes(
                    &pes,
                    &PesPacketing {
                        plan,
                        dts90,
                        carry_pcr,
                        discontinuity: gap_over,
                        random_access: plan.kind == EsKind::Ac4 && sample.flags.is_sync,
                        sort_key,
                    },
                    &mut cc,
                    &mut tagged,
                )?;
                if carry_pcr {
                    pcr_stamps.push(sort_key);
                }
            }
        }
        // Hand the PID's next CC to the cross-call state (§2.4.3.3). A
        // section-carried PID's packets come from the packetiser's own counter;
        // a PES PID's from `cc`, which `packetise_pes` advanced.
        let next_cc = if plan.kind.is_section_carried() {
            section_packetiser.continuity_counter().value()
        } else {
            cc
        };
        continuity.set_next_for(plan.pid, next_cc);
    }

    // ── 4. Fill PCR gaps on the PCR PID with PCR-only packets ──
    // §2.4.2.2 bounds the interval between two consecutive PCRs to 100 ms
    // (TR 101 290 indicator 2.3 flags a repeat beyond 40 ms as an error, so that
    // is the interval this muxer targets). A sparse PCR PID — a low-bitrate
    // audio ES, or a stream whose only audio is a few frames apart — would
    // otherwise leave decoders without a clock reference between its PES
    // packets. A PCR-only packet carries an adaptation field with the PCR and
    // *no* payload, so it adds no data to the elementary stream.
    emit_pcr_only_packets(pcr_pid, &mut pcr_stamps, max_pcr_fill_ticks, &mut tagged);

    // ── 5. Interleave ES packets by decode order (stable) and append ──
    tagged.sort_by_key(|t| t.order);
    // Repeat PAT + PMT every `psi_interval_ticks` of media time (the sort key is
    // the 90 kHz decode time) so the stream can be joined at any packet-aligned
    // offset (TR 101 290 indicators 1.3/1.5). A repeat lands on a key change,
    // i.e. between samples' packet runs, never inside a PES packet. The leading
    // PSI above counts as the first occurrence. Each repeat re-packetises the
    // same sections with the running per-PID continuity counter.
    let mut psi_due = match (psi_interval_ticks, tagged.first()) {
        // A continuing stream carries its schedule across calls; a fresh one
        // counts the leading PSI as the first occurrence.
        (Some(_), Some(_)) if psi.due.is_some() => psi.due,
        (Some(iv), Some(first)) => Some(first.order.saturating_add(iv)),
        _ => None,
    };
    let mut prev_at: Option<u64> = None;
    // Room for the repeats too (a section needs its pointer_field byte, hence
    // the +1), so they never trigger a double-and-copy regrowth of `out`.
    let psi_repeats = match (psi_interval_ticks, tagged.first(), tagged.last()) {
        (Some(iv), Some(first), Some(last)) => {
            usize::try_from((last.order - first.order) / iv).unwrap_or(0) + 1
        }
        _ => 0,
    };
    let psi_repeat_bytes = (pat.len() + 1).div_ceil(TS_PAYLOAD_CAPACITY) * TS_PACKET_SIZE
        + (pmt.len() + 1).div_ceil(TS_PAYLOAD_CAPACITY) * TS_PACKET_SIZE;
    out.reserve_exact(tagged.len() * TS_PACKET_SIZE + psi_repeats * psi_repeat_bytes);
    for t in &tagged {
        if let (Some(due), Some(iv)) = (psi_due, psi_interval_ticks)
            && t.order >= due
            && prev_at != Some(t.order)
        {
            emit_psi_pair(&mut out, &pat, &pmt, &mut pat_cc, &mut pmt_cc);
            // Next repeat one interval after this one (catching up if a long
            // gap in the media skipped several).
            psi_due = Some(t.order.saturating_add(iv));
        }
        prev_at = Some(t.order);
        out.extend_from_slice(&t.packet);
    }
    continuity.set_next_for(PAT_PID, pat_cc);
    continuity.set_next_for(PMT_PID, pmt_cc);
    psi.started = true;
    psi.due = psi_due.or(psi.due);

    debug_assert_eq!(out.len() % TS_PACKET_SIZE, 0);
    Ok((out, pcr_gap_breaks))
}

#[cfg(all(test, feature = "hls"))]
mod hls_pid_tests {
    use super::*;

    fn audio(id: u32) -> TrackSpec {
        let media = crate::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"));
        let mut tracks = media.expect("demux").tracks.into_iter();
        let track = tracks.find(|t| t.spec.config.audio_sample_rate().is_some());
        let mut spec = track.expect("audio").spec;
        spec.track_id = TrackId::new(id);
        spec
    }

    fn pid(state: &mut HlsMuxState, id: u32) -> Pid {
        let (plans, ..) = plan_plans_with(&[audio(id)], &mut state.ids).expect("a plan");
        plans[0].pid
    }

    /// Of two tracks that went, the one that comes back has its own PID again,
    /// and a new one takes what is left.
    #[test]
    fn a_track_that_comes_back_has_its_own_pid() {
        let mut state = HlsMuxState::default();
        let (one, two) = (pid(&mut state, 1), pid(&mut state, 2));
        assert_ne!(one, two);
        state.retire(audio(1));
        state.retire(audio(2));
        state.succeed(&audio(2));
        assert_eq!(pid(&mut state, 2), two);
        state.succeed(&audio(3));
        assert_eq!(pid(&mut state, 3), one);
    }
}
