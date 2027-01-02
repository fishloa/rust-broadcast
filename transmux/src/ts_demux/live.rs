use super::*;
/// Apply one access unit to an already-live track, emitting whatever
/// [`DemuxEvent::Sample`]s it resolves.
///
/// `provenance` is the track's PID sidecar, stamped on any
/// [`DemuxEvent::DisplayChanged`] raised for this access unit. `display` is
/// the display state decided for it by [`LiveTrack::display`] (after that
/// tracker has advanced), which its `Sample` carries.
pub(super) fn push_live_au(
    live: &mut LiveTrack,
    data: &bytes::Bytes,
    pts_uw: i128,
    dts_uw: i128,
    dts_source: DtsSource,
    provenance: EventProvenance,
    display: Option<Arc<DisplayInfo>>,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    (|| -> Result<()> {
        let track_id = live.track_id;
        let live_damaged = live.damaged_au;
        match &mut live.kind {
            LiveKind::Video {
                pending,
                last_duration,
                codec,
                paff,
            } => {
                use broadcast_bitstream::slice_header::AvcPicture;
                // The events this access unit raises travel with its own slot and
                // are pushed immediately before its Sample (design §6.5). A PAFF
                // second field merges into the first field's slot below, so its
                // events are carried over into that slot.
                let raised = PendingDisplayEvents {
                    config: live.pending_config.take(),
                    display: live.display.take(),
                };
                let (bytes, is_sync) = video_sample_bytes(*codec, data);
                let mut this_field = None;
                if *codec == VideoCodec::H264
                    && let AvcPicture::Field(second) = paff.params.classify_au(data)
                {
                    if let (Some(first), Some(p)) = (paff.first_field, pending.as_mut())
                        && first.pairs_with(&second)
                        && (0..=MAX_FIELD_PAIR_DTS_TICKS).contains(&(dts_uw - p.dts_uw))
                    {
                        // Second field of a complementary pair: one sample, the
                        // first field's timestamps; drop its AUD (one AU = one AUD).
                        let raised = PendingDisplayEvents {
                            config: p.pending_events.config.take().or(raised.config),
                            display: p.pending_events.display.take().or(raised.display),
                        };
                        let second = annexb_to_length_prefixed_no_aud(data);
                        let mut merged = Vec::with_capacity(p.data.len() + second.len());
                        merged.extend_from_slice(&p.data);
                        merged.extend_from_slice(&second);
                        p.data = merged.into();
                        p.damaged |= live_damaged;
                        p.pending_events = raised;
                        paff.first_field = None;
                        return Ok(());
                    }
                    this_field = Some(second);
                }
                paff.first_field = this_field;
                advance_one_behind(
                    pending,
                    last_duration,
                    OneBehindAu {
                        data: bytes,
                        is_sync,
                        damaged: live_damaged,
                        pts_uw,
                        dts_uw,
                        dts_source,
                        display,
                        pending_events: raised,
                    },
                    false,
                    track_id,
                    provenance,
                    events,
                );
            }
            LiveKind::Data { .. }
                if matches!(dts_source, DtsSource::Unanchored | DtsSource::Interpolated) =>
            {
                // A data access unit whose PES carried no stamp (a padding PES
                // or an unstamped private PES) is delivered untimed, as a
                // section is. Ahead of the PID's first stamp the placeholder
                // was 0, read as a time tens of thousands of seconds before
                // the media (broadcast-client #4859); after it, the stamp
                // carried forward was the previous unit's (an opaque data
                // stream has no frame period), a time the source never gave
                // this unit (#5035).
                let mut sample = Sample::new(data.clone(), None, None, None, true)?;
                sample.flags = sample.flags.with_damaged(live_damaged);
                events.push_back(DemuxEvent::Sample { track_id, sample });
            }
            LiveKind::Data { last_wire_dts_uw } => {
                let dts = to_ticks(dts_uw);
                let pts = to_ticks(pts_uw);
                let stepped_back_from = last_wire_dts_uw
                    .filter(|&last_wire| dts_source == DtsSource::Wire && dts_uw < last_wire);
                if let Some(last_wire) = stepped_back_from {
                    report_timeline_break(track_id, last_wire, dts_uw, provenance, events);
                }
                if matches!(dts_source, DtsSource::Wire | DtsSource::TrackLocal) {
                    *last_wire_dts_uw = Some(dts_uw);
                }
                events.push_back(DemuxEvent::Sample {
                    track_id,
                    sample: Sample {
                        data: data.clone(),
                        timing: Some(crate::ir::SampleTiming::timed(dts, pts)),
                        flags: SampleFlags::new(true).with_damaged(live_damaged),
                        provenance: Some(ts_provenance(dts, pts)),
                        display,
                        protection: None,
                        trim: crate::ir::SampleTrim::NONE,
                    },
                });
            }
            LiveKind::Audio {
                sample_rate,
                kind,
                anchor,
                ..
            } => {
                // Sticky: the announced config says whether dependents exist, and
                // `emit_audio_au` also sets it on seeing one (a track promoted from
                // an unverified first frame announces no dependent substream).
                anchor.hold_final_au |= eac3_has_dependent_substreams(&live.config);
                let first_new = events.len();
                emit_audio_au(
                    kind,
                    *sample_rate,
                    anchor,
                    data,
                    pts_uw,
                    dts_uw,
                    track_id,
                    provenance,
                    events,
                )?;
                if live_damaged {
                    for event in events.iter_mut().skip(first_new) {
                        if let DemuxEvent::Sample { sample, .. } = event {
                            sample.flags = sample.flags.with_damaged(true);
                        }
                    }
                }
            }
            LiveKind::MpegH {
                pending,
                last_duration,
            } => {
                let is_sync = find_mpegh3da_config(data).is_some();
                advance_one_behind(
                    pending,
                    last_duration,
                    OneBehindAu {
                        data: data.clone(),
                        is_sync,
                        damaged: live_damaged,
                        pts_uw,
                        dts_uw,
                        dts_source,
                        display,
                        pending_events: PendingDisplayEvents::default(),
                    },
                    true,
                    track_id,
                    provenance,
                    events,
                );
            }
            LiveKind::Section => {
                // Sections carry no timestamp at all (`pts_uw`/`dts_uw` are dummy
                // zeros from `on_completed_section`, never read here) — emit
                // immediately, no lookahead, and never fabricate a dts/pts/duration.
                events.push_back(DemuxEvent::Sample {
                    track_id,
                    sample: Sample::new(data.clone(), None, None, None, true)?,
                });
            }
        }
        Ok(())
    })()
}

