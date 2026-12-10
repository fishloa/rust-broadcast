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
fn advance_track(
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
                // No CRC-valid access unit is held yet. Announce the track from
                // the first (unverified) frame rather than wait for one: on a
                // lossy capture intact frames can be minutes apart and every
                // track behind this one in PMT order waits too. A verified frame
                // is preferred whenever one is already held (the attempts
                // above), and `bsmod` still comes from one when the window has
                // it (`eac3_probe_result`).
                if resolved.is_none() {
                    resolved = eac3_probe_result(window, Eac3Accept::UnverifiedBrokenChain);
                }
                if resolved.is_none()
                    && let Some(start) = first_eac3_independent_offset(window, false)
                    && Ec3SyncframeInfo::from_es_all(&window[start..]).len()
                        >= EAC3_PROBE_MAX_FRAMES
                {
                    resolved = eac3_probe_result(window, Eac3Accept::Anything);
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
                    abandon_backlog(stream, pid, events)
                }
                None => TrackState::Probing { probe, backlog },
            }
        }
    };
    stream.track = Some(new_track);
    Ok(())
}

/// Bytes of the earlier access units an audio probe keeps/joins at a PES
/// boundary for the header-only framings (MPEG audio, ADTS, AC-3, DTS): a frame
/// header is at most a dozen or so bytes (DTS core's 88-bit fixed fields are the
/// longest), so a window this size across the boundary catches a header split
/// there (issue #1160).
const AUDIO_PROBE_BOUNDARY_BYTES: usize = 16;

/// A re-walk is only worth it when the held window grew by at least an eighth
/// since the last one.
const EAC3_PROBE_GROWTH_DIVISOR: usize = 8;

/// Syncframes an E-AC-3 probe may hold while waiting for its first access unit
/// to complete (an independent frame, its dependent frames, then the next
/// access unit's independent frame; issue #1186). An implementation bound, not
/// a spec value: an access unit this long never completing means the data is
/// not E-AC-3 framing. Once the probe holds this many chained frames without
/// the access unit completing it resolves from them anyway (as end of input
/// does) rather than wait for a completion that is not coming and, in PMT
/// order, hold up the tracks behind it. Counted in frames, not PES payloads,
/// so it does not depend on how a muxer cuts PES packets (a 1-byte PES must
/// not trigger it). The price is the #1186 hazard in its worst case: a
/// dependent substream that never arrives is not signalled.
const EAC3_PROBE_MAX_FRAMES: usize = 16;

/// Access units a `Probing` PID may hold back later-ranked `Parked` PIDs. PMT
/// declaration order is kept whenever the earlier PID resolves in time, but a
/// probe that has seen this many access units without resolving no longer
/// blocks them: they are promoted past it, and it is promoted whenever (if
/// ever) it does resolve. An implementation bound. It applies to non-video
/// heads only: a *video* probe legitimately waits a whole GOP for its
/// parameter sets, and skipping it would give the video a later track id than
/// audio PIDs that were promoted past it, so a video head blocks until it
/// resolves or [`TsDemuxLimits::max_probe_backlog_bytes`] abandons it.
const PROBE_HEAD_BLOCK_AUS: u32 = 512;

/// Bytes the PIDs *behind* a completely silent head (not one payload-bearing TS
/// packet since it was declared) must have parked before the head stops holding
/// them back, whatever its codec. This is the bound [`PROBE_HEAD_BLOCK_AUS`]
/// cannot provide: with no packet there is no access unit to count, and nothing
/// on the head's own PID grows toward [`TsDemuxLimits::max_probe_backlog_bytes`], so a video
/// PID declared in the PMT but never sent (a radio service with a stale video
/// entry, a feed whose video is dropped upstream) blocked every later track
/// until end of input (`finish()`) in 0.26.0, which has no step-over at all
/// (it held later tracks behind a head that never resolved until the byte cap
/// abandoned them, and for a silent head not even then).
///
/// The criterion is the sum of [`StreamState::backlog_bytes`] over every
/// unresolved PID other than the head, compared with half of
/// [`TsDemuxLimits::max_probe_backlog_bytes`] (2 MiB). The per-PID cap is 4 MiB and a PID that
/// reaches it is abandoned (its track lost), so stepping over at half the cap
/// always happens while the parked audio is still intact, yet never before a
/// late video has had 2 MiB of the *other* tracks' elementary stream (about
/// 2 minutes at 128 kbit/s of audio, regardless of the mux bitrate) to start.
/// A PID that has delivered *any* payload keeps blocking exactly as in 0.26.0
/// (scrambled-but-present video stays bounded by the byte cap only), and a
/// *video* head with data is never stepped over. The silent PID is stepped
/// over, not abandoned: if packets arrive later it resolves, is promoted with a
/// later id and its backlog, and re-arms [`DemuxEvent::TracksResolved`].
#[cfg(test)]
const SILENT_HEAD_PARKED_BYTES: usize = MAX_PROBE_BACKLOG_BYTES / HEAD_STEP_OVER_DIVISOR;

/// Bytes of its own payload-bearing TS packets after which a `Probing` head
/// that has not produced a single access unit stops holding back the PIDs
/// behind it, whatever its codec (video included). A clear PID completes an
/// access unit within a few packets, so this many bytes with none means the
/// payload cannot be framed (scrambled, mis-framed): [`TsDemuxLimits::max_probe_backlog_bytes`]
/// never trips for it because no access unit ever enters the backlog, so the
/// PIDs behind it, already resolved, waited until `finish()`. Half the byte
/// cap. A head that does produce access units and still cannot resolve (video
/// waiting for parameter sets) is untouched: its backlog reaches the byte cap
/// and abandons it. The head is stepped over, not abandoned: it keeps probing
/// and is announced by a later [`DemuxEvent::TrackAdded`] if it ever resolves,
/// re-arming [`DemuxEvent::TracksResolved`].
#[cfg(test)]
const STUCK_HEAD_OWN_BYTES: usize = MAX_PROBE_BACKLOG_BYTES / HEAD_STEP_OVER_DIVISOR;

/// Payloads an E-AC-3 probe gets a full window re-walk for before the walk is
/// gated. Each unresolved payload re-joins the held tail (up to
/// [`EAC3_PROBE_TAIL_MAX`], ~64 KiB) to itself and re-walks it, so a stream of
/// tiny PES whose frames are large would cost O(PES count x 64 KiB). After this
/// many walks a payload that grew the window by less than an eighth (and
/// [`Eac3Sync::MIN_FRAME_LEN`]) is appended without a walk, which bounds the
/// total at this many walks plus a logarithmic number more. A stream that
/// resolves in fewer payloads (every real capture, and the unchanged 16-frame
/// bound for sane PES sizes) is untouched; only the pathological one defers its
/// fallbacks until the window has grown by an eighth (the gate is dropped
/// whenever the held tail is cleared, see `StreamState::probe_walked_len`).
const EAC3_PROBE_FULL_WALKS: u32 = 4096;

