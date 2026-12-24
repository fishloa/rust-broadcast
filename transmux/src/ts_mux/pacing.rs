use super::*;

/// The PCR-only adaptation field's content length, in bytes after the
/// `adaptation_field_length` byte: the 1-byte flags field + the 6-byte PCR
/// (§2.4.3.4 / §2.4.3.5). No payload follows, so the packet carries
/// `adaptation_field_control` `10`.
pub(super) const PCR_ONLY_AF_LEN: usize = 1 + PCR_FIELD_LEN;

/// Maximum interval between two consecutive PCRs of one PID, in 90 kHz ticks.
/// ISO/IEC 13818-1 §2.4.2.2 allows up to 100 ms; TR 101 290 indicator 2.3
/// flags a repeat beyond 40 ms as an error, so this muxer targets the stricter
/// bound. Used only to decide where a PCR-only packet is needed.
pub(super) const MAX_PCR_INTERVAL_TICKS: u64 = PCR_INTERVAL_MS * TS_CLOCK_HZ / 1000;

/// See [`MAX_PCR_INTERVAL_TICKS`].
pub(super) const PCR_INTERVAL_MS: u64 = 40;

/// The §2.4.2.2 bound itself, 100 ms in 90 kHz ticks: while the PCR track's
/// new time base waits for its first sample, the old base's clock is kept
/// alive at this spacing only, so the gap into the new base takes no more
/// fills than the bound requires.
pub(super) const PCR_BOUND_TICKS: u64 = PCR_BOUND_MS * TS_CLOCK_HZ / 1000;

/// See [`PCR_BOUND_TICKS`].
pub(super) const PCR_BOUND_MS: u64 = 100;

/// Insert PCR-only TS packets on `pcr_pid` wherever the gap between two
/// consecutive PCRs exceeds [`MAX_PCR_INTERVAL_TICKS`], so the §2.4.2.2
/// repetition bound holds even when the PCR PID's own PES packets are sparse.
///
/// `pcr_stamps` holds, ascending, the interleave sort keys of the packets that
/// already carry a PCR. Each inserted packet is a TS packet with an adaptation
/// field carrying the PCR and `payload_flag = 0` (§2.4.3.3: such a packet does
/// **not** increment the continuity counter, so the CC state of `pcr_pid` is
/// unchanged), placed at the gap's midpoint key so it interleaves in order.
#[cfg(feature = "hls")]
pub(super) fn emit_pcr_only_packets(
    pcr_pid: Pid,
    pcr_stamps: &mut [u64],
    max_fill_ticks: u64,
    tagged: &mut Vec<TaggedPacket>,
) {
    if pcr_stamps.is_empty() {
        return;
    }
    pcr_stamps.sort_unstable();
    let mut insertions: Vec<u64> = Vec::new();
    for w in pcr_stamps.windows(PCR_STAMP_PAIR_LEN) {
        let (a, b) = (w[0], w[1]);
        if b - a <= MAX_PCR_INTERVAL_TICKS || b - a > max_fill_ticks {
            continue;
        }
        // One PCR-only packet every MAX_PCR_INTERVAL_TICKS, starting one interval
        // after `a` so no gap in the result exceeds the bound. A packet's
        // interleave key and its PCR are the same 90 kHz decode time here (the
        // real packets' PCR is their sample's rescaled DTS, which is exactly
        // their sort key), so both use `t`.
        let mut t = a + MAX_PCR_INTERVAL_TICKS;
        while t < b {
            insertions.push(t);
            t += MAX_PCR_INTERVAL_TICKS;
        }
    }
    if insertions.is_empty() {
        return;
    }
    // A PCR-only packet carries no payload, so §2.4.3.3 says it does not
    // increment the PID's continuity counter: it must repeat the CC of the last
    // payload-bearing packet on that PID *before it*. Collect the (sort key, CC)
    // of this PID's existing packets, ascending, so each insertion can look its
    // own predecessor up.
    let mut cc_at: Vec<(u64, u8)> = tagged
        .iter()
        .filter(|tp| TsHeader::parse(&tp.packet).is_ok_and(|h| h.pid == pcr_pid))
        .map(|tp| (tp.order, tp.packet[CC_OFFSET] & CC_MASK))
        .collect();
    cc_at.sort_by_key(|&(k, _)| k);

    for t in insertions {
        let cc = cc_at
            .iter()
            .rfind(|&&(k, _)| k <= t)
            .map(|&(_, cc)| cc)
            .unwrap_or(0);
        let mut pkt = [STUFFING_BYTE; TS_PACKET_SIZE];
        // A real packet stamps the PCR `PCR_LEAD_TICKS` behind its DTS, so pass
        // `t + PCR_LEAD_TICKS` to `pcr_for` to land the PCR exactly on `t`.
        write_pcr_only_packet(
            &mut pkt,
            pcr_pid,
            ContinuityCounter::from_wire_masked(cc),
            pcr_for(t + PCR_LEAD_TICKS),
            false,
        );
        tagged.push(TaggedPacket {
            order: t,
            track_index: TIELESS,
            packet: pkt,
            psi: None,
        });
    }
}