/// Track a live track's in-band codec-configuration **content**, access unit by
/// access unit, returning the new config when that content actually changes
/// (r04-W51).
///
/// "The content a decoder configuration would contain" — never the framing, and
/// never a single access unit's view of it:
///
/// * **AVC/HEVC**: the parameter sets themselves. A probe over *one* access
///   unit cannot see an SPS that arrived in an earlier one, and encoders
///   routinely split SPS and PPS across access units (and put both in the
///   first). Each set is therefore remembered as it appears — VPS, SPS and PPS
///   tracked separately — and the event fires only when one of them actually
///   changes value, or one goes from absent to present. That also makes an
///   identical repeat (the common case: the same SPS+PPS in every keyframe)
///   emit nothing.
/// * **AAC**: the `AudioSpecificConfig` the ADTS header implies — its
///   `audioObjectType`, `samplingFrequencyIndex` and `channelConfiguration`
///   only (ISO/IEC 14496-3 §1.6.2.1). The *raw* ADTS header must never be
///   compared: it also carries the 13-bit `aac_frame_length`, which differs on
///   every single frame, so comparing it reported a config change for
///   practically every AAC access unit.
/// * **Anything else** (no in-band config): `None` — MPEG-2 video's config is
///   only geometry and opaque data's comes from the PMT, so a change cannot be
///   seen here. Those keep their original config, exactly as documented.
pub(super) fn reprobe_if_config_changed(
    stream: &mut StreamState,
    live: &mut LiveTrack,
    data: &[u8],
    findings: &mut broadcast_bitstream::Findings,
) -> Option<(CodecConfig, Timescale)> {
    let changed = match stream.codec {
        Codec::H264 | Codec::Hevc => {
            observe_parameter_sets(stream.codec, data, &mut live.parameter_sets)
        }
        Codec::Aac => {
            let (_, hdr) = counted_scan(data, |scan| find_sync::<AdtsSync>(data, scan))?;
            // Serializing an ADTS-derived config cannot fail (no `trailing`,
            // buffer sized by `serialized_len`); degrade to "no observation"
            // rather than carry an `unwrap` in library code.
            let asc = AudioSpecificConfig::from_adts_header(&hdr)
                .try_to_bytes()
                .ok()?;
            if live.config_header.as_deref() == Some(asc.as_slice()) {
                false
            } else {
                live.config_header = Some(asc);
                true
            }
        }
        _ => return None,
    };
    if !changed {
        return None;
    }
    // A fresh probe recovers the new config with the same code path the first
    // one used. For AVC/HEVC the probe needs the parameter sets, which may be
    // spread over several access units, so it is fed the accumulated set: the
    // probe's own accumulation is seeded from the track's, and this access
    // unit's copies are appended.
    let descriptors = stream.descriptors.clone();
    let mut probe = initial_probe(stream.codec);
    seed_probe_parameter_sets(&mut probe, &live.parameter_sets);
    let recovered = finalize_probe(stream.codec, &descriptors, &mut probe, data, findings);
    let (config, timescale, _kind) = recovered?;
    Some((config, timescale))
}

/// The [`NalCodec`] of a video [`Codec`] whose parameter sets are validated.
pub(super) fn nal_codec_of(codec: Codec) -> NalCodec {
    match codec {
        Codec::Hevc => NalCodec::Hevc,
        _ => NalCodec::Avc,
    }
}

/// Count the parameter-set NALs in `data` that look like one (header type
/// SPS/PPS, or VPS/SPS/PPS for HEVC) but fail
/// [`parameter_set_is_valid`](broadcast_bitstream::nal::parameter_set_is_valid).
pub(super) fn count_invalid_parameter_sets(codec: Codec, data: &[u8]) -> usize {
    match codec {
        Codec::H264 | Codec::Hevc => {
            broadcast_bitstream::annexb::parameter_sets(nal_codec_of(codec), data).invalid_count()
        }
        _ => 0,
    }
}

/// The parameter sets a track has seen, each remembered separately so an
/// SPS/PPS split across access units still compares as a whole (r04-W51).
#[derive(Default, Clone)]
pub(super) struct ParameterSets {
    pub(super) vps: ParamSlot,
    pub(super) sps: ParamSlot,
    pub(super) pps: ParamSlot,
}

/// Upper bound on distinct PPS ids remembered: `pic_parameter_set_id` is in
/// the range 0 to 255 for H.264 (ITU-T H.264 clause 7.4.2.2,
/// `private/specs/itu_t_h264_avc.pdf`) and 0 to 63 for H.265 (ITU-T H.265
/// clause 7.4.3.3, `private/specs/itu_t_h265_hevc.pdf`), so a conformant
/// stream never names more than 256 distinct ids; it only bounds a hostile
/// one.
pub(super) const MAX_SEEN_PARAMETER_SETS: usize = 256;

/// One parameter-set type's state: the NAL the track's config is built from
/// (`current`) and, for PPS, the content last announced for each id (`by_id`).
///
/// Encoders routinely carry several PPS ids at once — orf1 cycles three
/// (issue #1166) — and re-send them in a rotating order. A single "last seen"
/// slot compared against each arrival reads every rotation step as a change
/// (A, B, A, B, ...). The PPS is therefore keyed by its
/// `pic_parameter_set_id` (the first syntax element of H.264 §7.3.2.2 and
/// H.265 §7.3.2.3.1): re-sending an id with the **same** bytes is never a
/// change, however the ids interleave; an id announced for the first time, or
/// re-announced with **different** bytes, is. The latter makes A -> B -> A on
/// one id (an encoder switching settings and back) a change at *every* switch
/// — a "never seen before" test misses the return to an already-seen A
/// (issue #1186). SPS/VPS do not rotate and use [`ParamSlot::record_current`].
#[derive(Default, Clone)]
pub(super) struct ParamSlot {
    pub(super) current: Option<Vec<u8>>,
    pub(super) by_id: Vec<(u64, Vec<u8>)>,
}