/// The most an E-AC-3 probe holds: [`EAC3_PROBE_MAX_FRAMES`] syncframes of at
/// most `2^11` 16-bit words each (ETSI TS 102 366 Annex E §E.1.3.1.3 `frmsiz`),
/// plus a header's worth.
const EAC3_PROBE_TAIL_MAX: usize = EAC3_PROBE_MAX_FRAMES * 2 * 2048 + AUDIO_PROBE_BOUNDARY_BYTES;

/// The window to retry an audio config probe over when the newest access unit
/// alone did not resolve (see [`StreamState::probe_tail`]); `None` when there is
/// nothing held to join (or the codec is not an audio one).
fn audio_probe_window(codec: Codec, tail: &[u8], latest: &[u8]) -> Option<Vec<u8>> {
    if tail.is_empty() {
        return None;
    }
    match codec {
        // A header was found in the newest access unit alone (and still did not
        // resolve, e.g. a reserved sampling-frequency index): joining more
        // bytes cannot help.
        Codec::MpegAudio(_) if first_sync_offset::<MpegAudioSync>(latest).is_some() => None,
        Codec::Aac if first_sync_offset::<AdtsSync>(latest).is_some() => None,
        Codec::Ac3 if first_sync_offset::<Ac3Sync>(latest).is_some() => None,
        Codec::Dts if first_sync_offset::<DtsSync>(latest).is_some() => None,
        Codec::MpegAudio(_) | Codec::Aac | Codec::Ac3 | Codec::Dts => {
            let head = &latest[..latest.len().min(AUDIO_PROBE_BOUNDARY_BYTES)];
            Some([tail, head].concat())
        }
        Codec::Eac3 => Some([tail, latest].concat()),
        _ => None,
    }
}

/// What to hold for the next access unit after an unresolved probe: the last
/// [`AUDIO_PROBE_BOUNDARY_BYTES`] bytes (header-only framings), or for E-AC-3
/// everything from the first valid syncframe header on (bounded by
/// [`EAC3_PROBE_TAIL_MAX`]; a frame that has not completed by then never will).
fn audio_probe_next_tail(codec: Codec, tail: &[u8], latest: &[u8]) -> Vec<u8> {
    match codec {
        Codec::MpegAudio(_) | Codec::Aac | Codec::Ac3 | Codec::Dts => {
            let all = [tail, latest].concat();
            all[all.len().saturating_sub(AUDIO_PROBE_BOUNDARY_BYTES)..].to_vec()
        }
        Codec::Eac3 => eac3_probe_tail(&[tail, latest].concat()),
        _ => Vec::new(),
    }
}

/// The E-AC-3 probe tail to hold after an unresolved payload, given the held
/// tail already joined to that payload (`all`): from the first valid
/// *independent* header (a dependent frame is mid-access-unit, #1186), or a
/// header prefix not yet judgeable; empty when it exceeds
/// [`EAC3_PROBE_TAIL_MAX`] (a frame not complete by then never will be).
fn eac3_probe_tail(all: &[u8]) -> Vec<u8> {
    let start = (0..all.len()).find(|&at| match Eac3Sync::parse(&all[at..]) {
        SyncParse::Frame(hdr, _) => hdr.strmtyp() != EAC3_STRMTYP_DEPENDENT,
        SyncParse::NeedMore => Eac3Sync::is_partial_sync(&all[at..]),
        _ => false,
    });
    match start {
        Some(start) if all.len() - start <= EAC3_PROBE_TAIL_MAX => all[start..].to_vec(),
        _ => Vec::new(),
    }
}

/// Offset of the first valid *independent* (or AC-3-derived) E-AC-3 frame in
/// `data`. A leading dependent frame belongs to an access unit that began
/// before `data` (ETSI TS 102 366 §E.1.3.1.2: dependent substreams follow the
/// independent substream they belong to), so a config must not be built from it.
///
/// With `crc`, the frame must also be whole in `data` and carry a valid `crc2`
/// (ETSI TS 102 366 §E.2.2): a header-shaped `0B 77` inside coded data, or a
/// frame a lost packet damaged, is skipped instead of becoming the stream's
/// description.
fn first_eac3_independent_offset(data: &[u8], crc: bool) -> Option<usize> {
    (0..data.len()).find(|&at| match Eac3Sync::parse(&data[at..]) {
        SyncParse::Frame(hdr, len) => {
            len >= Eac3Sync::MIN_FRAME_LEN
                && hdr.strmtyp() != EAC3_STRMTYP_DEPENDENT
                && (!crc
                    || data
                        .get(at..at + len)
                        .is_some_and(broadcast_bitstream::ac3_syncframe::eac3_frame_crc_ok))
        }
        _ => false,
    })
}

/// How sure an E-AC-3 probe must be that the first access unit is whole (and
/// intact) before it builds a config from it (see [`eac3_probe_result`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Eac3Accept {
    /// The next access unit's independent frame was seen (issue #1186): the
    /// access unit is provably complete, and every frame of it passed its
    /// `crc2` check. What a plain probe requires.
    ChainVerified,
    /// Also an access unit followed by bytes that are not a syncword, or by a
    /// frame whose `crc2` fails (lost packets); see
    /// `Ec3SyncframeInfo::from_es_first_au_crc_verified`. Its own frames are
    /// still CRC-verified.
    BrokenChain,
    /// [`Self::BrokenChain`] without the CRC requirement: the fallback for a
    /// lossy capture that has shown no verified frame yet.
    UnverifiedBrokenChain,
    /// Whatever the access unit holds, unverified: end of input, or the
    /// frame-count backstop ([`EAC3_PROBE_MAX_FRAMES`]).
    Anything,
}