/// Write a PCR-only TS packet: an adaptation field with the PCR and no payload
/// (`adaptation_field_control` `10`), optionally marking a time-base
/// discontinuity. §2.4.3.3 / §2.4.3.4 / §2.4.3.5.
pub(super) fn write_pcr_only_packet(
    pkt: &mut [u8; TS_PACKET_SIZE],
    pid: Pid,
    cc: ContinuityCounter,
    pcr: Pcr,
    discontinuity: bool,
) {
    let hdr = TsHeader {
        tei: false,
        pusi: false,
        pid,
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::AdaptationOnly,
        continuity_counter: cc,
    };
    hdr.serialize_into(&mut pkt[..4]).expect("4-byte TS header");
    pkt[AF_LENGTH_OFFSET] = PCR_ONLY_AF_LEN as u8;
    let mut field = AdaptationField::new();
    field.pcr = Some(pcr);
    field.discontinuity_indicator = discontinuity;
    field
        .serialize_into(&mut pkt[AF_FLAGS_OFFSET..])
        .expect("adaptation field fits the packet");
}

/// The `adaptation_field_length` of a packet whose whole remaining bytes are
/// its adaptation field (§2.4.3.4).
pub(super) const AF_ONLY_LEN: usize = TS_PACKET_SIZE - TS_HEADER_LEN - 1;

/// Write an adaptation-field-only TS packet (`adaptation_field_control` `10`)
/// carrying the `discontinuity_indicator` and nothing else, for a packet that
/// cannot gain an adaptation field of its own. §2.4.3.3 / §2.4.3.5.
pub(super) fn write_discontinuity_only_packet(pkt: &mut [u8; TS_PACKET_SIZE], pid: Pid, cc: u8) {
    let hdr = TsHeader {
        tei: false,
        pusi: false,
        pid,
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::AdaptationOnly,
        continuity_counter: ContinuityCounter::from_wire_masked(cc),
    };
    hdr.serialize_into(&mut pkt[..4]).expect("4-byte TS header");
    pkt[AF_LENGTH_OFFSET] = AF_ONLY_LEN as u8;
    let mut field = AdaptationField::new();
    field.discontinuity_indicator = true;
    field
        .serialize_into(&mut pkt[AF_FLAGS_OFFSET..])
        .expect("adaptation field fits the packet");
}

/// Rescale `ticks` from a track's `timescale` to the 90 kHz TS clock, rounding to
/// nearest, and reduce modulo the 33-bit timestamp field.
pub(super) fn rescale(ticks: u64, timescale: broadcast_core::timescale::Timescale) -> u64 {
    rescale_for_ordering(ticks, timescale) % TS_TIMESTAMP_MOD
}