impl ParamSlot {
    /// Fold in one NAL of a type that does **not** rotate (SPS, VPS): any
    /// difference from the current set is a change, so switching A -> B -> A
    /// (a resolution change and back) is reported at every switch.
    pub(super) fn record_current(&mut self, bytes: &[u8]) -> bool {
        if self.current.as_deref() == Some(bytes) {
            return false;
        }
        self.current = Some(bytes.to_vec());
        true
    }

    /// Fold in one PPS announced for `id`; `true` if that id is new or its
    /// bytes changed (it then becomes the `current` set the config is built
    /// from).
    pub(super) fn record_pps(&mut self, id: u64, bytes: &[u8]) -> bool {
        match self.by_id.iter_mut().find(|(i, _)| *i == id) {
            Some((_, known)) if known.as_slice() == bytes => return false,
            Some((_, known)) => *known = bytes.to_vec(),
            None => {
                if self.by_id.len() >= MAX_SEEN_PARAMETER_SETS {
                    self.by_id.remove(0);
                }
                self.by_id.push((id, bytes.to_vec()));
            }
        }
        self.current = Some(bytes.to_vec());
        true
    }
}

/// A PPS NAL's rotation slot: its `pic_parameter_set_id` (H.264) or
/// `pps_pic_parameter_set_id` (H.265), widened for the slot table. `u64::MAX`
/// when it does not decode, so a damaged PPS still compares by its bytes as
/// one slot.
///
/// The slot key of a PPS: the whole `pic_parameter_set_id`, which a damaged
/// stream may code above the legal range, and `u64::MAX` when it does not
/// decode.
pub(super) fn pps_id(codec: Codec, nal: &[u8]) -> u64 {
    broadcast_bitstream::nal::pps_pic_parameter_set_id(nal_codec_of(codec), nal).unwrap_or(u64::MAX)
}

impl ParameterSets {
    /// Fold in `data`'s parameter sets, reporting whether any of them
    /// **changed**: a NAL whose bytes this track has never carried before
    /// (a set that was absent and is now present, a new id, or a replaced
    /// one). A NAL already seen — which is what an encoder repeating its
    /// headers on every keyframe, in any rotation of its PPS/SPS ids, produces
    /// — is not a change.
    pub(super) fn observe(&mut self, codec: Codec, data: &[u8]) -> bool {
        if !matches!(codec, Codec::H264 | Codec::Hevc) {
            return false;
        }
        let found = broadcast_bitstream::annexb::parameter_sets(nal_codec_of(codec), data);
        let mut changed = false;
        for nal in found.vps() {
            changed |= self.vps.record_current(nal);
        }
        for nal in found.sps() {
            changed |= self.sps.record_current(nal);
        }
        for nal in found.pps() {
            changed |= self.pps.record_pps(pps_id(codec, nal), nal);
        }
        changed
    }
}

/// Record `data`'s parameter sets on `sets`, returning whether any changed.
pub(super) fn observe_parameter_sets(codec: Codec, data: &[u8], sets: &mut ParameterSets) -> bool {
    sets.observe(codec, data)
}

/// Harvest parameter sets from a damaged H.264/H.265 access unit: count the
/// invalid ones as `InputDegraded` and, while the track is still probing,
/// resolve its config from the valid sets so a lossy start does not wait for
/// the next access unit (issue G1). Damaged slice data is never delivered.
pub(super) fn harvest_damaged_au(
    stream: &mut StreamState,
    pid: Pid,
    data: &[u8],
    events: &mut VecDeque<DemuxEvent>,
) {
    if !matches!(stream.codec, Codec::H264 | Codec::Hevc) {
        return;
    }
    // A parameter set from a damaged access unit may only seed a track
    // that is still at its very first access unit: a stray damaged fragment
    // later in a stream must not promote a phantom track.
    if stream.probe_aus > 0 || stream.backlog_bytes > 0 {
        return;
    }
    let Ok((pes, _)) = PesPacket::parse_unit(data) else {
        return;
    };
    if pes.payload.is_empty() {
        return;
    }
    let data = pes.payload;

    let track_id = match &stream.track {
        Some(TrackState::Live(live)) => Some(live.track_id),
        _ => None,
    };
    for _ in 0..count_invalid_parameter_sets(stream.codec, data) {
        report_degradation(
            events,
            track_id,
            stream.media_time(),
            InputDegradation::InvalidParameterSet,
            EventProvenance {
                pid: Some(pid),
                packet_index: None,
                program_number: None,
            },
        );
    }
    // Only probing tracks benefit; live tracks are left untouched.
    if !matches!(stream.track, Some(TrackState::Probing { .. })) {
        return;
    }

    let descriptors = stream.descriptors.clone();
    let Some(track) = stream.track.take() else {
        stream.track = None;
        return;
    };
    let new_track = match track {
        TrackState::Probing { mut probe, backlog } => {
            let mut findings = broadcast_bitstream::Findings::new();
            let resolved =
                finalize_probe(stream.codec, &descriptors, &mut probe, data, &mut findings);
            report_parse_findings(events, findings, stream.pes_start_offset, None, None);
            match resolved {
                Some((config, timescale, kind)) => {
                    stream.damaged_promotion = true;
                    TrackState::Parked(Box::new(ParkedTrack {
                        config,
                        timescale,
                        kind,
                        backlog,
                    }))
                }
                None => TrackState::Probing { probe, backlog },
            }
        }
        other => other,
    };
    stream.track = Some(new_track);
}

/// Seed a fresh [`ConfigProbe`] with parameter sets already known for the
/// track, so a re-probe of a single access unit is not blind to an SPS that
/// arrived in an earlier one (r04-W51).
pub(super) fn seed_probe_parameter_sets(probe: &mut ConfigProbe, sets: &ParameterSets) {
    match probe {
        ConfigProbe::H264 { sps, pps } => {
            sps.clone_from(&sets.sps.current);
            pps.clone_from(&sets.pps.current);
        }
        ConfigProbe::Hevc { vps, sps, pps, .. } => {
            vps.clone_from(&sets.vps.current);
            sps.clone_from(&sets.sps.current);
            pps.clone_from(&sets.pps.current);
        }
        _ => {}
    }
}