/// Recover an E-AC-3 track config from `latest`.
///
/// The `dec3` describes the bitstream's substream layout and is built from the
/// *first access unit* found: one independent frame plus the dependent frames
/// that follow it (the dependent substreams make a programme 7.1). Scanning the
/// whole backlog would emit one substream per repeated access unit (and
/// re-scan it on every access unit — see the O(n²) note above
/// `finalize_probe`).
///
/// The access unit must be **provably complete** (issue #1186): until a
/// following independent frame has been seen, a dependent frame may still be
/// on its way in the next PES, and a `dec3` built now would silently signal 5.1
/// for a 7.1 stream. And it must be **intact**: frames are chosen by their
/// `crc2` (ETSI TS 102 366 §E.2.2), so on a capture that lost packets the config
/// is never read from a corrupted frame, and `bsmod` is the one the stream's
/// verified frames carry (`Ec3SyncframeInfo::first_crc_verified_bsmod`: a frame
/// without `infomdate` carries none, which says nothing about the stream).
/// [`Eac3Accept`] says how much of that the first access unit must show.
fn eac3_probe_result(
    latest: &[u8],
    accept: Eac3Accept,
) -> Option<(CodecConfig, Timescale, LiveKind)> {
    let verified = matches!(accept, Eac3Accept::ChainVerified | Eac3Accept::BrokenChain);
    let start = first_eac3_independent_offset(latest, verified)?;
    let frames: alloc::vec::Vec<Ec3SyncframeInfo> = match accept {
        Eac3Accept::Anything => Ec3SyncframeInfo::from_es_first_au(&latest[start..]),
        Eac3Accept::ChainVerified => {
            Ec3SyncframeInfo::from_es_first_au_crc_verified(&latest[start..], false)?
        }
        Eac3Accept::BrokenChain => {
            Ec3SyncframeInfo::from_es_first_au_crc_verified(&latest[start..], true)?
        }
        Eac3Accept::UnverifiedBrokenChain => {
            Ec3SyncframeInfo::from_es_first_au_or_broken_chain(&latest[start..])?
        }
    };
    let config = eac3_config(frames, &latest[start..])?;
    let timescale = Timescale::try_new(config.audio_sample_rate()?).ok()?;
    Some((
        config,
        timescale,
        LiveKind::Audio {
            sample_rate: timescale,
            kind: AudioKind::Eac3,
            anchor: AudioAnchor::default(),
            padding: GaplessTrim::NONE,
        },
    ))
}

/// The AC-3 track configuration (`dac3`) of a stream whose first syncframe is
/// `info`.
pub(crate) fn ac3_config(info: &Ac3SyncframeInfo) -> CodecConfig {
    CodecConfig::Ac3 {
        config: info.into_dac3(),
        channel_count: u16::from(info.channel_count()),
        sample_rate: info.sample_rate(),
        sample_size: AUDIO_SAMPLE_SIZE_BITS,
    }
}

/// The E-AC-3 track configuration (`dec3`) of the access unit whose syncframes
/// are `frames` and whose bytes are `es`: each independent substream's
/// `bsmod` is the one the stream's CRC-verified frames carry, when there is
/// one.
pub(crate) fn eac3_config(
    mut frames: alloc::vec::Vec<Ec3SyncframeInfo>,
    es: &[u8],
) -> Option<CodecConfig> {
    for f in frames
        .iter_mut()
        .filter(|f| f.strmtyp() != EAC3_STRMTYP_DEPENDENT)
    {
        if let Some(bsmod) = Ec3SyncframeInfo::first_crc_verified_bsmod(es, f.substreamid()) {
            *f = f.with_bsmod(bsmod);
        }
    }
    let info = *frames.first()?;
    Some(CodecConfig::Eac3 {
        config: ec3_specific_box_from_syncframes(&frames).ok()?,
        channel_count: u16::from(info.channel_count()),
        sample_rate: info.sample_rate(),
        sample_size: AUDIO_SAMPLE_SIZE_BITS,
    })
}

/// Offset of the first *valid* frame header in `data` (a header that parses and
/// declares a plausible length), for config recovery from a PES that starts
/// mid-frame. Unlike a bare syncword scan it is not fooled by a `0x0B77` that
/// merely occurs inside coded data.
fn first_sync_offset<F: FrameSync>(data: &[u8]) -> Option<usize> {
    (0..data.len()).find(
        |&at| matches!(F::parse(&data[at..]), SyncParse::Frame(_, len) if len >= F::MIN_FRAME_LEN),
    )
}