/// Rescale a possibly-negative tick count (used for `pts = dts + composition`),
/// clamping negatives to 0, then reduce modulo the 33-bit field.
pub(super) fn rescale_signed(ticks: i64, timescale: broadcast_core::timescale::Timescale) -> u64 {
    if ticks <= 0 {
        return 0;
    }
    rescale(ticks as u64, timescale)
}

/// Rescale `ticks` from a track's `timescale` to the 90 kHz TS clock,
/// rounding to nearest, **without** reducing modulo the 33-bit timestamp
/// field — used only as [`TaggedPacket`]'s interleave-order key, never
/// written to the wire (that is [`rescale`]'s job, which must wrap at 2^33
/// per §2.4.3.7). `ticks` (a track's own cumulative decode time, summed only
/// from non-negative sample durations) is monotonically non-decreasing by
/// construction; this function preserves that so the global interleave sort
/// never reorders one track's own packets against each other, even once its
/// cumulative decode time would cross the 33-bit wrap point (issue #576: an
/// opaque `CodecConfig::Data` track's recovered durations are untrusted
/// input that can otherwise do exactly that).
pub(super) fn rescale_for_ordering(
    ticks: u64,
    timescale: broadcast_core::timescale::Timescale,
) -> u64 {
    rescale_u64(ticks, timescale, TS_CLOCK, Rounding::Nearest)
}

/// Build the elementary-stream PES payload for one sample:
/// AVC/HEVC → length-prefixed NAL back to Annex B (prepending parameter
/// sets/AUD only when absent so the stream stays self-decodable); AAC → the
/// raw frame re-wrapped in an ADTS header; MPEG-2 video, MPEG-1/2 audio, other
/// audio, and a PES-carried opaque [`CodecConfig::Data`] sample (issue #576)
/// → the raw frame/payload verbatim (already self-framed byte streams — no
/// NAL length-prefixing to undo). Never called for a section-carried
/// `EsKind::Data` — those samples are whole PSI sections, packetised directly
/// by the caller instead ([`SectionPacketiser`]).
pub(super) fn build_es_payload(plan: &EsPlan, sample: &Sample) -> Result<Vec<u8>> {
    match plan.kind {
        EsKind::Avc => {
            let au = build_annexb_au(
                &sample.data,
                sample.flags.is_sync,
                &plan.avc_sps_pps,
                |n| nal_unit_type(NalCodec::Avc, n),
                |n| n.first().map(|b| b & NAL_TYPE_MASK) == Some(H264_NAL_AUD),
            )?;
            ensure_avc_aud(au)
        }
        EsKind::Hevc => {
            let au = build_annexb_au(
                &sample.data,
                sample.flags.is_sync,
                &plan.hevc_vps_sps_pps,
                |n| nal_unit_type(NalCodec::Hevc, n),
                |n| nal_unit_type(NalCodec::Hevc, n) == Some(HEVC_NAL_AUD),
            )?;
            ensure_hevc_aud(au)
        }
        EsKind::Vvc => {
            let au = build_annexb_au(
                &sample.data,
                sample.flags.is_sync,
                &plan.vvc_param_sets,
                |n| nal_unit_type(NalCodec::Vvc, n),
                |n| nal_unit_type(NalCodec::Vvc, n) == Some(VVC_NAL_AUD),
            )?;
            ensure_vvc_aud(au)
        }
        EsKind::Ac4 => Ok(broadcast_bitstream::ac4_syncframe::build_syncframe(
            &sample.data,
        )?),
        EsKind::Aac => {
            let asc = plan
                .asc
                .as_ref()
                .ok_or(Error::InvalidInput("AAC ES has no AudioSpecificConfig"))?;
            let frame_len_usize = sample.data.len() + ADTS_HEADER_SIZE;
            let frame_len: u16 = frame_len_usize.try_into().map_err(|_| {
                Error::InvalidValue(InvalidValue::new(
                    "frame_len",
                    frame_len_usize as u64,
                    "exceeds ADTS 13-bit frame_length maximum (8191)",
                ))
            })?;
            let header = asc.to_adts_header(frame_len)?;
            let mut out = Vec::with_capacity(header.len() + sample.data.len());
            out.extend_from_slice(&header);
            out.extend_from_slice(&sample.data);
            Ok(out)
        }
        EsKind::Mpeg2Video
        | EsKind::MpegAudio { .. }
        | EsKind::Ac3
        | EsKind::Eac3
        | EsKind::Dts
        | EsKind::MpegH
        | EsKind::Data { .. } => Ok(sample.data.to_vec()),
    }
}