/// The opaque `Data` track configuration for `stream_type` and its ES_info
/// descriptors: the identity a PMT-listed stream that is neither decoded nor
/// typed carries (issue #557/#576), built into `CodecConfig::Data`.
pub(super) fn data_track_config(
    stream_type: u8,
    descriptors: &[u8],
) -> (CodecConfig, Timescale, LiveKind) {
    let carriage = data_carriage(stream_type);
    let kind = match carriage {
        DataCarriage::Pes => LiveKind::Data {
            last_wire_dts_uw: None,
        },
        DataCarriage::Sections => LiveKind::Section,
    };
    (
        CodecConfig::Data {
            identity: crate::ir::DataIdentity::Ts {
                stream_type,
                descriptors: descriptors.to_vec(),
                carriage,
            },
        },
        VIDEO_TIMESCALE,
        kind,
    )
}

/// The `Data` track an AC-4-described stream falls back to when the AC-4
/// probe could read no `ac4_toc()` (issue #5061): the opaque `stream_type`
/// 0x06 track with its descriptors it was before the descriptor's DSI became
/// optional. Never announced as a codec track from a payload that holds no
/// AC-4 sync frame: best effort, the stream keeps its samples as opaque data.
pub(super) fn ac4_data_fallback(descriptors: &[u8]) -> (CodecConfig, Timescale, LiveKind) {
    data_track_config(STREAM_TYPE_PES_PRIVATE, descriptors)
}

/// Whether an AC-4 probe is the "DSI from the descriptor" kind (the PMT's
/// AC-4 descriptor carries a usable `ac4_dsi`), which resolves on the first
/// access unit and never takes the TOC-built `Data` fallback.
pub(super) fn ac4_probe_uses_descriptor_dsi(descriptors: &[u8]) -> bool {
    ac4_dsi_from_descriptors(descriptors).is_some()
}