/// Feeds one TS payload to a PID's `Carrier::Pes` assembler with the
/// caller-supplied `max_pes_unit_bytes` enforced (issue #663 P5.2; the bound
/// moved from a library constant to a caller field in #4146). Mirrors [`mpeg_pes::PesAssembler::feed`]'s own bookkeeping
/// (reset the running total on `payload_unit_start`, else add) so the cap can
/// be checked without a private accessor into the assembler's buffer. On
/// overflow the in-progress PES is dropped (`assembler.flush()`'s return
/// discarded) and a [`DemuxEvent::Discontinuity`] is raised for `pid`: any PES
/// that had *already* completed at this same call (a `payload_unit_start`
/// whose previous buffer was ready) is still returned normally; only the
/// newly-started, now-oversized buffer is affected.
fn feed_pes_bounded(
    stream: &mut StreamState,
    pid: Pid,
    pusi: bool,
    payload: &[u8],
    max_pes_unit_bytes: NonZeroUsize,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<Option<Vec<u8>>> {
    if !matches!(stream.carrier, Carrier::Pes(_)) {
        return Ok(None);
    }
    stream.note_pes_bytes(pusi, payload)?;
    let Carrier::Pes(assembler) = &mut stream.carrier else {
        return Ok(None);
    };
    // Track how much of the in-progress PES has arrived and what it declared,
    // so a later CC gap can tell "the unit was already complete" from "the unit
    // lost bytes" (r04-W49). The declared length sits at bytes 4..6 of the PES
    // (start code prefix + stream_id + `PES_packet_length`), which the first
    // packet of a unit always carries.

    let was_started = assembler.is_started();
    let prev_len = assembler.len();
    let projected = if pusi {
        payload.len()
    } else if was_started {
        prev_len.saturating_add(payload.len())
    } else {
        0
    };
    let overflow = if pusi {
        payload.len() > max_pes_unit_bytes.get()
    } else {
        was_started && prev_len.saturating_add(payload.len()) > max_pes_unit_bytes.get()
    };
    let completed = assembler.feed(pusi, payload);
    if overflow {
        let _ = assembler.flush();
        clear_audio_carry(stream, events)?;
        report_pes_budget(stream, pid, projected, events);
    }
    Ok(completed)
}

/// Report a PES unit dropped for the caller's byte budget: the
/// [`DiscontinuityKind::BudgetExceeded`] a consumer resyncs on and the
/// [`DamageKind::LimitReached`] beside it.
fn report_pes_budget(
    stream: &StreamState,
    pid: Pid,
    dropped_bytes: usize,
    events: &mut VecDeque<DemuxEvent>,
) {
    let track = match stream.track.as_ref() {
        Some(TrackState::Live(live)) => Some(live.track_id),
        _ => None,
    };
    let dropped = u64::try_from(dropped_bytes).unwrap_or(u64::MAX);
    events.push_back(DemuxEvent::discontinuity(
        track,
        DiscontinuityKind::BudgetExceeded { bytes: dropped },
        EventProvenance {
            pid: Some(pid),
            packet_index: None,
            program_number: None,
        },
    ));
    events.push_back(DemuxEvent::damage(stream.damage(
        DamageKind::LimitReached,
        Severity::Degraded,
        "PES packet",
        Some(ByteRange::new(stream.pes_start_offset, dropped)),
    )));
}

/// A [`DamageKind::LimitReached`] report for something a caller-supplied
/// count refused to track.
fn limit_reached(what: &'static str) -> DemuxEvent {
    DemuxEvent::damage(Damage::new(
        DamageKind::LimitReached,
        Severity::Degraded,
        what,
    ))
}

/// Count `stream`'s PES buffer allocation into `total` and, when the total
/// passes `limit`, drop this PID's in-progress unit: the buffer is the one
/// that just grew, and the PID resynchronises at its next PUSI.
fn account_pes_held(
    stream: &mut StreamState,
    pid: Pid,
    total: &mut usize,
    limit: usize,
    events: &mut VecDeque<DemuxEvent>,
) {
    let Carrier::Pes(assembler) = &mut stream.carrier else {
        return;
    };
    let held = assembler.capacity();
    *total = total.saturating_sub(stream.pes_held).saturating_add(held);
    stream.pes_held = held;
    if *total <= limit {
        return;
    }
    let _ = assembler.flush();
    *total = total.saturating_sub(stream.pes_held);
    stream.pes_held = 0;
    stream.pes_assembly = PesAssembly::Damaged;
    report_pes_budget(stream, pid, held, events);
}

/// Resolve a completed PES packet's `(pts, dts)` and drive it through
/// [`advance_track`] (parked/probing) or [`push_live_au`] (already live).
///
/// A PES packet may legally carry neither PTS nor DTS (`PTS_DTS_flags ==
/// '00'`, ISO/IEC 13818-1 §2.4.3.7) — the 2.7.4 constraint only requires them
/// periodically. Such an access unit is interpolated *forward* from the
/// previous one by [`StreamState::frame_period`] (the measured spacing
/// between the last two stamped access units), rather than being handed the
/// previous stamps verbatim: an identical `dts` pair gave the earlier of the
/// two access units `duration = 0` and made the next stamped one absorb the
/// whole gap (r04-W48). The T-STD permits exactly this derivation —
/// "Decoding times tdn(j + 1), tdn(j + 2),... of access units without encoded
/// DTS or PTS fields which directly follow access unit j may be derived from
/// information in the elementary stream" (§2.4.2.6).
///
/// With no measured period yet (fewer than two stamped access units seen) the
/// previous stamps are reused, exactly as before — there is nothing to
/// interpolate from, and inventing a frame rate would fabricate a timeline.
fn on_completed_pes(
    stream: &mut StreamState,
    pid: Pid,
    unit_start: Option<ByteRange>,
    pes_bytes: &bytes::Bytes,
    epoch: &mut ProgramEpoch,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    let Ok((pes, truncation)) = PesPacket::parse_unit(pes_bytes) else {
        let range = unit_start.map(|start| {
            ByteRange::new(
                start.offset(),
                u64::try_from(pes_bytes.len()).unwrap_or(u64::MAX),
            )
        });
        events.push_back(DemuxEvent::damage(stream.damage(
            DamageKind::MediaUnitDropped,
            Severity::Degraded,
            "PES packet",
            range,
        )));
        return Ok(());
    };
    // A unit that ended before its declared `PES_packet_length` is a normal
    // stream join, not lost data: report it so a consumer notices, but keep
    // the samples exactly as received.
    if let Some(short) = truncation {
        stream.report(
            events,
            InputDegradation::PesUnitTruncated {
                declared: short.declared,
                available: short.available,
            },
            EventProvenance {
                pid: Some(pid),
                packet_index: None,
                program_number: None,
            },
        );
    }
    if pes.payload.is_empty() {
        return Ok(());
    }
    // `(pts, dts)` this access unit resolved, and whether either came off the
    // wire — the only values that may update the measured frame period.
    let (pts, dts, stamped) = match pes.header.as_ref() {
        Some(h) => {
            let hp = h.pts.map(|p| p.ticks());
            let hd = h.dts.map(|d| d.ticks());
            match (hp, hd) {
                // Both present (PTS_DTS_flags '11').
                (Some(p), Some(d)) => (p, d, true),
                // PTS only ('10'): DTS defaults to PTS, and the pair is a
                // real observation of the clock.
                (Some(p), None) => (p, p, true),
                // DTS only is not a legal wire combination, but a PES parsed
                // from a stream that set only `DTS` (or an in-band PES the
                // assembler synthesised) still yields one — treat it as
                // stamped, with PTS defaulting to DTS.
                (None, Some(d)) => (d, d, true),
                // Neither: interpolate (§2.4.2.6). Never a clock observation.
                (None, None) => (0, 0, false),
            }
        }
        None => (0, 0, false),
    };
    let (pts, dts) = if stamped {
        // The span to the previous stamped access unit covers one period per
        // access unit between them (`units_since_stamped` counts the *other*
        // units, plus one for this one) — what §2.4.3.7's periodic-only
        // requirement makes the raw difference over-count by.
        //
        // The first stamp after a rebase spans the discontinuity itself, so its
        // "period" is meaningless: the estimate is left alone in that case.
        // Both the interpolation period and the rebase step come from this one
        // measurement, behind one validity gate — only a small forward step is
        // evidence of the stream's own cadence, so a gap or a clock jump cannot
        // become either.
        if let Some(prev) = stream.last_stamped_dts
            && !stream.pending_rebase
        {
            let span = broadcast_common::clock33::wrapping_forward_distance(prev, dts);
            let periods = stream.units_since_stamped.saturating_add(1);
            let period = span / periods;
            // Feed the window with every *plausible* step and take the median:
            // a single late access unit (or one short gap inside the window)
            // then cannot become "the frame period", which is what a
            // last-observation estimate did. An implausible step is not
            // evidence of cadence at all, so it is not recorded.
            if period > 0 && period <= MAX_FRAME_PERIOD_TICKS {
                stream.recent_steps.push(period);
                let median = stream.recent_steps.median();
                stream.frame_period = Some(median);
                stream.last_frame_period = median as i128;
            }
        }
        stream.last_stamped_dts = Some(dts);
        stream.units_since_stamped = 0;
        stream.fallback = (pts, dts);
        stream.has_any = true;
        (pts, dts)
    } else if stream.has_any {
        // Unstamped: continue the timeline one measured frame period past the
        // previous access unit. Until a period has been measured (the first
        // stamped pair may not have arrived yet) the previous stamps are
        // reused, exactly as before this fix — there is nothing to
        // interpolate from, and inventing a frame rate would fabricate a
        // timeline.
        let step = stream.frame_period.unwrap_or(0);
        stream.units_since_stamped = stream.units_since_stamped.saturating_add(1);
        let pts = broadcast_common::clock33::add(stream.fallback.0, step);
        let dts = broadcast_common::clock33::add(stream.fallback.1, step);
        stream.fallback = (pts, dts);
        (pts, dts)
    } else {
        // First access unit on this PID carries no timing at all: nothing to
        // anchor to. The `(0, 0)` returned is a placeholder, marked
        // `DtsSource::Unanchored` below (`WrapState` already treats a leading
        // zero as "no genuine value yet"; a data track delivers the unit
        // untimed) — and it must **not** seed the timeline,
        // because a `(0, 0)` anchor would make the first *stamped* access unit
        // look like a jump of however far the real clock is from zero, and that
        // inflated span would become both the interpolation period and the
        // rebase step. `has_any` stays false, so the next stamped access unit
        // anchors from the wire clock, and `units_since_stamped` still counts
        // this one so a later measurement divides by the right count.
        stream.units_since_stamped = stream.units_since_stamped.saturating_add(1);
        (0, 0)
    };
    let mut lifted = false;
    let mut last_emitted = 0i128;
    if stream.pending_rebase {
        // The first stamp of the new time base lifts the whole timeline by
        // whatever the jump backwards would have been, so decode order stays
        // monotonic across the discontinuity (r04-W50). The indicator may
        // arrive while the *old* base's last unit is still completing, in which
        // case this call is a no-op and the wait continues.
        last_emitted = stream
            .wrap
            .prev_dts_uw
            .saturating_add(stream.wrap.discontinuity_offset);
        let verdict = stream
            .wrap
            .rebase_at_discontinuity(dts, stream.last_frame_period, epoch);
        stream.pending_rebase = verdict == DiscontinuityVerdict::Forward;
        lifted = verdict == DiscontinuityVerdict::Lifted;
    }
    let (pts_uw, dts_uw) = stream.wrap.push(pts, dts, epoch);
    if lifted && let Some(track_id) = stream.live_track() {
        // A rebased time base is a repaired timeline, which the best-effort
        // rule requires publishing beside the break itself (the `Signalled`
        // discontinuity already reported that at the indicator; issue #4196).
        let provenance = EventProvenance {
            pid: Some(pid),
            packet_index: Some(stream.pes_start_offset / TS_PACKET_BYTES),
            program_number: None,
        };
        events.push_back(DemuxEvent::damage(timeline_repair_damage(
            track_id,
            video_step(last_emitted, dts_uw),
            to_ticks(dts_uw),
            provenance,
        )));
    }
    let dts_source = if !stamped && !stream.has_any {
        DtsSource::Unanchored
    } else if !stamped {
        DtsSource::Interpolated
    } else if epoch
        .last_pcr_90k
        .is_some_and(|pcr_base| dts_behind_program_clock(dts, pcr_base))
    {
        DtsSource::TrackLocal
    } else {
        DtsSource::Wire
    };
    let payload = view_of(pes_bytes, pes.payload);
    advance_track(stream, pid, &payload, pts_uw, dts_uw, dts_source, events)
}

/// Drive one reassembled PSI/private section through [`advance_track`]
/// (issue #576) — sections carry no PTS/DTS at all, so `pts_uw`/`dts_uw` are
/// dummy zeros (never read by [`LiveKind::Section`]'s immediate-emit push).
fn on_completed_section(
    stream: &mut StreamState,
    pid: Pid,
    section: &bytes::Bytes,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    if section.is_empty() {
        return Ok(());
    }
    advance_track(stream, pid, section, 0, 0, DtsSource::Interpolated, events)
}

/// [`DemuxEvent`] moved to `crate::ir::event` (media plane step 2e: it is
/// not TS-only — [`crate::flv_stream::StreamingFlvDemux`] emits it too).
/// Re-exported from this path so `transmux::ts_demux::DemuxEvent` keeps
/// resolving unchanged.
pub use crate::ir::{
    AbandonReason, DegradationRecord, DemuxEvent, DiscontinuityKind, EventProvenance,
    InputDegradation, TimelineStep,
};

/// `program_clock_reference`'s native clock rate (ISO/IEC 13818-1 §2.4.3.5) —
/// the `clock_hz` [`DemuxEvent::ClockReference`] carries for every PCR this
/// demuxer emits.
const PCR_CLOCK_HZ: Timescale = broadcast_common::clock33::PCR_TIMESCALE;

/// Per-PID continuity-counter state for [`StreamingTsDemux`] (issue #778).
///
/// Tracks the last-seen CC and its payload bytes for duplicate detection
/// (ISO/IEC 13818-1 §2.4.3.3: a legal duplicate is a re-transmitted packet
/// with same CC + identical payload). Skipping non-payload-bearing packets
/// (AFC `00`/`10`) on this PID, as they do not advance the counter.
#[derive(Debug, Clone)]
struct CcState {
    /// Whether we've seen the first payload-bearing packet for this PID.
    initialized: bool,
    /// Last continuity counter value on this PID (payload-bearing only).
    last_cc: ContinuityCounter,
    /// The whole last packet, for the §2.4.3.3 legal-duplicate comparison —
    /// which is defined over every byte with only the PCR field excepted, so
    /// the payload slice alone is not enough (r04-W49).
    last_packet: Option<[u8; TS_PACKET_SIZE]>,
    /// Whether `last_packet` was itself already accepted as the one legal
    /// repeat of its predecessor: §2.4.3.3 permits "two, and only two
    /// consecutive" packets, so a third identical repeat is a fault.
    dup_used_for_last: bool,
}

/// What [`StreamingTsDemux::check_cc`] concluded about a payload-bearing
/// packet (r04-W49).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CcVerdict {
    /// Feed the packet to the reassembler as normal.
    Deliver,
    /// A legal §2.4.3.3 duplicate: the decoder shall discard it, so its
    /// payload must not reach the reassembler (it would duplicate 184 bytes
    /// inside the access unit under construction).
    Duplicate,
    /// A continuity-counter gap: at least one packet on this PID was lost, so
    /// the access unit currently being reassembled is missing bytes and must
    /// be dropped rather than delivered truncated. The packet itself is still
    /// fed, since a `payload_unit_start` begins a *new* access unit that is
    /// intact from its first byte.
    Gap,
}