/// Convert a length-prefixed video sample to an Annex B access unit, prepending
/// the parameter sets `sps_pps` to a `is_sync` (keyframe) access unit that does
/// lacks one of their kinds, so the TS video AU is independently decodable. All
/// of them go in, ahead of any the access unit has, which then take precedence.
///
/// When the IR sample already carries its SPS/PPS in-band (as a
/// [`StreamingTsDemux`](crate::StreamingTsDemux)-sourced keyframe does — it preserves every NAL of
/// the access unit) nothing is inserted, so the length↔Annex B round-trip stays
/// byte-identical NAL-for-NAL. Inserted parameter sets are placed after a leading
/// Access Unit Delimiter (ISO/IEC 14496-10 §7.4.1.2.3 AU order), each with a
/// 4-byte start code — the canonical Annex B form the demuxer re-splits.
pub(super) fn build_annexb_au<F, G>(
    length_prefixed: &[u8],
    is_sync: bool,
    param_sets: &[Vec<u8>],
    nal_type: F,
    is_aud: G,
) -> Result<Vec<u8>>
where
    F: Fn(&[u8]) -> Option<u8>,
    G: Fn(&[u8]) -> bool,
{
    let nals = iter_length_prefixed_nals(length_prefixed)?;

    let lacks = |set: &Vec<u8>| !nals.iter().any(|n| nal_type(n) == nal_type(set));
    let needs_params = is_sync && param_sets.iter().any(lacks);

    if !needs_params {
        // Straight, byte-exact rewrite of the existing NAL sequence.
        return Ok(length_prefixed_to_annexb(length_prefixed)?);
    }

    // Insert the parameter sets after a leading AUD (if any), before the slices.
    let mut out = Vec::with_capacity(length_prefixed.len() + total_param_len(param_sets));
    let mut inserted = false;
    for nal in &nals {
        if !inserted && !is_aud(nal) {
            append_param_sets(&mut out, param_sets);
            inserted = true;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }
    if !inserted {
        // Access unit was only an AUD (degenerate) — still emit the params.
        append_param_sets(&mut out, param_sets);
    }
    Ok(out)
}

/// Total Annex B length the parameter sets add (4-byte start code each).
pub(super) fn total_param_len(sps_pps: &[Vec<u8>]) -> usize {
    sps_pps.iter().map(|p| NAL_LENGTH_SIZE + p.len()).sum()
}

/// Append each parameter set as a 4-byte-start-code Annex B NAL.
pub(super) fn append_param_sets(out: &mut Vec<u8>, sps_pps: &[Vec<u8>]) {
    for p in sps_pps {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(p);
    }
}

/// 4-byte Annex B start code.
pub(super) const ANNEXB_START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Ensure the first Annex B NAL of `au` is an AVC Access Unit Delimiter,
/// prepending the canonical `00 00 00 01 09 F0` when it is not.
///
/// H.222.0 §2.14.1 constrains an AVC stream carried in a transport stream: "Each
/// AVC access unit shall contain an access unit delimiter NAL Unit", and H.264
/// §7.4.1.2.3 requires that AUD, when present, is the *first* NAL of the access
/// unit. An IR sample sourced from fMP4/MKV/FLV/RTMP never carries one, and a
/// `TsDemux`-sourced sample carries it only if the source stream did, so the
/// delimiter is synthesised here rather than assumed.
///
/// `primary_pic_type` is 7 (Table 7-5): slice types 0..9 may be present, i.e.
/// a picture of any type — the safe choice when the sample's slice types are
/// not inspected. The byte is `primary_pic_type`(3) + `rbsp_trailing_bits`.
pub(super) fn ensure_avc_aud(mut au: Vec<u8>) -> Result<Vec<u8>> {
    if first_avc_nal_type(&au) == Some(H264_NAL_AUD) {
        return Ok(au);
    }
    let mut out = Vec::with_capacity(ANNEXB_START_CODE.len() + AVC_AUD_NAL.len() + au.len());
    out.extend_from_slice(&ANNEXB_START_CODE);
    out.extend_from_slice(&AVC_AUD_NAL);
    out.append(&mut au);
    Ok(out)
}

/// Ensure the first Annex B NAL of `au` is an HEVC Access Unit Delimiter,
/// prepending the canonical `00 00 00 01 46 01 50` when it is not.
///
/// H.222.0 §2.17.1: "Each HEVC access unit shall contain an access unit
/// delimiter NAL unit", which H.265 §7.4.2.4 requires to be the first NAL of
/// the access unit. `pic_type` is 2 ("I only", H.265 Table 7-4) — any picture of
/// an HEVC IR sample is an IRAP or a P/B slice, and `2` is the conservative
/// value a decoder accepts for all of them.
pub(super) fn ensure_hevc_aud(mut au: Vec<u8>) -> Result<Vec<u8>> {
    if first_hevc_nal_type(&au) == Some(HEVC_NAL_AUD) {
        return Ok(au);
    }
    let mut out = Vec::with_capacity(ANNEXB_START_CODE.len() + HEVC_AUD_NAL.len() + au.len());
    out.extend_from_slice(&ANNEXB_START_CODE);
    out.extend_from_slice(&HEVC_AUD_NAL);
    out.append(&mut au);
    Ok(out)
}

/// The AVC `nal_unit_type` of the first NAL in an Annex B buffer, or `None`
/// when the buffer is empty (a zero-length sample has no NAL at all).
pub(super) fn first_avc_nal_type(annexb: &[u8]) -> Option<u8> {
    broadcast_bitstream::annexb::iter_annexb_nals(annexb)
        .next()
        .and_then(|n| n.first().map(|b| b & NAL_TYPE_MASK))
}

/// Ensure the first Annex B NAL of `au` is a VVC Access Unit Delimiter,
/// prepending one when it is not.
///
/// H.222.0 clause 2.23.1: "Each VVC access unit shall contain an access unit
/// delimiter NAL unit", the first NAL unit of the access unit (ITU-T H.266
/// (V4) §7.4.2.x). `aud_irap_or_gdr_flag` follows the first VCL NAL unit of the
/// sample (IDR, CRA or GDR types), with `aud_pic_type` 0 (I slices only) for
/// such an access unit and 2 (any slice type, Table 7) otherwise.
pub(super) fn ensure_vvc_aud(mut au: Vec<u8>) -> Result<Vec<u8>> {
    let first = broadcast_bitstream::annexb::iter_annexb_nals(&au)
        .next()
        .and_then(|n| nal_unit_type(NalCodec::Vvc, n));
    if first == Some(VVC_NAL_AUD) {
        return Ok(au);
    }
    let irap_or_gdr = broadcast_bitstream::annexb::iter_annexb_nals(&au)
        .filter_map(|n| nal_unit_type(NalCodec::Vvc, n))
        .find(|t| *t <= VVC_NAL_VCL_MAX)
        .is_some_and(|t| (VVC_NAL_IRAP_GDR_MIN..=VVC_NAL_IRAP_GDR_MAX).contains(&t));
    let (flag, pic_type) = if irap_or_gdr {
        (1u8, VVC_AUD_PIC_TYPE_I_ONLY)
    } else {
        (0u8, VVC_AUD_PIC_TYPE_ANY)
    };
    let payload =
        (flag << VVC_AUD_FLAG_SHIFT) | (pic_type << VVC_AUD_PIC_TYPE_SHIFT) | VVC_AUD_TRAILING;
    let aud = [VVC_AUD_FIRST_BYTE, VVC_AUD_SECOND_BYTE, payload];
    let mut out = Vec::with_capacity(ANNEXB_START_CODE.len() + aud.len() + au.len());
    out.extend_from_slice(&ANNEXB_START_CODE);
    out.extend_from_slice(&aud);
    out.append(&mut au);
    Ok(out)
}

/// The HEVC `nal_unit_type` of the first NAL in an Annex B buffer (2-byte NAL
/// header, H.265 §7.3.1.2), or `None` when the buffer is empty.
pub(super) fn first_hevc_nal_type(annexb: &[u8]) -> Option<u8> {
    broadcast_bitstream::annexb::iter_annexb_nals(annexb)
        .next()
        .and_then(|n| nal_unit_type(NalCodec::Hevc, n))
}

/// How one PES is packetised: its PID plan, the DTS its PCR is derived from,
/// the sort key its packets interleave under, and which first-packet
/// adaptation-field features it carries.
#[derive(Clone, Copy)]
pub(super) struct PesPacketing<'a> {
    pub(super) plan: &'a EsPlan,
    pub(super) dts90: u64,
    pub(super) carry_pcr: bool,
    pub(super) discontinuity: bool,
    pub(super) random_access: bool,
    pub(super) sort_key: u64,
}

