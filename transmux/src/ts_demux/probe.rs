use super::*;
/// Bytes of the earlier access units an audio probe keeps/joins at a PES
/// boundary for the header-only framings (MPEG audio, ADTS, AC-3, DTS): a frame
/// header is at most a dozen or so bytes (DTS core's 88-bit fixed fields are the
/// longest), so a window this size across the boundary catches a header split
/// there (issue #1160).
pub(super) const AUDIO_PROBE_BOUNDARY_BYTES: usize = 16;

/// A re-walk is only worth it when the held window grew by at least an eighth
/// since the last one.
pub(super) const EAC3_PROBE_GROWTH_DIVISOR: usize = 8;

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
pub(super) const EAC3_PROBE_MAX_FRAMES: usize = 16;

/// Access units a `Probing` PID may hold back later-ranked `Parked` PIDs. PMT
/// declaration order is kept whenever the earlier PID resolves in time, but a
/// probe that has seen this many access units without resolving no longer
/// blocks them: they are promoted past it, and it is promoted whenever (if
/// ever) it does resolve. An implementation bound. It applies to non-video
/// heads only: a *video* probe legitimately waits a whole GOP for its
/// parameter sets, and skipping it would give the video a later track id than
/// audio PIDs that were promoted past it, so a video head blocks until it
/// resolves or [`TsDemuxLimits::max_probe_backlog_bytes`] abandons it.
pub(super) const PROBE_HEAD_BLOCK_AUS: u32 = 512;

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
pub(super) const SILENT_HEAD_PARKED_BYTES: usize = MAX_PROBE_BACKLOG_BYTES / HEAD_STEP_OVER_DIVISOR;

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
pub(super) const STUCK_HEAD_OWN_BYTES: usize = MAX_PROBE_BACKLOG_BYTES / HEAD_STEP_OVER_DIVISOR;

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
pub(super) const EAC3_PROBE_FULL_WALKS: u32 = 4096;

/// The most an E-AC-3 probe holds: [`EAC3_PROBE_MAX_FRAMES`] syncframes of at
/// most `2^11` 16-bit words each (ETSI TS 102 366 Annex E §E.1.3.1.3 `frmsiz`),
/// plus a header's worth.
pub(super) const EAC3_PROBE_TAIL_MAX: usize =
    EAC3_PROBE_MAX_FRAMES * 2 * 2048 + AUDIO_PROBE_BOUNDARY_BYTES;

/// The window to retry an audio config probe over when the newest access unit
/// alone did not resolve (see [`StreamState::probe_tail`]); `None` when there is
/// nothing held to join (or the codec is not an audio one).
pub(super) fn audio_probe_window(codec: Codec, tail: &[u8], latest: &[u8]) -> Option<Vec<u8>> {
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
pub(super) fn audio_probe_next_tail(codec: Codec, tail: &[u8], latest: &[u8]) -> Vec<u8> {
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
pub(super) fn eac3_probe_tail(all: &[u8]) -> Vec<u8> {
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
pub(super) fn first_eac3_independent_offset(data: &[u8], crc: bool) -> Option<usize> {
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
pub(super) enum Eac3Accept {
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
pub(super) fn eac3_probe_result(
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
pub(super) fn first_sync_offset<F: FrameSync>(data: &[u8]) -> Option<usize> {
    (0..data.len()).find(
        |&at| matches!(F::parse(&data[at..]), SyncParse::Frame(_, len) if len >= F::MIN_FRAME_LEN),
    )
}