/// Event-driven, incremental MPEG-2 Transport Stream demuxer (issue #555) —
/// the one demux core.
///
/// Feed TS bytes of any size/alignment with [`feed`](Self::feed) (backed by
/// [`mpeg_ts::resync::TsResync`], so mid-packet chunk boundaries — down to a
/// single byte at a time — and 204-byte RS-coded input are both handled
/// transparently); drain [`DemuxEvent`]s with [`poll_event`](Self::poll_event);
/// call [`finish`](Self::finish) once, at end of input, to flush trailing
/// partial access units.
///
/// # Memory
///
/// Per-PID PES reassembly + PSI section-reassembly state, one pending
/// (duration-incomplete) sample per live video/data track, and — until a
/// track's codec config first becomes recoverable — a small backlog of that
/// PID's buffered access units. Every one of these is bounded by the
/// caller's [`TsDemuxLimits`]: the PES unit buffer by `max_pes_unit_bytes`,
/// each PID's probe backlog by `max_probe_backlog_bytes` and all of them
/// together by `max_probe_backlog_total_bytes` (a PID past either is
/// abandoned and reported). In real broadcast streams parameter sets / frame
/// headers appear in the first access unit or two, so the probe backlog is
/// tiny in practice.
///
/// One more source has the same shape: a captured excerpt need not start at
/// a clean PAT/PMT boundary, so a PID's own payload can arrive on the wire
/// before its PMT registration has finished reassembling (observed in a
/// committed real DVB capture). Those payloads are held in `unattributed`
/// (keyed by PID) and replayed the instant that PID's PMT entry resolves —
/// restoring the full-file view the old two-pass batch demuxer had "for
/// free". A PID that never appears in any PMT (e.g. an unrelated service's
/// traffic in a full-multiplex capture) is FIFO-evicted once the total
/// buffered size exceeds a fixed byte cap (`MAX_UNATTRIBUTED_BYTES`), keeping
/// this buffer bounded regardless of stream length; null packets (PID `0x1FFF`)
/// are excluded from it entirely.
///
/// Track IDs / `TrackAdded` order follow PMT declaration order (codec tracks
/// first, then data tracks, each group in PMT order — the old batch
/// demuxer's invariant, see `TrackState`), tracked via `codec_order` /
/// `data_order` / `resolved`; these hold one `u16` PID per known ES, not
/// per-sample data, so they stay tiny regardless of stream length.
///
/// The one exception to strict PMT order is a *non-video* head PID whose probe
/// has seen `PROBE_HEAD_BLOCK_AUS` (512) access units without resolving: the
/// PIDs behind it are promoted past it (it gets a later id if it ever
/// resolves). A *video* head is never stepped over — a long GOP legitimately
/// takes that long, and a video PID must keep the lower track id (track 1 for
/// a video-first PMT), which `ts_hls`/`multimux` rely on. A video that never
/// resolves is bounded by the 4 MiB probe-backlog cap instead (it is then
/// abandoned and the PIDs behind it proceed) — unless it is *silent*: a
/// declared PID (of any codec) that has delivered no payload packet at all for
/// while the PIDs behind it have parked `SILENT_HEAD_PARKED_BYTES` (2 MiB) in
/// total is stepped over too, since nothing would ever grow toward the cap. A stepped-over PID counts
/// toward [`DemuxEvent::TracksResolved`] and, if it resolves later, is promoted
/// with a later track id and re-arms that signal.
///
/// # Chunk-size invariance
///
/// The event stream is a function of the input *bytes*, not of how they are
/// split across [`feed`](Self::feed) calls: for any partition of the same
/// input (1 byte at a time, 188-byte packets, 189, 64 KiB, random sizes) the
/// complete sequence of [`DemuxEvent`]s — kinds, order, track ids,
/// provenance, and every sample's `pts`/`dts`/`duration`/bytes — is identical,
/// and so is the result of draining with [`poll_event`](Self::poll_event) after
/// every `feed` versus only after [`finish`](Self::finish). Input need not
/// start on a packet boundary (`TsResync` locks on `0x47`); an event is never
/// withheld waiting for "the rest of a chunk". This is pinned by
/// `tests/it/streaming_chunk_invariance.rs` (whole buffer vs 1, 7, 187, 188, 189,
/// 1000, 65536 B and 32 fixed-seed random chunkings, over audio+video,
/// multi-track, discontinuity and track-update captures). Only the *moment*
/// (which `feed` call) an event becomes pollable depends on chunking, never
/// its content or position in the sequence.
///
/// # Event semantics worth knowing
///
/// - **`TrackAdded`** fires once per track, once its codec config is
///   recoverable (PMT order for codec tracks, then data tracks; see
///   `TrackState`). The `track_id` is stable for the life of the PID.
/// - **`TrackUpdated`** carries the track's full current [`TrackSpec`] on the
///   *same* `track_id` and fires in two cases: (1) the PMT-derived metadata
///   changed (its `es_info_descriptors`, e.g. a corrected language) with the
///   codec config unchanged (#774); (2) the in-band AVC/HEVC parameter sets or
///   the AAC ADTS header changed (SD↔HD switch, re-encode) so the config
///   itself differs (r04-W51) — treat it as "rebuild the init segment /
///   decoder". An unchanged repeat of a parameter set emits nothing.
///   A whole-input collector folds these into the final track spec.
/// - **`Discontinuity`** says the *timeline or data* is not continuous at this
///   point, and carries a [`DiscontinuityKind`]: `Signalled` — an adaptation
///   field `discontinuity_indicator` (§2.4.3.5) on any packet (`track` is the
///   PID's track when already resolved, else `None`); when that packet's PID is
///   a program's PCR_PID, that program's elementary streams are re-based so
///   the first sample of the new time base continues one nominal frame period
///   past the last emitted `dts` (sample timestamps stay monotonic across the
///   seam; a forward step is left untouched). `TimelineReanchored` — one
///   track's timeline was re-anchored and its timestamps *do* jump at this
///   point: a live audio track's frame-exact clock drifted past a threshold
///   (splice, encoder restart), or any track's decode timestamp stepped
///   backwards. The event is per track (`track` names the one that stepped),
///   so a multi-track break publishes one event per affected track, each with
///   the packet that began the new time base, and a
///   `DamageKind::TimelineRepaired` report beside it (issue #4196).
///   `BudgetExceeded` — a caller-supplied PES unit cap or the
///   probe backlog cap was hit and in-flight data was dropped. A consumer
///   should flush/resync its decoder on `Discontinuity`;
///   [`LiveJoin::rejoin`](crate::LiveJoin::rejoin) is the video-side helper.
///   Transport errors (TEI) and continuity-counter gaps are **not**
///   `Discontinuity`: they are [`DemuxEvent::InputDegraded`].
/// - **`ClockReference`** is every PCR on a program's PMT-announced `PCR_PID` (issue #1354; see [`DemuxEvent::ClockReference`] for the pre-PMT policy), carrying `provenance.program_number`, with `discontinuous` set on the packet
///   that carries the indicator.
pub struct StreamingTsDemux {
    resync: TsResync,
    packet_index: u64,
    /// Cap on queued [`DemuxEvent::InputDegraded`] events, the caller's
    /// [`TsDemuxLimits::max_degraded_events`].
    degraded_cap: usize,
    /// `InputDegraded` events dropped because `degraded_cap` was reached.
    degraded_dropped: u64,
    /// Leading `events` entries already counted against `degraded_cap`.
    queue_scanned: usize,
    /// `InputDegraded` events among those `queue_scanned` entries.
    degraded_queued: usize,
    pat_reasm: SectionReassembler,
    pmt_reasm: BTreeMap<Pid, PmtState>,
    /// The PAT version being received, section by section.
    pat_receiving: PatReceiving,
    /// The PMT PIDs the last complete PAT listed: the baseline the next one
    /// is diffed against.
    pat_applied: BTreeSet<Pid>,
    es_seen: BTreeSet<Pid>,
    streams: BTreeMap<Pid, StreamState>,
    /// One 33-bit unroll epoch per program (keyed by PMT PID), shared by all
    /// of that program's elementary streams.
    program_epochs: BTreeMap<Pid, ProgramEpoch>,
    /// Payloads for a PID not yet classified as PAT/PMT/a known ES — a real
    /// capture excerpt need not start at a clean PAT/PMT boundary, so an ES's
    /// own packets can arrive before its PMT registration completes (see the
    /// module-level `# Memory` note). Replayed into the new [`StreamState`]
    /// the moment that PID is discovered in a PMT, restoring the same
    /// full-file view the old two-pass batch demuxer had for free. FIFO-bounded
    /// by [`TsDemuxLimits::max_unattributed_bytes`] (see `unattributed_order` /
    /// `unattributed_bytes`).
    unattributed: BTreeMap<Pid, VecDeque<PendingPacket>>,
    /// ES PIDs whose declaration was withdrawn by an applied PMT diff, and
    /// which no PMT has declared since. Payload arriving on such a PID is
    /// dropped outright rather than buffered into `unattributed`: that buffer
    /// is strictly a *pre*-registration replay window, and replaying
    /// post-removal orphan traffic into a later re-registration would deliver
    /// stale bytes as the re-added track's first samples and anchor its
    /// `start_decode_time` in the past. Cleared per PID by
    /// [`Self::register_new_es`]. Bounded by the 13-bit PID space.
    removed_pids: BTreeSet<Pid>,
    /// Which PMT PIDs currently declare each elementary PID — the refcount
    /// behind PMT-diff removal. `streams`/`es_seen` are global but `applied_es`
    /// is per-PMT, so without this a PID declared by two programs is torn down
    /// the moment *either* program's PMT stops listing it.
    es_declarers: BTreeMap<Pid, BTreeSet<Pid>>,
    /// One entry per buffered `unattributed` payload, in insertion order — the
    /// FIFO eviction queue backing [`TsDemuxLimits::max_unattributed_bytes`]. Stale entries
    /// (for a PID already replayed into `streams`) are skipped harmlessly when
    /// popped.
    unattributed_order: VecDeque<u16>,
    /// Running total of bytes held in `unattributed`, kept in sync on push,
    /// eviction, and replay to enforce [`TsDemuxLimits::max_unattributed_bytes`].
    unattributed_bytes: usize,
    /// Entries of `unattributed_order` whose PID's buffer has since been
    /// replayed or dropped; compacted away once they outnumber the live ones.
    unattributed_stale: usize,
    /// Codec-track PIDs, in PMT discovery order.
    codec_order: Vec<Pid>,
    /// Data-track (opaque PES, issue #557) PIDs, in PMT discovery order.
    data_order: Vec<Pid>,
    /// PIDs that have reached a final disposition: promoted to `Live` (a
    /// track_id assigned and `TrackAdded` fired) or abandoned (config never
    /// recoverable / no access units ever arrived, concluded at `finish()`).
    resolved: BTreeSet<Pid>,
    /// Unresolved `Probing` heads that [`PROBE_HEAD_BLOCK_AUS`] (or
    /// half the backlog bound) stepped over. Disjoint from `resolved`.
    /// They count toward [`DemuxEvent::TracksResolved`] (the declared set is
    /// "stable enough": nothing more is being waited on) but are *not*
    /// resolved: such a PID is still promoted, with a `TrackAdded` and its
    /// whole backlog, if it later resolves, and that promotion re-arms
    /// `TracksResolved` so a consumer learns of the late track.
    skipped: BTreeSet<Pid>,
    next_track_id: TrackId,
    events: VecDeque<DemuxEvent>,
    /// Monotonic track-set generation (issue #774): bumped exactly once per
    /// *applied* PMT diff (add/update/remove), never per PID count. This is
    /// the [`DemuxEvent::TracksResolved`] de-dup key — a PID count is not
    /// reliable (a removal immediately followed by an addition can return the
    /// count to a previously-seen value, which a count-keyed de-dup would
    /// wrongly treat as "already signalled").
    generation: u32,
    /// The [`generation`](Self::generation) value at which
    /// [`DemuxEvent::TracksResolved`] last fired, if ever — re-arms whenever
    /// `generation` advances past this value (issue #624 original mechanism;
    /// re-keyed off `generation` instead of a PID count by issue #774).
    tracks_resolved_signalled_at: Option<u32>,
    /// Per-PID continuity-counter state for `InputDegraded::ContinuityGap`
    /// detection (issue #778). Only populated for payload-bearing, non-null
    /// packets; non-payload-bearing packets (AFC `00`/`10`) are skipped and do
    /// not create entries or advance the counter. Null PID (0x1FFF) is always
    /// excluded. Removing a PID removes its state: a PMT that toggles an ES
    /// PID must not leak one 188-byte packet record per flip.
    cc_states: BTreeMap<Pid, CcState>,
    afd_persistence: AfdPersistence,
    strict_pmt_order: bool,
    /// The input-packet index from which a promotion pass can change its
    /// outcome without a packet on a waiting PID (a stepped-over head's
    /// timeout); `None` when only such a packet can. Recomputed by every
    /// pass, so a packet on a PID already `Live` costs no pass.
    promote_deadline: Option<u64>,
    /// Bytes allocated across every PID's in-progress PES buffer, the sum of
    /// [`StreamState::pes_held`] against [`TsDemuxLimits::max_pes_total_bytes`].
    pes_total: usize,
    /// Whether a programme over [`TsDemuxLimits::max_programs`] has been
    /// reported since the count last fell below it.
    programs_over: bool,
    /// As `programs_over`, for [`TsDemuxLimits::max_es_pids`].
    es_over: bool,
    /// The caller's memory bounds.
    limits: TsDemuxLimits,
    /// An upper bound on the bytes held across every PID's probe backlog:
    /// raised as a backlog grows, recounted when it passes
    /// [`TsDemuxLimits::max_probe_backlog_total_bytes`].
    backlog_estimate: usize,
    /// What each [`Damage`] this demuxer publishes means to the caller.
    damage_policy: DamagePolicy,
    /// The `stream_type` each declared PID's PMT entry last stated, for the
    /// report of a stream that never yielded an intact unit.
    es_stream_types: BTreeMap<Pid, u8>,
}