/// Packetise one PES payload (already framed as its `stream_id` payload) into
/// 188-byte TS packets on `plan.pid`, appended to `tagged` (each tagged with
/// `sort_key`, the interleave-order key — see [`rescale_for_ordering`], NOT
/// the on-wire `dts90`). The first packet sets PUSI and — when `carry_pcr` —
/// an adaptation field with the PCR; the final packet is stuffed via an
/// adaptation field so the PES ends exactly on a packet boundary. When
/// `discontinuity` is set the first packet's adaptation field also carries the
/// `discontinuity_indicator`, gaining one if it has none (§2.4.3.5).
/// ISO/IEC 13818-1 §2.4.3.
pub(super) fn packetise_pes(
    pes: &[u8],
    spec: &PesPacketing<'_>,
    cc: &mut u8,
    tagged: &mut Vec<TaggedPacket>,
) -> Result<()> {
    let PesPacketing {
        plan,
        dts90,
        carry_pcr,
        discontinuity,
        random_access,
        sort_key,
    } = *spec;
    let mut pos = 0usize;
    let mut first = true;
    while pos < pes.len() {
        let mut pkt = [STUFFING_BYTE; TS_PACKET_SIZE];
        let remaining = pes.len() - pos;

        // PCR rides the first packet (if this PID owns the PCR), as does the
        // discontinuity indicator (if the PID has one pending). When present
        // the adaptation field carries flags(1) + PCR(6) content bytes, so the
        // payload capacity of this packet is reduced accordingly.
        let want_pcr = first && carry_pcr;
        let want_mark = first && discontinuity;
        let want_rai = first && random_access;
        // Minimum AF content bytes forced by the PCR (flags + PCR) or, without
        // a PCR, by the flags byte the indicator needs, else 0.
        let af_content = if want_pcr {
            1 + PCR_FIELD_LEN
        } else if want_mark || want_rai {
            1
        } else {
            0
        };
        // Header bytes before the payload when only the forced AF (if any) is
        // present: 4 header + (1 af_len byte + af_content) when an AF exists.
        let forced_header = TS_HEADER_LEN + if af_content > 0 { 1 + af_content } else { 0 };
        let cap = TS_PACKET_SIZE - forced_header;

        let is_last = remaining <= cap;
        let to_copy = remaining.min(cap);
        // Bytes that must be filled by adaptation-field stuffing so the payload
        // ends exactly at byte 188 (only ever > 0 on the last packet).
        let stuff = cap - to_copy;

        if af_content > 0 {
            // AF carries the PCR and/or the indicator (+ any stuffing on the
            // last packet): af_len = af_content + stuffing.
            let af_len = af_content + stuff;
            write_af_packet(
                &mut pkt,
                plan.pid,
                first,
                *cc,
                af_len,
                want_pcr.then(|| pcr_for(dts90)),
                want_mark,
                want_rai,
                &pes[pos..pos + to_copy],
            );
            pos += to_copy;
        } else if is_last && stuff > 0 {
            // No PCR, but the last packet underfills → an AF of pure stuffing.
            // af_len = flags(1) + stuffing; but the AF also costs its own 1-byte
            // length prefix, so total added = 2 + (stuff - 1) accounted below.
            // Choose af_len so 4 + 1 + af_len + to_copy == 188.
            let af_len = TS_PACKET_SIZE - TS_HEADER_LEN - 1 - to_copy;
            write_af_packet(
                &mut pkt,
                plan.pid,
                first,
                *cc,
                af_len,
                None,
                false,
                false,
                &pes[pos..pos + to_copy],
            );
            pos += to_copy;
        } else {
            // Plain payload-only packet (fills the whole 184-byte payload region,
            // or is an interior packet).
            let hdr = TsHeader {
                tei: false,
                pusi: first,
                pid: plan.pid,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::from_wire_masked(*cc),
            };
            hdr.serialize_into(&mut pkt[..4]).expect("4-byte TS header");
            pkt[4..4 + to_copy].copy_from_slice(&pes[pos..pos + to_copy]);
            pos += to_copy;
        }

        *cc = (*cc + 1) & 0x0F;
        tagged.push(TaggedPacket {
            order: sort_key,
            track_index: TIELESS,
            packet: pkt,
            psi: None,
        });
        first = false;
    }
    Ok(())
}