/// Feed the newest access unit into a probing [`ConfigProbe`], returning the
/// finished config the moment it becomes recoverable. The caller owns
/// transferring the PID's backlog into [`TrackState::Parked`].
///
/// **Only `latest` is ever scanned.** Every probe below used to walk the whole
/// backlog from the start (`backlog.iter().find_map(..)`) on *every* incoming
/// access unit, with byte-by-byte sync scans inside (r04-W47): a PID whose
/// config never resolves — garbage payload, or an ADTS `sampling_frequency_
/// index` of 13/14 that [`sfi_to_hz`] rejects — grew toward
/// [`TsDemuxLimits::max_probe_backlog_bytes`] while re-scanning it each access unit, costing
/// O(n²) byte probes per PID (≈4 × 10⁹ on a 2 000-PES PID). Scanning only the
/// newest access unit is both what the H.264/HEVC arms already did and
/// sufficient: a codec's config header is repeated in-band often enough that
/// one access unit is representative (a parameter set / frame header / MHAS
/// config arrives within the first access unit or two in any real stream).
pub(super) fn finalize_probe(
    codec: Codec,
    descriptors: &[u8],
    probe: &mut ConfigProbe,
    latest: &[u8],
    findings: &mut broadcast_bitstream::Findings,
) -> Option<(CodecConfig, Timescale, LiveKind)> {
    // One pass over the newest access unit — the thing the r04-W47 bound is
    // about. Counted here so the H.264/HEVC arms, whose NAL walk has no
    // byte-by-byte sync scanner to count, are covered too.
    record_probe_pass();
    match probe {
        ConfigProbe::Data => {
            let Codec::Data(stream_type) = codec else {
                // Probe/codec mismatch. Unreachable by construction today: a
                // PMT version change that reclassifies a PID's `stream_type`
                // tears the PID down and re-registers it
                // (`StreamingTsDemux::apply_pmt_diff`), which rebuilds the
                // `ConfigProbe` — and the `Carrier` — for the *new* codec,
                // rather than writing `stream.codec` in place under a probe
                // built for the old one.
                //
                // It is not asserted, though. This is a
                // `#![forbid(unsafe_code)]` library parsing untrusted remote
                // broadcast input, so a broken invariant must degrade, never
                // abort the host process: returning `None` simply leaves the
                // PID unresolved, and the existing abandonment paths conclude
                // it — `MAX_PROBE_BACKLOG_BYTES` while running, or `finish()`'s
                // `TrackAbandoned { reason: AbandonReason::ConfigUnrecoverable }`
                // at end of input.
                return None;
            };
            Some(data_track_config(stream_type, descriptors))
        }
        ConfigProbe::H264 { sps, pps } => {
            // Accumulate across access units: a parameter set is often split
            // over one access unit per NAL (an encoder emits SPS and PPS in
            // separate PES packets), and since r04-W47 only the newest access
            // unit is scanned — so the field that held the SPS two access
            // units ago is what carries it forward.
            let found = broadcast_bitstream::annexb::parameter_sets(nal_codec_of(codec), latest);
            if sps.is_none() {
                *sps = found.sps().first().map(|nal| nal.to_vec());
            }
            if pps.is_none() {
                *pps = found.pps().first().map(|nal| nal.to_vec());
            }
            let (sps_bytes, pps_bytes) = (sps.as_ref()?, pps.as_ref()?);
            // Coded dimensions + high-profile chroma/bit-depth from the SPS
            // (ISO/IEC 14496-10 §7.3.2.1.1) — the TS in-band parameter set
            // carries them (0/None if undecodable).
            let info = broadcast_bitstream::sps::decode_avc_sps(sps_bytes).ok();
            let (width, height) = info
                .as_ref()
                .map(|i| {
                    (
                        i.width().min(u16::MAX as u32) as u16,
                        i.height().min(u16::MAX as u32) as u16,
                    )
                })
                .unwrap_or((0, 0));
            let config = broadcast_bitstream::codec_config_ext::avc_config_from_sps_pps(
                alloc::vec![AvcSps::new(sps_bytes.clone())],
                alloc::vec![AvcPps::new(pps_bytes.clone())],
            )
            .ok()?;
            Some((
                CodecConfig::Avc {
                    config,
                    width,
                    height,
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::H264,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::Hevc {
            vps,
            sps,
            pps,
            hdr_sei,
        } => {
            // Accumulated across access units, exactly like the H.264 arm
            // above (r04-W47: only the newest access unit is scanned).
            let found = broadcast_bitstream::annexb::parameter_sets(NalCodec::Hevc, latest);
            if vps.is_none() {
                *vps = found.vps().first().map(|nal| nal.to_vec());
            }
            if sps.is_none() {
                *sps = found.sps().first().map(|nal| nal.to_vec());
            }
            if pps.is_none() {
                *pps = found.pps().first().map(|nal| nal.to_vec());
            }
            for nal in iter_annexb_nals(latest) {
                if nal_unit_type(NalCodec::Hevc, nal) != Some(HEVC_PREFIX_SEI_NUT) {
                    continue;
                }
                let mut have = HdrStaticMetadata::default();
                for kept in hdr_sei.iter() {
                    have.absorb_hevc_sei_nal(kept, findings);
                }
                let mut with = have;
                with.absorb_hevc_sei_nal(nal, findings);
                if with != have
                    && let Ok(Some(declarative)) = with.to_hevc_declarative_sei_nal()
                {
                    hdr_sei.clear();
                    hdr_sei.push(declarative);
                }
            }
            // Decode the SPS for geometry + profile/tier/level/chroma/bit-depth.
            // Without it the hvcC PTL fields cannot be filled — stay probing
            // (never fatal — issue #467). VPS/PPS are optional: whichever have
            // been seen by the time SPS resolves are included (real encoders
            // always bundle VPS+SPS+PPS in the same access unit).
            let sps_bytes = sps.as_ref()?;
            let info = broadcast_bitstream::sps::decode_hevc_sps(sps_bytes).ok()?;
            let width = info.width().min(u16::MAX as u32) as u16;
            let height = info.height().min(u16::MAX as u32) as u16;

            let config = broadcast_bitstream::codec_config_ext::hevc_config_from_sps_pps_vps(
                vps.clone(),
                sps_bytes.clone(),
                pps.clone(),
                hdr_sei.to_vec(),
            )
            .ok()?;
            Some((
                CodecConfig::Hevc {
                    config,
                    width,
                    height,
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::Hevc,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::Vvc { vps, sps, pps } => {
            let found = broadcast_bitstream::annexb::parameter_sets(NalCodec::Vvc, latest);
            if vps.is_none() {
                *vps = found.vps().first().map(|nal| nal.to_vec());
            }
            if sps.is_none() {
                *sps = found.sps().first().map(|nal| nal.to_vec());
            }
            if pps.is_none() {
                *pps = found.pps().first().map(|nal| nal.to_vec());
            }
            let sps_bytes = sps.as_ref()?;
            let info = broadcast_bitstream::sps::decode_vvc_sps(sps_bytes).ok()?;
            let width = info.width().min(u16::MAX as u32) as u16;
            let height = info.height().min(u16::MAX as u32) as u16;
            let config = broadcast_bitstream::codec_config_ext::vvc_config_from_parameter_sets(
                vps.clone(),
                sps_bytes.clone(),
                pps.clone(),
            )
            .ok()?;
            Some((
                CodecConfig::Vvc {
                    config,
                    width,
                    height,
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::Vvc,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::Ac4 => {
            // The `ac4_dsi` the AC-4 descriptor carries when present; else
            // built from the first sync frame's `ac4_toc()` (Annex E; TS
            // 101 154 §6.6/§6.7 makes the descriptor's DSI optional).
            let dsi = ac4_dsi_from_descriptors(descriptors).or_else(|| ac4_dsi_from_toc(latest))?;
            let timing = Ac4FrameTiming::from_dsi(&dsi).ok()?;
            let timescale = Timescale::try_new(timing.timescale()).ok()?;
            Some((
                CodecConfig::Ac4 {
                    config: isobmff::ac4::Ac4SpecificBox::new(dsi),
                    channel_count: AC4_CHANNEL_COUNT_UNSPECIFIED,
                    sample_rate: timing.base_sampling_frequency(),
                    sample_size: AUDIO_SAMPLE_SIZE_BITS,
                },
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Ac4 {
                        sample_delta: timing.sample_delta(),
                    },
                    anchor: AudioAnchor::default(),
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::Mpeg2Video => {
            // Geometry from the first sequence_header() seen in the stream.
            let seq = Mpeg2SeqHeader::find(latest).ok()?;
            let esds = mpeg2_video_esds();
            Some((
                CodecConfig::Mpeg2Video {
                    esds,
                    width: seq.width(),
                    height: seq.height(),
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::Mpeg2,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::MpegAudio { is_mpeg2 } => {
            // Resync within the newest buffered PES payload (issue #638) -- a
            // real broadcast payload is not guaranteed to start on a frame
            // sync.
            let (sync_offset, first) =
                counted_scan(latest, |scan| find_sync::<MpegAudioSync>(latest, scan))?;
            let lame_window = &latest[sync_offset..];
            if broadcast_bitstream::parse_lame_tag(lame_window).is_err() {
                findings.push(broadcast_bitstream::ParseFinding::lame_tag(0));
            }
            let padding = lame_padding(lame_window).unwrap_or(GaplessTrim::NONE);
            let timescale = Timescale::try_new(first.sample_rate()).ok()?;
            let samples_per_frame = first.samples_per_frame();
            Some((
                mpeg_audio_config(&first, *is_mpeg2),
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::MpegAudio { samples_per_frame },
                    anchor: AudioAnchor::default(),
                    padding,
                },
            ))
        }
        ConfigProbe::Aac => {
            // Resync within the newest buffered PES payload (issue #638) -- a
            // real broadcast payload is not guaranteed to start on a frame
            // sync.
            let (_, first_hdr) = counted_scan(latest, |scan| find_sync::<AdtsSync>(latest, scan))?;
            let asc = AudioSpecificConfig::from_adts_header(&first_hdr);
            let sample_rate =
                SamplingFrequencyIndex::from(first_hdr.sampling_frequency_index()).table_hz()?;
            // ISO/IEC 14496-3 Table 1.19: `channel_configuration` is a
            // configuration *index*, not a count — 7 means eight channels
            // (7.1), and 0 means the mapping is carried in-band by a
            // `program_config_element` in the raw data stream, so no count is
            // derivable from the header at all. Using the raw field as the
            // count reported 7.1 as 7 channels and a PCE-signalled stream as
            // zero (r04-W51, extending W16).
            let channel_count = broadcast_bitstream::aac_asc::aac_channel_count(&asc);
            let esds = EsdsBox::for_stream(
                AUDIO_ES_ID,
                OTI_MPEG4_AUDIO,
                STREAM_TYPE_AUDIO,
                0,
                0,
                Some(asc.try_to_bytes().ok()?),
            );
            let config = CodecConfig::Aac {
                esds,
                channel_count,
                sample_rate,
                sample_size: AUDIO_SAMPLE_SIZE_BITS,
            };
            let config = match crate::AudioMetadata::from_es_info(descriptors).he_aac {
                Some(profile) => config
                    .clone()
                    .with_explicit_he_aac(profile)
                    .unwrap_or(config),
                None => config,
            };
            let core_rate = Timescale::try_new(sample_rate).ok()?;
            let timescale = match config.audio_sample_rate() {
                Some(rate) => Timescale::try_new(rate).ok()?,
                None => core_rate,
            };
            Some((
                config,
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Aac,
                    anchor: AudioAnchor {
                        duration_scale: timescale.get() / core_rate.get(),
                        ..AudioAnchor::default()
                    },
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::Ac3 => {
            let start = first_sync_offset::<Ac3Sync>(latest)?;
            let info = Ac3SyncframeInfo::from_es(&latest[start..]).ok()?;
            let timescale = Timescale::try_new(info.sample_rate()).ok()?;
            Some((
                CodecConfig::ac3_from_syncframe(&info),
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Ac3,
                    anchor: AudioAnchor::default(),
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::Eac3 => eac3_probe_result(latest, Eac3Accept::ChainVerified),
        ConfigProbe::Dts => {
            let info = DtsCoreFrameInfo::from_es(latest).ok()?;
            let exss = broadcast_bitstream::dts_hd::parse_extension_substream(latest)
                .ok()
                .flatten();
            let sample_rate = exss
                .as_ref()
                .and_then(|e| e.sample_rate())
                .map_or(info.sample_rate(), |r| info.sample_rate().max(r));
            let timescale = Timescale::try_new(sample_rate).ok()?;
            let channel_count = exss
                .as_ref()
                .and_then(|e| e.channels())
                .unwrap_or(u16::from(info.channels()));
            let (config, codec_fourcc) = match &exss {
                Some(exss) => (exss.into_ddts(&info), isobmff::dts::DTSH_FOURCC),
                None => (info.into_ddts(), isobmff::dts::DTSC_FOURCC),
            };
            Some((
                CodecConfig::Dts {
                    config,
                    codec_fourcc,
                    channel_count,
                    sample_rate,
                    sample_size: AUDIO_SAMPLE_SIZE_BITS,
                },
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Dts,
                    anchor: AudioAnchor::default(),
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::MpegH => {
            // Scan the newest access unit's MHAS packets for a
            // PACTYP_MPEGH3DACFG (issue #579) — mirrors the Ac3/Eac3/Dts
            // header scans above, just over MHAS packets instead of a
            // sync-frame header.
            let config_bytes = find_mpegh3da_config(latest)?;
            // ATSC A/342-3 §5.2.2.1 / ISO/IEC 23008-3 §5.3.2: the
            // `mpegh3daConfig()` bitstream's leading byte *is*
            // `mpegh3daProfileLevelIndication` — the same value the
            // `MHADecoderConfigurationRecord` duplicates as its own field.
            if config_bytes.len() > MPEGH_CONFIG_LEN_MAX {
                return None;
            }
            let profile_level_indication = *config_bytes.first()?;
            let config = MHADecoderConfigurationRecord::new(
                profile_level_indication,
                MPEGH_REFERENCE_CHANNEL_LAYOUT_UNSPECIFIED,
                config_bytes.to_vec(),
            );
            Some((
                CodecConfig::MpegH {
                    config,
                    channel_count: MPEGH_CHANNEL_COUNT_UNSPECIFIED,
                    sample_rate: MPEGH_SAMPLE_RATE_UNSPECIFIED,
                    sample_size: AUDIO_SAMPLE_SIZE_BITS,
                },
                VIDEO_TIMESCALE,
                LiveKind::MpegH {
                    pending: None,
                    last_duration: 0,
                },
            ))
        }
    }
}

/// [`TsDemuxLimits::max_probe_backlog_bytes`] tripped for `pid` (issue B8): free the
/// backlog, signal the loss, and permanently abandon this PID's probe —
/// [`StreamingTsDemux::try_promote_ready`] treats [`TrackState::Abandoned`]
/// as resolved-without-promotion on its next pass, exactly like
/// [`StreamingTsDemux::finish`]'s own end-of-input conclusion. Emits
/// [`DemuxEvent::TrackAbandoned`] with [`AbandonReason::BudgetExceeded`]
/// (issue #774) — this PID never reached `Live`, so no `track_id` exists to
/// report; this replaces the mis-typed [`DemuxEvent::Discontinuity`] this
/// path used to emit (a budget overflow is an abandonment, not a
/// discontinuity — no track survives it to "continue" from).
pub(super) fn abandon_backlog(
    stream: &mut StreamState,
    pid: Pid,
    events: &mut VecDeque<DemuxEvent>,
) -> TrackState {
    stream.backlog_bytes = 0;
    events.push_back(DemuxEvent::TrackAbandoned {
        track_id: None,
        reason: AbandonReason::BudgetExceeded,
        provenance: EventProvenance {
            pid: Some(pid),
            packet_index: None,
            program_number: None,
        },
    });
    events.push_back(DemuxEvent::damage(Damage::new(
        DamageKind::TrackDropped,
        Severity::Degraded,
        "elementary stream",
    )));
    TrackState::Abandoned
}

/// Advance a [`StreamState`]'s track lifecycle by one access unit: apply it
/// directly if already live, append it to the backlog if parked, or feed the
/// probe (transitioning `Probing` → `Parked` the moment config becomes
/// recoverable) otherwise. Never assigns a track ID or emits
/// [`DemuxEvent::TrackAdded`] itself — that is
/// [`StreamingTsDemux::try_promote_ready`]'s job, since a `Parked` track must
/// still wait for its PMT-declaration-order turn.
///
/// Every push to a `Probing`/`Parked` backlog counts against
/// [`TsDemuxLimits::max_probe_backlog_bytes`] (issue B8); an access unit for an already
/// [`TrackState::Abandoned`] PID is silently discarded (no further growth,
/// no re-abandonment).
pub(super) fn advance_track(
    stream: &mut StreamState,
    pid: Pid,
    data: &bytes::Bytes,
    pts_uw: i128,
    dts_uw: i128,
    dts_source: DtsSource,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    // `StreamState.track` is `None` only transiently, inside this function and
    // `try_promote_ready` — never on entry. Degrade (drop this access unit)
    // instead of panicking if that ever stops holding: this crate is
    // `#![forbid(unsafe_code)]` and must not abort on remote input.
    let Some(track) = stream.track.take() else {
        return Ok(());
    };
    // Damaged input (issue #1171): count parameter-set NALs this access unit
    // carries that were rejected (see [`parameter_set_is_valid`]), so a consumer
    // can see the damage without the garbage ever reaching a config.
    let track_id = match &track {
        TrackState::Live(live) => Some(live.track_id),
        _ => None,
    };
    for _ in 0..count_invalid_parameter_sets(stream.codec, data) {
        report_degradation(
            events,
            track_id,
            stream.media_time(),
            InputDegradation::InvalidParameterSet,
            EventProvenance {
                pid: Some(pid),
                packet_index: None,
                program_number: None,
            },
        );
    }
    let new_track = match track {
        TrackState::Live(mut live) => {
            // A changed in-band codec-config header re-probes the track and
            // reports the new config (r04-W51). The config used to be
            // single-shot for the life of the stream, so a mid-stream SPS/PPS
            // or AAC-config change (SD↔HD ad break, re-encode, multiplex
            // reconfiguration) left the track labelled with the original
            // `avcC`/`hvcC`/`esds` and the init segment describing a stream
            // that was no longer being sent. An *unchanged* repeat emits
            // nothing — encoders re-send their headers routinely.
            //
            // The first bytes of an ADTS payload that continues a carried frame
            // are mid-frame (issue #1160): they are skipped, because a
            // header-looking byte pair there (`aac_frame_length` bits and
            // `adts_buffer_fullness` routinely read as a 12-bit `0xFFF`
            // syncword) is not a header and would flap the config.
            let mut findings = broadcast_bitstream::Findings::new();
            let skip = carried_frame_remainder(&live, data);
            let new_config = if live.skip_next_reprobe {
                let changed =
                    observe_parameter_sets(stream.codec, &data[skip..], &mut live.parameter_sets);
                if changed || count_invalid_parameter_sets(stream.codec, &data[skip..]) > 0 {
                    live.skip_next_reprobe = false;
                }
                None
            } else {
                reprobe_if_config_changed(stream, &mut live, &data[skip..], &mut findings)
            };
            // The display geometry the access unit activates (see
            // [`LiveTrack::display`]); it must be decided before the access
            // unit is applied, whether or not its codec config changed.
            let display = live.display(data, &mut findings);
            report_parse_findings(
                events,
                findings,
                stream.pes_start_offset,
                Some(live.track_id),
                Some(MediaTimeRange::at(VIDEO_TIMESCALE, to_ticks(dts_uw))),
            );
            if live.suppress_next_display_change {
                live.display = None;
                live.suppress_next_display_change = false;
            }
            if live.damaged_promotion
                && let Some((_, changed)) = &live.display
                && changed.afd
                && !changed.aspect_ratio
                && !changed.output_rect
                && !changed.default_display_rect
                && !changed.video_signal
                && !changed.overscan
                && !changed.bar_data
                && !changed.initial
            {
                live.display = None;
            }
            let provenance = EventProvenance {
                pid: Some(pid),
                packet_index: Some(stream.pes_start_offset / TS_PACKET_BYTES),
                program_number: None,
            };
            live.damaged_au = stream.unit_damaged;
            if let Some((config, timescale)) = new_config {
                live.config = config;
                live.timescale = timescale;
                let updated = TrackSpec::new(live.track_id, live.timescale, live.config.clone())
                    .with_source(pid, stream.descriptors.clone())
                    .with_padding(live.kind.padding())
                    .with_hdr10plus(live.hdr10plus);
                // Video is emitted one access unit behind ([`advance_one_behind`]):
                // an event raised while filling this access unit belongs to
                // it and is released (after the previous access unit's
                // sample) when this access unit's own slot is. So the event
                // is parked on the slot the access unit goes into, never
                // pushed immediately — pushing it first labelled the last
                // old-config picture with the new config (Phase 1a fix).
                // Audio emits an access unit's frames immediately, so the new
                // config correctly precedes them.
                if matches!(live.kind, LiveKind::Video { .. }) {
                    // Parked on the video slot this access unit goes into, so
                    // it is released immediately before that sample (§6.5).
                    live.pending_config = Some(updated);
                    push_live_au(
                        &mut live, data, pts_uw, dts_uw, dts_source, provenance, display, events,
                    )?;
                } else {
                    events.push_back(DemuxEvent::TrackUpdated(updated));
                    push_live_au(
                        &mut live, data, pts_uw, dts_uw, dts_source, provenance, display, events,
                    )?;
                }
            } else {
                push_live_au(
                    &mut live, data, pts_uw, dts_uw, dts_source, provenance, display, events,
                )?;
            }
            TrackState::Live(live)
        }
        TrackState::Abandoned => TrackState::Abandoned,
        TrackState::Parked(boxed) => {
            let mut parked = *boxed;
            stream.backlog_bytes = stream.backlog_bytes.saturating_add(held_cost(data));
            parked.backlog.push(BufferedAu {
                data: retained_view(data),
                pts_uw,
                dts_uw,
                dts_source,
                pes_offset: stream.pes_start_offset,
                damaged: stream.unit_damaged,
            });
            if stream.backlog_bytes > stream.max_backlog_bytes {
                abandon_backlog(stream, pid, events)
            } else {
                TrackState::Parked(Box::new(parked))
            }
        }
        TrackState::Probing {
            mut probe,
            mut backlog,
        } => {
            stream.backlog_bytes = stream.backlog_bytes.saturating_add(held_cost(data));
            backlog.push(BufferedAu {
                data: retained_view(data),
                pts_uw,
                dts_uw,
                dts_source,
                pes_offset: stream.pes_start_offset,
                damaged: stream.unit_damaged,
            });
            // `backlog` is never empty here: the newest access unit was just
            // pushed above. Degrade to "not resolvable yet" rather than
            // panicking if that ever stops holding.
            let Some(latest) = backlog.last() else {
                return Ok(());
            };
            // E-AC-3 prefers the window that starts at the EARLIEST held
            // independent frame, so the config describes the stream's first
            // access unit (not whichever later one happens to complete inside
            // the newest PES alone); issue #1186.
            // The held tail joined to the newest payload, built ONCE per
            // payload and shared by the three E-AC-3 users below (the
            // early-window probe, the broken-chain fallback and the next held
            // tail) instead of one allocation + copy each.
            // Gate (see `EAC3_PROBE_FULL_WALKS`): after that many full walks a
            // payload that grew the held window by less than an eighth is not
            // re-walked; it is only appended. Never reached by a stream that
            // resolves in a sane number of payloads.
            let eac3_gated = stream.codec == Codec::Eac3
                && stream.probe_walks >= EAC3_PROBE_FULL_WALKS
                && !stream.probe_tail.is_empty()
                && stream.probe_tail.len() + latest.data.len()
                    < stream.probe_walked_len
                        + Eac3Sync::MIN_FRAME_LEN
                            .max(stream.probe_walked_len / EAC3_PROBE_GROWTH_DIVISOR);
            let eac3_all: Option<Vec<u8>> = (stream.codec == Codec::Eac3 && !eac3_gated)
                .then(|| [stream.probe_tail.as_slice(), &latest.data[..]].concat());
            if let Some(all) = &eac3_all
                && !stream.probe_tail.is_empty()
            {
                // A re-walk of held bytes (a payload walked alone is cheap and
                // is not counted).
                stream.probe_walks = stream.probe_walks.saturating_add(1);
                stream.probe_walked_len = all.len();
            }
            let eac3_window: Option<&[u8]> = eac3_all
                .as_deref()
                .filter(|_| !stream.probe_tail.is_empty());
            let mut probe_findings = broadcast_bitstream::Findings::new();
            let mut resolved = match eac3_window {
                Some(w) => finalize_probe(
                    stream.codec,
                    &stream.descriptors,
                    &mut probe,
                    w,
                    &mut probe_findings,
                ),
                None => None,
            };
            if resolved.is_none() {
                resolved = finalize_probe(
                    stream.codec,
                    &stream.descriptors,
                    &mut probe,
                    &latest.data,
                    &mut probe_findings,
                );
            }
            // Audio config recovery across PES boundaries (issue #1160): a PES
            // may be shorter than a frame header, or a header may straddle two
            // of them. When the newest access unit alone does not resolve, the
            // probe is retried over a bounded window joining it to the held
            // tail of the earlier ones. (Tried only after the plain probe
            // fails, so a resolving stream pays nothing.)
            if resolved.is_none()
                && stream.codec != Codec::Eac3
                && let Some(window) =
                    audio_probe_window(stream.codec, &stream.probe_tail, &latest.data)
            {
                resolved = finalize_probe(
                    stream.codec,
                    &stream.descriptors,
                    &mut probe,
                    &window,
                    &mut probe_findings,
                );
            }
            report_parse_findings(events, probe_findings, stream.pes_start_offset, None, None);
            stream.probe_aus = stream.probe_aus.saturating_add(1);
            // Fallbacks for a first access unit that is never proven complete
            // (a lossy capture), tried only after the chain-verified attempts
            // above failed on this payload: accept one whose frame chain broke
            // (a lossy capture's frames are isolated by lost packets, and
            // waiting for a chain-verified one stalls the track, and in PMT
            // order everything behind it, for as long as the loss lasts); and,
            // after `EAC3_PROBE_MAX_FRAMES` chained frames, whatever the access
            // unit holds (as `finish` does).
            if resolved.is_none()
                && let Some(window) = eac3_all.as_deref()
                // A window shorter than one minimum syncframe cannot hold a
                // whole frame, so no fallback can resolve (all need a first
                // frame): skip the walk. Result-identical.
                && window.len() >= Eac3Sync::MIN_FRAME_LEN
            {
                resolved = eac3_probe_result(window, Eac3Accept::BrokenChain);
                // No CRC-verified frame is held yet: nothing of this stream
                // could be delivered (a syncframe that fails its `crc2` is
                // never delivered, #5053), so the track is not announced from
                // an unverified frame — it resolves from the first frame that
                // verifies. The frame-count backstop accepts a verified
                // access unit whose data ends after it.
                if resolved.is_none()
                    && let Some(start) = first_eac3_independent_offset(window, true)
                    && Ec3SyncframeInfo::from_es_all(&window[start..]).len()
                        >= EAC3_PROBE_MAX_FRAMES
                {
                    resolved = eac3_probe_result(window, Eac3Accept::VerifiedOpen);
                }
            }
            stream.probe_tail = if resolved.is_some() {
                Vec::new()
            } else if eac3_gated {
                // The held tail already starts at an independent header and
                // only grows here.
                let mut tail = core::mem::take(&mut stream.probe_tail);
                tail.extend_from_slice(&latest.data);
                if tail.len() > EAC3_PROBE_TAIL_MAX {
                    tail.clear();
                }
                tail
            } else if let Some(all) = eac3_all.as_deref() {
                eac3_probe_tail(all)
            } else {
                audio_probe_next_tail(stream.codec, &stream.probe_tail, &latest.data)
            };
            // `probe_walked_len` describes the held window: it follows every
            // clear or replacement of `probe_tail`, else a stale length above
            // ~58 KiB made the gate demand growth past the tail cap, so the
            // tail cleared first and the window was never re-walked in full.
            stream.probe_walked_len = if eac3_gated && !stream.probe_tail.is_empty() {
                stream.probe_walked_len
            } else {
                stream.probe_tail.len()
            };
            match resolved {
                Some((config, timescale, kind)) => TrackState::Parked(Box::new(ParkedTrack {
                    config,
                    timescale,
                    kind,
                    backlog,
                })),
                None if stream.backlog_bytes > stream.max_backlog_bytes => {
                    stream.probe_tail = Vec::new();
                    stream.probe_walked_len = 0;
                    // The AC-4 probe whose DSI would come from the TOC read no
                    // `ac4_toc()` within the probe budget: fall back to the
                    // opaque `Data` track the stream was before the
                    // descriptor's DSI was made optional (#5061), keeping the
                    // backlog — never drop the stream.
                    if stream.codec == Codec::Ac4
                        && !ac4_probe_uses_descriptor_dsi(&stream.descriptors)
                    {
                        let (config, timescale, kind) = ac4_data_fallback(&stream.descriptors);
                        TrackState::Parked(Box::new(ParkedTrack {
                            config,
                            timescale,
                            kind,
                            backlog,
                        }))
                    } else {
                        abandon_backlog(stream, pid, events)
                    }
                }
                None => TrackState::Probing { probe, backlog },
            }
        }
    };
    stream.track = Some(new_track);
    Ok(())
}