/// Per-PMT-PID reassembly + version-diffing state (issue #774): the
/// `program_number` this PID was learned under from the PAT (a defensive
/// cross-check against the PMT section's own `program_number`), the last
/// **applied** `version_number` (so a carousel-repeated identical-version
/// section — PMTs repeat several times a second on a real broadcast — is
/// parsed but never re-diffed), and the ES PID set this PMT last applied (the
/// diff baseline: only PIDs *this* PMT declared can be removed by it, never
/// another program's).
struct PmtState {
    reasm: SectionReassembler,
    program_number: u16,
    /// The program's `PCR_PID` (§2.4.4.9 Table 2-33), or `None` until a PMT
    /// has been applied. A system time-base discontinuity is signalled on this
    /// PID (§2.4.3.5), and only this program's elementary streams are rebased
    /// by it (r04-W50 review).
    pcr_pid: Option<Pid>,
    last_applied_version: Option<u8>,
    applied_es: BTreeSet<Pid>,
}

/// The caller's memory bounds for [`StreamingTsDemux`]. There is no default:
/// the caller states each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TsDemuxLimits {
    /// Ceiling on one PID's in-progress PES buffer, or `None` for none. A PES
    /// runs from one `payload_unit_start_indicator` to the next
    /// ([`mpeg_pes::PesAssembler`]'s doc), and the unbounded-video case
    /// (`PES_packet_length = 0`) has no in-band length, so a PID that never
    /// sends another PUSI grows that buffer for the life of the stream: a
    /// caller that treats its input as hostile sets a ceiling. A unit that
    /// would grow past it is dropped (never emitted), a
    /// [`DemuxEvent::Discontinuity`] with
    /// [`DiscontinuityKind::BudgetExceeded`] is raised for the PID, and
    /// reassembly resyncs at the next PUSI. Section buffering needs no
    /// equivalent: [`mpeg_ts::ts::SectionReassembler`] is bounded by
    /// `section_length`.
    pub max_pes_unit_bytes: NonZeroUsize,
    /// Bytes of access units one PID may hold while its codec config is
    /// still unknown or its track waits its declaration-order turn. A PID
    /// past it is abandoned ([`DemuxEvent::TrackAbandoned`] with
    /// [`AbandonReason::BudgetExceeded`]); half of it is also where a silent
    /// or unframeable video head stops holding the PIDs behind it. A silent
    /// or sparse non-video head is bounded by
    /// [`Self::max_step_over_bytes`] instead.
    pub max_probe_backlog_bytes: usize,
    /// Most input a silent or sparse non-video PID may hold the PIDs behind
    /// it for, in bytes; a silent head is stepped over at half of it. Kept
    /// apart from [`Self::max_probe_backlog_bytes`] because that bound is
    /// sized for one 4K access unit, which says nothing about how long a
    /// stalled head should keep later tracks waiting. The presets carry the
    /// pre-#4809 per-PID backlog: 1 MiB on Embedded, 4 MiB elsewhere.
    pub max_step_over_bytes: usize,
    /// Bytes of access units all PIDs together may hold that way. A PMT
    /// names the PIDs, so without this a hostile one multiplies
    /// [`Self::max_probe_backlog_bytes`]; the PID whose backlog takes the
    /// total past it is abandoned the same way.
    pub max_probe_backlog_total_bytes: usize,
    /// Bytes of payload held for PIDs no PMT has claimed yet (a capture that
    /// starts before its PAT/PMT); past it the oldest payloads are evicted.
    pub max_unattributed_bytes: usize,
    /// [`DemuxEvent::InputDegraded`] events that may sit undrained in the
    /// queue. Once this many are queued, further `InputDegraded` events are
    /// dropped and counted in
    /// [`StreamingTsDemux::degraded_events_dropped`] instead of growing the
    /// queue; every other event kind is unaffected (their volume is bounded
    /// by the input itself, and dropping a sample or track event would corrupt
    /// the stream). The cap is enforced at the end of each `feed`/`finish`, so
    /// one call may transiently queue more than this.
    pub max_degraded_events: usize,
    /// Programmes (PMT PIDs named by the PAT) tracked at once. A programme
    /// past it is reported as [`DamageKind::LimitReached`] and not followed,
    /// so a PAT naming thousands of them cannot grow the per-programme state.
    pub max_programs: usize,
    /// Elementary PIDs declared by the PMTs and tracked at once. A PID past
    /// it is reported as [`DamageKind::LimitReached`] and not followed.
    pub max_es_pids: usize,
    /// Bytes the in-progress PES buffers of every PID may hold together,
    /// counted by capacity (what is allocated, not what has arrived). The
    /// PID whose buffer takes the total past it loses its unit, with a
    /// [`DiscontinuityKind::BudgetExceeded`] and a
    /// [`DamageKind::LimitReached`], and resynchronises at its next PUSI.
    pub max_pes_total_bytes: usize,
    /// What becomes of an elementary-stream unit that lost packets (a
    /// continuity gap inside it) or ended short of its declared length, for
    /// live packets and for packets held from before their PMT alike. Not a
    /// bound: it rides in this struct because every consumer already passes
    /// the struct down. [`UnitLossPolicy::Drop`] drops the unit and reports
    /// the loss;
    /// [`UnitLossPolicy::DeliverFlagged`] delivers it with
    /// [`SampleFlags::damaged`] set and a [`DamageKind::MediaUnitDamaged`]
    /// report. A scrambled packet is dropped and reported under both.
    pub damaged_units: UnitLossPolicy,
}

impl TsDemuxLimits {
    /// These limits with the damaged-unit policy set to `damaged_units`.
    #[must_use]
    pub const fn with_damaged_units(mut self, damaged_units: UnitLossPolicy) -> Self {
        self.damaged_units = damaged_units;
        self
    }
}

/// Lock after five consecutive sync bytes at a 188-, 192- or 204-byte stride
/// (the values `TsResync` always used).
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::standard()
    .with_confirmations(
        match core::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
            Some(n) => n,
            None => core::num::NonZeroUsize::MIN,
        },
    )
    .with_strides(&mpeg_ts::resync::PacketStride::ALL)
    .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow);