/// The PCR value to stamp for a packet whose access-unit DTS is `dts90` (90 kHz):
/// place the PCR `PCR_LEAD_TICKS` behind the DTS on the 27 MHz clock.
pub(super) fn pcr_for(dts90: u64) -> Pcr {
    // `PCR_base` is the 33-bit 90 kHz field (ISO/IEC 13818-1 §2.4.3.5); the
    // lead is already subtracted, so only the wire width is applied.
    let base = dts90.saturating_sub(PCR_LEAD_TICKS) & (broadcast_common::clock33::WRAP_33BIT - 1);
    Pcr::from_parts(base, 0).expect("base masked to 33 bits, extension 0")
}

/// Write a TS packet with an adaptation field into `pkt` (initialised to
/// stuffing), then copy `payload` at the byte following the adaptation field.
/// `af_len` is the `adaptation_field_length` value (bytes after the length
/// byte). A `pcr` sets `PCR_flag` and is encoded, `discontinuity` sets
/// `discontinuity_indicator` and `random_access` sets `random_access_indicator`; any bytes between the encoded content and
/// `4 + 1 + af_len` stay 0xFF stuffing.
/// ISO/IEC 13818-1 §2.4.3.4 / §2.4.3.5.
pub(super) fn write_af_packet(
    pkt: &mut [u8; TS_PACKET_SIZE],
    pid: Pid,
    pusi: bool,
    cc: u8,
    af_len: usize,
    pcr: Option<Pcr>,
    discontinuity: bool,
    random_access: bool,
    payload: &[u8],
) {
    let hdr = TsHeader {
        tei: false,
        pusi,
        pid,
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::AdaptationAndPayload,
        continuity_counter: ContinuityCounter::from_wire_masked(cc),
    };
    // serialize_into sets both AF + payload control bits from the booleans above.
    hdr.serialize_into(&mut pkt[..4]).expect("4-byte TS header");
    // Ensure the control bits reflect adaptation+payload (bits already set by the
    // header serializer via has_adaptation/has_payload).
    debug_assert_eq!(
        pkt[CC_OFFSET] & (AF_CTRL_ADAPTATION | AF_CTRL_PAYLOAD),
        AF_CTRL_ADAPTATION | AF_CTRL_PAYLOAD
    );
    pkt[AF_LENGTH_OFFSET] = af_len as u8;
    // An af_len of 0 is a valid single-stuffing-byte adaptation field with no
    // flags byte (§2.4.3.4); anything larger carries the flags byte.
    if af_len >= 1 {
        let mut field = AdaptationField::new();
        field.pcr = pcr;
        field.discontinuity_indicator = discontinuity;
        field.random_access_indicator = random_access;
        field
            .serialize_into(&mut pkt[AF_FLAGS_OFFSET..])
            .expect("adaptation field fits the packet");
    }
    // Remaining AF bytes (up to 5 + af_len) stay 0xFF stuffing (already set).
    let payload_start = TS_HEADER_LEN + 1 + af_len;
    pkt[payload_start..payload_start + payload.len()].copy_from_slice(payload);
}

/// Build the raw PES packet bytes for one access unit: its header (PTS always,
/// DTS when it differs) and elementary-stream payload, framed by
/// [`mpeg_pes::PesPacket::serialize_into`]. Video is written with
/// `PES_packet_length = 0` (unbounded, as broadcast encoders do for video);
/// audio and data with the exact length (ISO/IEC 13818-1 §2.4.3.7).
///
/// # Errors
///
/// Returns [`Error::BufferCapExceeded`] for a non-video payload whose
/// `PES_packet_length` would exceed 65535 (§2.4.3.7). `PES_packet_length = 0`
/// ("unbounded") is defined only for video, so a longer audio/data access unit
/// cannot be framed at all — clamping the field would emit a packet that
/// claims to end 64 KiB short of its payload, and every demuxer would truncate
/// the PES and read the remainder as garbage. A caller that needs to carry a
/// larger unit must split it into several PES packets itself (e.g. one per
/// audio frame), which this function cannot do because it does not know the
/// unit's internal framing.
pub(super) fn build_pes_bytes(
    plan: &EsPlan,
    es_payload: &[u8],
    stamps: Option<(u64, u64)>,
    out: &mut Vec<u8>,
) -> Result<()> {
    let mut packet = PesPacket::new(plan.stream_id, es_payload);
    let mut header = PesHeader::new();
    // Both stamps live in the 33-bit field (ISO/IEC 13818-1 §2.4.3.7): the
    // field carries the clock sample modulo 2^33, the same reduction the
    // demuxer's own wrap arithmetic applies. `None` writes neither
    // (`PTS_DTS_flags` '00').
    if let Some((pts90, dts90)) = stamps {
        header.pts = Some(Pts::from(Clock33::from_ticks_wrapping(pts90)));
        if dts90 != pts90 {
            header.dts = Some(Dts::from(Clock33::from_ticks_wrapping(dts90)));
        }
    }
    packet.header = Some(header);
    if plan.kind.is_video() {
        packet.set_unbounded_length();
    }
    out.clear();
    out.resize(packet.serialized_len(), 0);
    packet.serialize_into(out).map_err(|e| match e {
        mpeg_pes::Error::FieldOverflow(_) => Error::BufferCapExceeded {
            what: "PES_packet_length",
            cap: u16::MAX as usize,
        },
        other => Error::PesHeader(other),
    })?;
    Ok(())
}
