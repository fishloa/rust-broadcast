use super::super::*;
pub(crate) use crate::ir::DataIdentity;
pub(crate) use broadcast_bitstream::MpegAudioFrameHeader;
pub(crate) use broadcast_bitstream::aac_asc::{ADTS_CRC_SIZE, parse_adts_header};
pub(crate) use broadcast_bitstream::dts_core::DTS_CORE_SYNC_WORD;
pub(crate) use broadcast_bitstream::nal::{
    AVC_NAL_PPS, AVC_NAL_SPS, HEVC_PPS_NUT as H265_NAL_PPS, HEVC_SPS_NUT as H265_NAL_SPS,
    HEVC_VPS_NUT as H265_NAL_VPS, NAL_TYPE_MASK, parameter_set_is_valid,
};
pub(crate) use broadcast_core::Parse;
pub(crate) use test_harness::values::timescale;

/// The PES unit bound the former library constant enforced, kept by the
/// tests that pin the overflow behaviour a caller can still ask for.
pub(super) const TEST_PES_CAP: usize = 4 * 1024 * 1024;
pub(super) const TEST_PES_CAP_NZ: NonZeroUsize = NonZeroUsize::new(TEST_PES_CAP).unwrap();
/// Bytes of TS payload each crafted payload-only packet contributes
/// (188 − 4-byte TS header, adaptation_field_control = payload-only).
pub(super) const PACKET_PAYLOAD_LEN: usize = TS_PACKET_SIZE - 4;
/// One valid payload-only TS packet on `pid` (no adaptation field), payload
/// filled with stuffing. `cc` is the 4-bit continuity counter.
pub(super) fn payload_only_packet(pid: Pid, cc: u8) -> [u8; TS_PACKET_SIZE] {
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47; // sync_byte
    p[1] = ((pid.value() >> 8) as u8) & PID_HI_MASK; // pusi=0, priority=0, PID hi
    p[2] = (pid.value() & 0xFF) as u8; // PID lo
    p[3] = 0x10 | (cc & 0x0F); // AFC=01 (payload only) + continuity counter
    p
}
/// Bytes of long-form section header between the 3-byte
/// `table_id`/`section_length` prefix and the table body:
/// `table_id_extension`(2) + `version`(1) + `section_number`(1) +
/// `last_section_number`(1) -- ISO/IEC 13818-1 §2.4.4.1.
pub(super) const SECTION_BODY_PREFIX_LEN: usize = 5;
/// PES `stream_id` for an H.264 video elementary stream (ISO/IEC
/// 13818-1 Table 2-22).
pub(crate) const ES_STREAM_ID_VIDEO: u8 = 0xE0;
/// Wrap `au` in a PES packet that carries **no** timing at all:
/// `PTS_DTS_flags == '00'` and an empty `PES_header_data_length`
/// (ISO/IEC 13818-1 §2.4.3.7).
pub(super) fn pes_packet_untimed(stream_id: u8, au: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
    let payload_len = au.len() + 3;
    out.extend_from_slice(&(payload_len as u16).to_be_bytes());
    out.push(0x80); // '10' marker, not scrambled
    out.push(0x00); // PTS_DTS_flags = '00'
    out.push(0x00); // PES_header_data_length = 0
    out.extend_from_slice(au);
    out
}
/// `stream_id` for `private_stream_1` (ISO/IEC 13818-1 Table 2-22) —
/// what a `stream_type` 0x06 PES uses.
pub(super) const ES_STREAM_ID_PRIVATE_DATA: u8 = 0xBD;
/// One 300-byte access unit payload (fits in two TS packets).
pub(super) fn data_au(seed: usize) -> Vec<u8> {
    (0..300).map(|i| ((i + seed) & 0xFF) as u8).collect()
}
/// Access unit A for the CC-gap test.
pub(super) fn long_data_au() -> Vec<u8> {
    data_au(0)
}
/// Access unit B for the CC-gap test — different bytes, so a delivered
/// sample is unambiguously one or the other.
pub(super) fn long_data_au_alt() -> Vec<u8> {
    data_au(0x55)
}
/// A PES carrying `au` with **no** timing and `PES_packet_length == 0`
/// (unbounded — the ordinary video form, ISO/IEC 13818-1 §2.4.3.7).
pub(super) fn unbounded_pes(stream_id: u8, au: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
    out.extend_from_slice(&0u16.to_be_bytes()); // PES_packet_length = 0
    out.push(0x80); // '10' marker, not scrambled
    out.push(0x00); // PTS_DTS_flags = '00'
    out.push(0x00); // PES_header_data_length = 0
    out.extend_from_slice(au);
    out
}
/// A PES carrying `au` with no timing at all (`PTS_DTS_flags == '00'`).
pub(super) fn untimed_pes(stream_id: u8, au: &[u8]) -> Vec<u8> {
    pes_packet_untimed(stream_id, au)
}
/// PES `stream_id` for a private_stream_1-carried audio elementary
/// stream (ISO/IEC 13818-1 Table 2-22) — the demux only requires a
/// well-formed PES header, not a particular stream_id.
pub(super) const ES_STREAM_ID_AUDIO: u8 = 0xBD;
/// Encode a 33-bit PTS/DTS field (ISO/IEC 13818-1 §2.4.3.7) with the
/// given 4-bit prefix (`0010` for PTS-only, `0011` for PTS in a
/// both-present pair, `0001` for DTS).
pub(super) fn encode_ts_field(prefix: u8, value: i64) -> [u8; 5] {
    broadcast_common::clock33::pack_marked(value as u64, prefix)
}
/// Wrap `au` in a PES packet with a PTS, and a DTS too when `dts` is
/// `Some` (`PTS_DTS_flags` `10` / `11` — ISO/IEC 13818-1 §2.4.3.7).
pub(crate) fn pes_packet(stream_id: u8, pts: i64, dts: Option<i64>, au: &[u8]) -> Vec<u8> {
    let header_data_len = if dts.is_some() { 10 } else { 5 };
    let mut out = Vec::new();
    out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
    let payload_len = au.len() + 3 + header_data_len;
    // A video access unit too long for the 16-bit field is sent unbounded
    // (`PES_packet_length == 0`, ISO/IEC 13818-1 §2.4.3.7) rather than
    // wrapped, which would silently truncate it.
    out.extend_from_slice(&u16::try_from(payload_len).unwrap_or(0).to_be_bytes());
    out.push(0x80); // '10' marker, not scrambled
    out.push(if dts.is_some() { 0xC0 } else { 0x80 });
    out.push(header_data_len as u8);
    if let Some(d) = dts {
        out.extend_from_slice(&encode_ts_field(0b0011, pts));
        out.extend_from_slice(&encode_ts_field(0b0001, d));
    } else {
        out.extend_from_slice(&encode_ts_field(0b0010, pts));
    }
    out.extend_from_slice(au);
    out
}
/// PID/table constants for [`probe_sync_scan_work_is_linear_in_the_input_not_quadratic`].
pub(crate) const PAT_PID_UNDER_TEST: Pid = Pid::from_const(0x0000);
pub(crate) const PMT_PID_UNDER_TEST: Pid = Pid::from_const(0x1000);
pub(crate) const ES_PID_UNDER_TEST: Pid = Pid::from_const(0x1100);
/// PMT `program_number` for the one-program PAT below.
pub(super) const PROGRAM_NUMBER_UNDER_TEST: u16 = 1;
/// PAT section body (ISO/IEC 13818-1 Table 2-30): one program. Returned
/// without the 8-byte section header and without the CRC, which
/// [`psi_section_packets`] adds.
pub(crate) fn pat_body() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&PROGRAM_NUMBER_UNDER_TEST.to_be_bytes());
    body.extend_from_slice(&(0xE000 | PMT_PID_UNDER_TEST.value()).to_be_bytes());
    body
}
/// PMT section body (ISO/IEC 13818-1 Table 2-33): one elementary stream.
pub(crate) fn pmt_body(es_pid: Pid, stream_type: u8) -> Vec<u8> {
    pmt_body_with_pcr_pid(es_pid, stream_type, Pid::from_const(0))
}
/// A PMT body with **two** elementary streams, declaring `pcr_pid` as the
/// program's `PCR_PID` (§2.4.4.9 Table 2-33) — the A/V program shape the
/// multi-PID discontinuity tests need.
pub(super) fn pmt_body_two_es_with_pcr_pid(
    video_pid: Pid,
    video_type: u8,
    audio_pid: Pid,
    audio_type: u8,
    pcr_pid: Pid,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(0xE000 | pcr_pid.value()).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes()); // program_info_length 0
    for (pid, stream_type) in [(video_pid, video_type), (audio_pid, audio_type)] {
        body.push(stream_type);
        body.extend_from_slice(&(0xE000 | pid.value()).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes()); // ES_info_length 0
    }
    body
}
/// A PMT body declaring `pcr_pid` as the program's `PCR_PID`
/// (§2.4.4.9 Table 2-33) — what a real multiplexer sets to the video PID
/// (or a dedicated PCR PID).
pub(super) fn pmt_body_with_pcr_pid(es_pid: Pid, stream_type: u8, pcr_pid: Pid) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(0xE000 | pcr_pid.value()).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes()); // reserved + program_info_length 0
    body.push(stream_type);
    body.extend_from_slice(&(0xE000 | es_pid.value()).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes()); // reserved + ES_info_length 0
    body
}
/// Wrap `body` in a long-form PSI section (header + CRC_32) and packetise
/// it onto `pid` with `pusi` set on the first packet. The CRC_32 is
/// computed by the workspace's own `CRC-32/MPEG-2` so the section passes
/// [`mpeg_ts::section::crc_ok`].
pub(crate) fn psi_section_packets(pid: Pid, cc0: u8, table_id: u8, body: &[u8]) -> Vec<u8> {
    psi_section_packets_for(pid, cc0, table_id, PROGRAM_NUMBER_UNDER_TEST, body)
}
/// As [`psi_section_packets`], but with an explicit `table_id_extension`
/// — the `program_number` for a PAT's entries and for a PMT's own header —
/// so a multi-program multiplex can be built.
pub(super) fn psi_section_packets_for(
    pid: Pid,
    cc0: u8,
    table_id: u8,
    table_id_extension: u16,
    body: &[u8],
) -> Vec<u8> {
    psi_section_packets_versioned(pid, cc0, table_id, table_id_extension, 0, body)
}
/// As [`psi_section_packets_for`], with an explicit 5-bit `version_number`.
pub(super) fn psi_section_packets_versioned(
    pid: Pid,
    cc0: u8,
    table_id: u8,
    table_id_extension: u16,
    version: u8,
    body: &[u8],
) -> Vec<u8> {
    let mut section = Vec::new();
    let section_length = (SECTION_BODY_PREFIX_LEN + body.len() + CRC32_LEN) as u16;
    section.push(table_id);
    section.push(SECTION_SYNTAX_INDICATOR_BIT | (section_length >> 8) as u8);
    section.push(section_length as u8);
    // table_id_extension / version / current_next / section numbers.
    section.extend_from_slice(&table_id_extension.to_be_bytes());
    section.push(0xC1 | (version << 1)); // reserved '11', version, current_next 1
    section.push(0x00); // section_number
    section.push(0x00); // last_section_number
    section.extend_from_slice(body);
    let crc = broadcast_common::crc32_mpeg2::compute(&section);
    section.extend_from_slice(&crc.to_be_bytes());
    // A section starts with a `pointer_field` (§2.4.3.4 Table 2-6: the
    // number of bytes before the first section start in this packet's
    // payload) — here 0, i.e. the section begins immediately.
    let mut packetised = Vec::with_capacity(section.len() + 1);
    packetised.push(0x00);
    packetised.extend_from_slice(&section);
    pes_packets(pid, cc0, &packetised)
}
/// Packetise `payload` like [`pes_packets`], but with an 8-byte adaptation
/// field whose `discontinuity_indicator` is set on the **first** packet
/// (§2.4.3.4 Table 2-6). Used to build the "source says the stream broke
/// here" packet a real multiplexer emits.
pub(super) fn pes_packets_with_discontinuity(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
    /// Adaptation-field bytes *after* the length byte: the flags byte plus
    /// stuffing.
    const AF_LEN: usize = 8;
    /// First payload byte: 4-byte TS header + the length byte + the field.
    const PAYLOAD_START: usize = 4 + 1 + AF_LEN;
    let first_take = (TS_PACKET_SIZE - PAYLOAD_START).min(payload.len());
    let mut out = Vec::new();
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47;
    p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | 0x40; // pusi
    p[2] = (pid.value() & 0xFF) as u8;
    p[3] = 0x30 | (cc0 & 0x0F); // afc = '11'
    p[4] = AF_LEN as u8;
    p[5] = 0x80; // discontinuity_indicator = 1
    p[6..PAYLOAD_START].fill(0xFF); // stuffing
    p[PAYLOAD_START..PAYLOAD_START + first_take].copy_from_slice(&payload[..first_take]);
    out.extend_from_slice(&p);
    // The remainder is a *continuation*, never a new unit start.
    out.extend_from_slice(&continuation_packets(
        pid,
        cc0.wrapping_add(1),
        &payload[first_take..],
    ));
    out
}
/// Packetise `payload` as **continuation** packets (`pusi` clear),
/// `0xFF`-stuffed, counters incrementing from `cc0`.
pub(super) fn continuation_packets(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let mut cc = cc0;
    while off < payload.len() {
        let take = (payload.len() - off).min(TS_PACKET_SIZE - 4);
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = (pid.value() >> 8) as u8 & PID_HI_MASK;
        p[2] = (pid.value() & 0xFF) as u8;
        p[3] = 0x10 | (cc & 0x0F);
        p[4..4 + take].copy_from_slice(&payload[off..off + take]);
        out.extend_from_slice(&p);
        off += take;
        cc = cc.wrapping_add(1);
    }
    out
}
/// Packetise `payload` onto `pid`, `payload_unit_start` set on the first
/// 188-byte packet only, CC incrementing from `cc0`, `0xFF` stuff.
pub(crate) fn pes_packets(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let mut first = true;
    let mut cc = cc0;
    while off < payload.len() {
        let take = (payload.len() - off).min(TS_PACKET_SIZE - 4);
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | if first { 0x40 } else { 0x00 };
        p[2] = (pid.value() & 0xFF) as u8;
        p[3] = 0x10 | (cc & 0x0F);
        p[4..4 + take].copy_from_slice(&payload[off..off + take]);
        out.extend_from_slice(&p);
        off += take;
        first = false;
        cc = cc.wrapping_add(1);
    }
    out
}
/// Like [`pes_packets`], but the final packet is stuffed with an
/// adaptation field the way a real muxer ends a PES, so a payload that does
/// not fill 184 bytes marks the unit's end.
pub(super) fn pes_packets_af_stuffed(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let mut first = true;
    let mut cc = cc0;
    while off < payload.len() {
        let take = (payload.len() - off).min(TS_PACKET_SIZE - 4);
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | if first { 0x40 } else { 0x00 };
        p[2] = (pid.value() & 0xFF) as u8;
        if take == TS_PACKET_SIZE - 4 {
            p[3] = 0x10 | (cc & 0x0F);
            p[4..4 + take].copy_from_slice(&payload[off..off + take]);
        } else {
            let af_len = TS_PACKET_SIZE - 4 - 1 - take;
            p[3] = 0x30 | (cc & 0x0F);
            p[4] = af_len as u8;
            if af_len > 0 {
                p[5] = 0x00;
            }
            let start = 5 + af_len;
            p[start..start + take].copy_from_slice(&payload[off..off + take]);
        }
        out.extend_from_slice(&p);
        off += take;
        first = false;
        cc = cc.wrapping_add(1);
    }
    out
}
/// Mux a never-resolving head PID (rank 0) followed by `data_pids` opaque
/// data PIDs (each resolves on its first access unit), `video_aus` access
/// units on the head and `data_aus` on each data PID. The head is H.264
/// with every sample non-sync (no SPS/PPS ever carried) unless
/// `audio_head`, in which case it is an MPEG-2 audio (`stream_type` 0x04)
/// PID whose payload never carries a frame sync.
/// With `resolve_last` the final head access unit is a sync sample, so a
/// *video* head does resolve (on the second-to-last access unit: the last one
/// flushes the one-behind PES).
pub(super) fn stalled_head_ts(
    video_aus: u32,
    data_pids: usize,
    data_aus: u32,
    audio_head: bool,
    resolve_last: bool,
) -> Vec<u8> {
    use crate::collect::{Collected as Media, CollectedTrack as Track};
    use crate::pipeline::{CodecConfig, DataCarriage, Sample, TrackSpec};
    use crate::rtp_sdp::avc_config_from_sprop;

    let frame_dur = VIDEO_TIMESCALE.get() / 30;
    let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
    let video_samples: Vec<Sample> = (0..video_aus)
        .map(|i| {
            let sync = resolve_last && i + 2 == video_aus;
            let nal = if audio_head {
                alloc::vec![0xBBu8; 3]
            } else {
                alloc::vec![0x41u8, 0xAA, 0xBB]
            };
            let mut data = if audio_head {
                Vec::new()
            } else {
                (nal.len() as u32).to_be_bytes().to_vec()
            };
            data.extend_from_slice(&nal);
            let dts = i64::from(i) * i64::from(frame_dur);
            Sample::new(data, Some(dts), Some(dts), Some(frame_dur), sync)
        })
        .collect::<Result<Vec<_>>>()
        .expect("valid timing");
    let head_config = if audio_head {
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x04,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            },
        }
    } else {
        CodecConfig::Avc {
            config: avc,
            width: 0,
            height: 0,
        }
    };
    let mut tracks = vec![Track::new(
        TrackSpec::new(TrackId::new(1), VIDEO_TIMESCALE, head_config),
        video_samples,
    )];
    for k in 0..data_pids {
        let samples: Vec<Sample> = (0..data_aus)
            .map(|i| {
                let dts = i64::from(i) * i64::from(frame_dur);
                Sample::new(
                    alloc::vec![0xBBu8; 32],
                    Some(dts),
                    Some(dts),
                    Some(frame_dur),
                    true,
                )
            })
            .collect::<Result<Vec<_>>>()
            .expect("valid timing");
        tracks.push(Track::new(
            TrackSpec::new(
                TrackId::new(2 + k as u32),
                VIDEO_TIMESCALE,
                CodecConfig::Data {
                    identity: DataIdentity::Ts {
                        stream_type: 0x7F,
                        descriptors: Vec::new(),
                        carriage: DataCarriage::Pes,
                    },
                },
            ),
            samples,
        ));
    }
    crate::ts_mux::mux_media_with(
        &Media::new(tracks, VIDEO_TIMESCALE),
        Some(crate::DEFAULT_PSI_INTERVAL),
    )
    .expect("mux to TS")
}
/// TrackAdded source PIDs seen while feeding `ts` (no `finish()`: a live
/// feed never ends).
pub(super) fn live_track_added_pids(ts: &[u8]) -> Vec<u16> {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut pids = Vec::new();
    for chunk in ts.chunks(TS_PACKET_SIZE * 16) {
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            if let DemuxEvent::TrackAdded(spec) = ev {
                pids.push(spec.source_pid.map_or(0, |p| p.value()));
            }
        }
    }
    pids
}
/// A one-program TS whose only PID is an E-AC-3 stream (`stream_type` 0x87)
/// with one PES per element of `payloads`.
pub(super) fn eac3_pes_ts(payloads: &[Vec<u8>]) -> Vec<u8> {
    single_es_pes_ts(STREAM_TYPE_EAC3, payloads)
}
/// A one-program TS whose only PID has `stream_type`, one PES (private
/// stream 1, stamped) per element of `payloads`.
pub(super) fn single_es_pes_ts(stream_type: u8, payloads: &[Vec<u8>]) -> Vec<u8> {
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    ts.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body(ES_PID_UNDER_TEST, stream_type),
    ));
    let mut cc = 0u8;
    for (n, es) in payloads.iter().enumerate() {
        let pts = 90_000u64 + 2_880 * n as u64;
        let mut pes = alloc::vec![0, 0, 1, 0xBD];
        pes.extend_from_slice(&((3 + 5 + es.len()) as u16).to_be_bytes());
        pes.extend_from_slice(&[0x80, 0x80, 5]);
        pes.push(0x21 | ((pts >> 29) as u8 & 0x0E));
        pes.push((pts >> 22) as u8);
        pes.push(0x01 | ((pts >> 14) as u8 & 0xFE));
        pes.push((pts >> 7) as u8);
        pes.push(0x01 | ((pts << 1) as u8 & 0xFE));
        pes.extend_from_slice(es);
        ts.extend(pes_packets(ES_PID_UNDER_TEST, cc, &pes));
        cc = cc.wrapping_add(pes.len().div_ceil(TS_PACKET_SIZE - 4) as u8);
    }
    ts
}
/// E-AC-3 `TrackAdded`s seen feeding `ts` live (no `finish()`).
pub(super) fn live_eac3_tracks(ts: &[u8]) -> usize {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(ts).expect("valid timing");
    let mut n = 0;
    while let Some(ev) = demux.poll_event() {
        if let DemuxEvent::TrackAdded(spec) = ev
            && matches!(spec.config, CodecConfig::Eac3 { .. })
        {
            n += 1;
        }
    }
    n
}
/// `dec3.bsmod` of the first (only) track of `ts`, live (no `finish()`).
pub(super) fn live_eac3_bsmod(ts: &[u8]) -> Option<u8> {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(ts).expect("valid timing");
    while let Some(ev) = demux.poll_event() {
        if let DemuxEvent::TrackAdded(spec) = ev
            && let CodecConfig::Eac3 { config, .. } = spec.config
        {
            return Some(config.substreams[0].bsmod);
        }
    }
    None
}
/// `(source PID, track_id)` of every `TrackAdded`, in event order.
pub(super) fn live_track_added_ids(ts: &[u8]) -> Vec<(u16, u32)> {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut out = Vec::new();
    for chunk in ts.chunks(TS_PACKET_SIZE * 16) {
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            if let DemuxEvent::TrackAdded(spec) = ev {
                out.push((
                    spec.source_pid.map_or(0, |p| p.value()),
                    spec.track_id.value(),
                ));
            }
        }
    }
    out
}
/// PMT body (Table 2-33) with one ES entry per `(pid, stream_type)`, in order.
pub(super) fn pmt_body_multi(es: &[(Pid, u8)]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(0xE000 | es[0].0.value()).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes());
    for &(pid, stream_type) in es {
        body.push(stream_type);
        body.extend_from_slice(&(0xE000 | pid.value()).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes());
    }
    body
}
/// What a live feed reported, in order.
#[derive(Debug, PartialEq, Eq, Clone)]
pub(super) enum Seen {
    Added(u16, u32),
    Resolved,
    Sample(u32),
    Removed(u32),
}
/// Feed `ts` live (never `finish()`) and record the events that matter.
pub(super) fn seen_events(ts: &[u8]) -> Vec<Seen> {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut out = Vec::new();
    for chunk in ts.chunks(TS_PACKET_SIZE * 16) {
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            match ev {
                DemuxEvent::TrackAdded(spec) => out.push(Seen::Added(
                    spec.source_pid.map_or(0, |p| p.value()),
                    spec.track_id.value(),
                )),
                DemuxEvent::TracksResolved { .. } => out.push(Seen::Resolved),
                DemuxEvent::Sample { track_id, .. } => out.push(Seen::Sample(track_id.value())),
                DemuxEvent::TrackRemoved { track_id, .. } => {
                    out.push(Seen::Removed(track_id.value()));
                }
                _ => {}
            }
        }
    }
    out
}
pub(super) fn added(seen: &[Seen]) -> Vec<(u16, u32)> {
    seen.iter()
        .filter_map(|e| match e {
            Seen::Added(p, t) => Some((*p, *t)),
            _ => None,
        })
        .collect()
}
/// A TS with a PMT-first head `(0x100, head_type)` sending `head_pes`
/// (stamped PES, after `flood_packets` TS packets of `flood` traffic) and a
/// healthy flood PID `(0x101, flood_type)` sending `flood_payload(n)` as
/// one PES each.
pub(super) fn silent_head_ts(
    head_type: u8,
    head_pes: &[Vec<u8>],
    flood_type: u8,
    flood_payload: impl Fn(usize) -> Vec<u8>,
    flood_packets: usize,
) -> Vec<u8> {
    let head = Pid::from_const(0x0100);
    let flood = Pid::from_const(0x0101);
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    ts.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body_multi(&[(head, head_type), (flood, flood_type)]),
    ));
    let mut cc = [0u8; 2];
    let mut push = |ts: &mut Vec<u8>, which: usize, pes: &[u8]| {
        let pid = if which == 0 { head } else { flood };
        let packets = pes_packets(pid, cc[which], pes);
        cc[which] = cc[which].wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        ts.extend_from_slice(&packets);
    };
    let start = ts.len();
    let mut n = 0usize;
    while (ts.len() - start) / TS_PACKET_SIZE < flood_packets {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + n as i64 * 1920,
            None,
            &flood_payload(n),
        );
        push(&mut ts, 1, &pes);
        n += 1;
    }
    for (i, h) in head_pes.iter().enumerate() {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + i as i64 * 2160,
            None,
            h,
        );
        push(&mut ts, 0, &pes);
    }
    // Two more flood PES so the last head/flood PES is delivered.
    for k in 0..2 {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + (n + k) as i64 * 1920,
            None,
            &flood_payload(n + k),
        );
        push(&mut ts, 1, &pes);
    }
    ts
}
/// Feed `ts` one TS packet at a time; return the packet index at which the
/// first `TrackAdded` appeared and the backlog bytes PID 0x0101 held just
/// before that packet.
pub(super) fn first_announce(ts: &[u8]) -> Option<(usize, usize)> {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut prev = 0usize;
    for (i, chunk) in ts.chunks(TS_PACKET_SIZE).enumerate() {
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            if matches!(ev, DemuxEvent::TrackAdded(_)) {
                return Some((i, prev));
            }
        }
        prev = demux
            .streams
            .get(&Pid::from_const(0x0101))
            .map_or(0, |s| s.backlog_bytes);
    }
    None
}
/// Enough flood packets (one-frame ADTS PES, ~100 ES bytes per TS packet) to
/// park well over `SILENT_HEAD_PARKED_BYTES`, but under the 4 MiB cap.
pub(super) const FLOOD_PAST_CRITERION: usize = 25_000;
/// Flood packets past the old 8192-packet bound that still park less than
/// `SILENT_HEAD_PARKED_BYTES`, each costing its bytes plus its entry.
pub(super) const FLOOD_BELOW_CRITERION: usize = 9_000;
/// Build a TS carrying one AVC PID whose access units are exactly the
/// `aus` given, each in its own PES packet, preceded by a PAT/PMT and the
/// resync bootstrap. Returns the bytes and the PID used.
pub(super) fn avc_ts_over(aus: &[Vec<u8>]) -> Vec<u8> {
    let mut cc = 0u8;
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AVC),
    ));
    for (i, au) in aus.iter().enumerate() {
        let pes = pes_packet(
            ES_STREAM_ID_VIDEO,
            i as i64 * 3600,
            Some(i as i64 * 3600),
            au,
        );
        let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
    }
    input
}
/// The `TrackUpdated` width a TS produces, if any.
pub(super) fn updated_avc_width(bytes: &[u8]) -> Option<u16> {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    std::iter::from_fn(|| demux.poll_event()).find_map(|e| match e {
        DemuxEvent::TrackUpdated(spec) => match spec.config {
            CodecConfig::Avc { width, .. } => Some(width),
            _ => None,
        },
        _ => None,
    })
}
/// Real Annex-B H.264 access units from the committed `h264-aac.ts`
/// capture: the first sample carries the SPS/PPS, so a track resolves on
/// the first one fed. Reused by every test that needs a decodable video
/// elementary stream without hand-rolling one.
pub(super) fn real_annexb_frames() -> Vec<Vec<u8>> {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("h264-aac.ts");
    let source =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
    let media = crate::collect::media_from_ts(&source).expect("demux h264-aac.ts");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
        .expect("h264-aac.ts has an AVC track");
    video
        .samples
        .iter()
        .map(|sample| {
            let mut au = Vec::new();
            for nal in broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
                .expect("TsMuxStage writes valid NAL prefixes")
            {
                au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                au.extend_from_slice(nal);
            }
            au
        })
        .collect()
}
/// Real SPS/PPS bytes from a committed capture: the fixture's own first
/// access unit carries them, and they decode to a known geometry used as
/// the oracle below.
pub(super) fn real_avc_parameter_sets() -> (Vec<u8>, Vec<u8>, u16) {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("h264-aac.ts");
    let source =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
    let media = crate::collect::media_from_ts(&source).expect("demux h264-aac.ts");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
        .expect("h264-aac.ts has an AVC track");
    let width = match video.config() {
        CodecConfig::Avc { width, .. } => *width,
        _ => unreachable!(),
    };
    let first = &video.samples[0].data;
    let nals = broadcast_bitstream::annexb::iter_length_prefixed_nals(first)
        .expect("TsMuxStage writes valid NAL prefixes");
    let sps = nals
        .iter()
        .find(|n| (n[0] & NAL_TYPE_MASK) == AVC_NAL_SPS)
        .expect("the first access unit carries an SPS");
    let pps = nals
        .iter()
        .find(|n| (n[0] & NAL_TYPE_MASK) == AVC_NAL_PPS)
        .expect("the first access unit carries a PPS");
    (sps.to_vec(), pps.to_vec(), width)
}
/// Annex-B access unit from the given NALs.
pub(super) fn annexb_au(nals: &[&[u8]]) -> Vec<u8> {
    let mut au = Vec::new();
    for nal in nals {
        au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
        au.extend_from_slice(nal);
    }
    au
}
/// An access unit carrying **only** a slice NAL: no parameter sets at all,
/// which is how the tail of a real stream looks between keyframes.
pub(super) fn slice_only_au(tag: u8) -> Vec<u8> {
    annexb_au(&[&[0x65, 0x88, 0x84, tag]])
}
/// Rewrite a real H.264 PPS NAL so its `pic_parameter_set_id` (the first
/// `ue(v)` of the RBSP, H.264 §7.3.2.2) is `id`, keeping every later field
/// bit-for-bit: unescape, swap the leading `ue(v)`, drop the old
/// alignment, re-pad after the stop bit, re-escape (§7.4.1.1).
pub(super) fn pps_with_id(pps: &[u8], id: u64) -> Vec<u8> {
    let rbsp = broadcast_bitstream::rbsp::unescape(&pps[1..]);
    let bits: Vec<bool> = rbsp
        .iter()
        .flat_map(|b| (0..8).rev().map(move |i| (b >> i) & 1 == 1))
        .collect();
    let zeros = bits.iter().take_while(|b| !**b).count();
    let rest = &bits[2 * zeros + 1..];
    let stop = rest.iter().rposition(|b| *b).expect("stop bit");
    let v = id + 1;
    let width = 64 - v.leading_zeros() as usize;
    let mut out_bits: Vec<bool> = vec![false; width - 1];
    out_bits.extend((0..width).rev().map(|i| (v >> i) & 1 == 1));
    out_bits.extend_from_slice(&rest[..=stop]);
    while !out_bits.len().is_multiple_of(8) {
        out_bits.push(false);
    }
    let mut out = vec![pps[0]];
    let mut zero_run = 0;
    for chunk in out_bits.chunks(8) {
        let byte = chunk.iter().fold(0u8, |a, b| (a << 1) | u8::from(*b));
        if zero_run >= 2 && byte <= 3 {
            out.push(3);
            zero_run = 0;
        }
        zero_run = if byte == 0 { zero_run + 1 } else { 0 };
        out.push(byte);
    }
    out
}
/// Three PPS NALs with DIFFERENT `pic_parameter_set_id`s 0, 1, 2 and
/// otherwise the real PPS's content (issue #1166: an encoder cycling
/// several PPS ids). `pps` must carry id 0 (the real capture's does).
pub(super) fn rotating_pps_set(pps: &[u8]) -> Vec<Vec<u8>> {
    assert_eq!(pps_id(Codec::H264, pps), 0, "the real PPS is id 0");
    (0u64..3).map(|i| pps_with_id(pps, i)).collect()
}
/// Updates + the whole event log (Debug lines) for `bytes` fed in `chunk`s.
pub(super) fn events_chunked(bytes: &[u8], chunk: usize) -> (usize, Vec<String>) {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut log = Vec::new();
    let mut updates = 0;
    for c in bytes.chunks(chunk) {
        demux.feed(c).expect("valid timing");
        while let Some(e) = demux.poll_event() {
            if matches!(e, DemuxEvent::TrackUpdated(_)) {
                updates += 1;
            }
            log.push(format!("{e:?}"));
        }
    }
    demux.finish().expect("valid timing");
    while let Some(e) = demux.poll_event() {
        if matches!(e, DemuxEvent::TrackUpdated(_)) {
            updates += 1;
        }
        log.push(format!("{e:?}"));
    }
    (updates, log)
}
/// The (SPS, PPS, width) of the fixture's first and second resolution.
pub(super) fn two_resolution_sets() -> [(Vec<u8>, Vec<u8>, u16); 2] {
    let path = test_fixtures::path("ts/h264-two-resolutions.ts");
    let bytes = std::fs::read(&path).unwrap();
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut out = Vec::new();
    while let Some(e) = demux.poll_event() {
        let spec = match e {
            DemuxEvent::TrackAdded(s) | DemuxEvent::TrackUpdated(s) => s,
            _ => continue,
        };
        if let CodecConfig::Avc { config, width, .. } = spec.config {
            let r = &config.config;
            out.push((r.sps[0].get().to_vec(), r.pps[0].get().to_vec(), width));
        }
    }
    assert!(out.len() >= 2 && out[0].2 != out[1].2, "two resolutions");
    [out[0].clone(), out[1].clone()]
}
/// One 44.1 kHz stereo AAC-LC access unit: a real ADTS header (built by
/// this crate's own `aac_asc::build_adts_header`, ISO/IEC 13818-7 §6.2,
/// `sampling_frequency_index = 4` = 44100 Hz) plus filler payload. Content
/// is irrelevant here — this test is about the timestamp anchor, and
/// `emit_audio_au` only needs `split_adts_frames` to find the frame.
pub(super) fn aac_44100_access_unit() -> Vec<u8> {
    /// AAC-LC: `profile = audio_object_type - 1 = 1`.
    const ADTS_PROFILE_AAC_LC: u8 = 1;
    /// `sampling_frequency_index` for 44100 Hz (ISO/IEC 14496-3 Table 1.16).
    const SFI_44100: u8 = 4;
    /// `channel_configuration` = 2 (stereo).
    const CHANNELS_STEREO: u8 = 2;
    const PAYLOAD_BYTES: usize = 128;

    let frame_len = (ADTS_HEADER_SIZE + PAYLOAD_BYTES) as u16;
    let header = broadcast_bitstream::aac_asc::build_adts_header(
        ADTS_PROFILE_AAC_LC,
        SFI_44100,
        CHANNELS_STEREO,
        frame_len,
    );
    let mut au = header.to_vec();
    au.resize(ADTS_HEADER_SIZE + PAYLOAD_BYTES, 0x21);
    au
}
/// Loads the real AudioSpecificConfig recovered from `fixtures/ts/h264-aac.ts`
/// plus its real per-frame AAC payloads, for building real (but
/// re-headered) ADTS test frames — same real source `adts_resyncs_across_pes_boundaries`
/// uses.
pub(super) fn real_aac_asc_and_samples() -> (AudioSpecificConfig, Vec<Vec<u8>>) {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("h264-aac.ts");
    let ts_bytes =
        std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));

    let media = crate::collect::media_from_ts(&ts_bytes).expect("demux h264-aac.ts");
    let audio = media
        .tracks
        .into_iter()
        .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
        .expect("h264-aac.ts has an AAC track");
    let esds = match audio.config() {
        CodecConfig::Aac { esds, .. } => esds.clone(),
        _ => unreachable!(),
    };
    let dsi = esds
        .es_descriptor
        .decoder_config
        .as_ref()
        .and_then(|dc| dc.decoder_specific_info.as_ref())
        .expect("AAC esds carries a DecoderSpecificInfo")
        .clone();
    let asc = AudioSpecificConfig::parse(&dsi.data).expect("parse real AudioSpecificConfig");
    let samples: Vec<Vec<u8>> = audio.samples.iter().map(|s| s.data.to_vec()).collect();
    (asc, samples)
}
/// Build an ADTS frame per ISO/IEC 13818-7 Tables 5-9 from `blocks`
/// (`blocks.len() - 1` = `number_of_raw_data_blocks_in_frame`), laying the
/// bytes out independently of the demuxer (`adts_frame_payload`): header,
/// then with `crc` the position table + header CRC + a per-block CRC word
/// after every block. CRC words are non-zero junk so any leak shows.
pub(super) fn build_adts_frame(base: &[u8; 7], blocks: &[&[u8]], crc: bool) -> Vec<u8> {
    let n = blocks.len() - 1;
    let mut body = Vec::new();
    let mut positions = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            positions.push(body.len() as u16); // offset from first block
        }
        body.extend_from_slice(b);
        if crc && n > 0 {
            body.extend_from_slice(&[0xC0 | i as u8, 0xDE]); // crc_check
        }
    }
    let mut tail = Vec::new();
    if crc {
        if n > 0 {
            for p in &positions {
                tail.extend_from_slice(&p.to_be_bytes());
            }
        }
        tail.extend_from_slice(&[0xBE, 0xEF]); // header-level crc_check
    }
    tail.extend_from_slice(&body);
    let frame_length = 7 + tail.len();
    assert!(frame_length < (1 << 13));
    let mut h = *base;
    if crc {
        h[1] &= !0x01; // protection_absent = 0
    } else {
        h[1] |= 0x01;
    }
    // frame_length: bits 30..43 of the header = h[3][1:0], h[4], h[5][7:5].
    h[3] = (h[3] & !0x03) | ((frame_length >> 11) & 0x03) as u8;
    h[4] = ((frame_length >> 3) & 0xFF) as u8;
    h[5] = (h[5] & 0x1F) | (((frame_length & 0x07) as u8) << 5);
    h[6] = (h[6] & !0x03) | n as u8;
    let mut out = h.to_vec();
    out.extend_from_slice(&tail);
    out
}
pub(super) fn demux_one_adts_frame(au: &[u8]) -> Vec<(Vec<u8>, Option<u32>)> {
    let mut events: VecDeque<DemuxEvent> = VecDeque::new();
    let mut anchor = AudioAnchor::default();
    emit_audio_au(
        &AudioKind::Aac,
        timescale(44_100),
        &mut anchor,
        &bytes::Bytes::copy_from_slice(au),
        0,
        0,
        TrackId::new(1),
        EventProvenance::default(),
        &mut events,
    )
    .expect("valid timing");
    events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some((
                sample.data.to_vec(),
                sample.timing.and_then(|t| t.duration()),
            )),
            _ => None,
        })
        .collect()
}
pub(super) fn dovi_es_info(profile_word: u16, flags: u16, dependency: Option<u16>) -> Vec<u8> {
    let mut es = vec![0x05, 4, b'D', b'O', b'V', b'I'];
    let mut body = vec![1u8, 0];
    body.extend_from_slice(&((profile_word << 9) | flags).to_be_bytes());
    if let Some(pid) = dependency {
        body.extend_from_slice(&(pid << 3).to_be_bytes());
    }
    body.push(0x10);
    es.push(dvb_si::descriptors::dovi_video_stream::TAG);
    es.push(body.len() as u8);
    es.extend_from_slice(&body);
    es
}
/// A valid TS null packet (PID 0x1FFF, AFC=01, CC=0).
pub(crate) fn null_packet() -> [u8; TS_PACKET_SIZE] {
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47;
    p[1] = 0x1F;
    p[2] = 0xFF;
    p[3] = 0x10;
    p
}
/// Helper: build a TS packet with explicit tei, pusi, pid, cc, adaptation
/// field, and payload.
pub(super) fn ts_packet_degradation(
    tei: bool,
    pid: Pid,
    cc: u8,
    afc: u8,
    adaptation: Option<&[u8]>,
    payload: &[u8],
) -> [u8; TS_PACKET_SIZE] {
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47;
    p[1] = (if tei { 0x80 } else { 0x00 }) | ((pid.value() >> 8) as u8 & PID_HI_MASK);
    p[2] = (pid.value() & 0xFF) as u8;
    p[3] = afc | (cc & 0x0F);

    let mut off = 4usize;
    if let Some(af) = adaptation {
        let af_len = af.len() as u8;
        p[off] = af_len;
        off += 1;
        p[off..off + af.len()].copy_from_slice(af);
        off += af.len();
    }
    // Copy payload into remaining space.
    let payload_end = off + payload.len().min(TS_PACKET_SIZE - off);
    p[off..payload_end].copy_from_slice(&payload[..payload_end - off]);
    p
}
/// PES `stream_id` of the first MPEG audio stream (ISO/IEC 13818-1
/// Table 2-22, `110x xxxx`).
pub(super) const ES_STREAM_ID_MPEG_AUDIO: u8 = 0xC0;
/// Track timescale of the 48 kHz test streams.
pub(super) const CARRY_SAMPLE_RATE: i64 = 48_000;
/// PTS (90 kHz) of the first frame.
pub(super) const CARRY_BASE_PTS_90K: i64 = 90_000;
/// The same instant in 48 kHz track ticks.
pub(super) const CARRY_BASE_TRACK: i64 = CARRY_BASE_PTS_90K * CARRY_SAMPLE_RATE / 90_000;
/// MP2 Layer II frame: 1152 samples (ISO/IEC 11172-3 §2.4.1.3) = 2160 ticks
/// of 90 kHz at 48 kHz.
pub(super) const MP2_SAMPLES: i64 = 1152;
/// AAC frame: 1024 samples = 1920 ticks of 90 kHz at 48 kHz.
pub(super) const AAC_SAMPLES: i64 = 1024;
/// Frames per synthetic elementary stream.
pub(super) const CARRY_FRAMES: usize = 16;
/// Deterministic filler, never `0xFF`.
pub(super) fn body_bytes(seed: usize, len: usize) -> Vec<u8> {
    let mut x = (seed as u32)
        .wrapping_mul(2_654_435_761)
        .wrapping_add(12_345);
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((x >> 24) as u8) % 0xFE
        })
        .collect()
}
/// MPEG-1 Layer II, 192 kbit/s, 48 kHz, stereo, no CRC; padded when
/// `n % 3 == 0` (ISO/IEC 11172-3 §2.4.1.3: `144 * 192000 / 48000 + pad`).
pub(super) fn mp2_frame(n: usize) -> Vec<u8> {
    let pad = n.is_multiple_of(3);
    let len = 576 + usize::from(pad);
    // sync(8) | sync(3) id=1 layer=II protection_bit=1 | bitrate_idx 10,
    // sampling_frequency 48k, padding | mode=stereo.
    let mut f = alloc::vec![0xFF, 0xFD, 0xA4 | (u8::from(pad) << 1), 0x00];
    f.extend_from_slice(&body_bytes(n, len - 4));
    let hdr = MpegAudioFrameHeader::parse(&f).expect("valid MP2 header");
    assert_eq!(hdr.frame_length(), len);
    assert_eq!(hdr.samples_per_frame() as i64, MP2_SAMPLES);
    assert_eq!(hdr.sample_rate(), 48_000);
    f
}
/// 48 kHz AAC-LC stereo ADTS frame, 100..300 body bytes.
pub(super) fn adts_frame(n: usize) -> Vec<u8> {
    /// AAC-LC `profile` = audio_object_type - 1.
    const PROFILE_AAC_LC: u8 = 1;
    /// `sampling_frequency_index` of 48 kHz (ISO/IEC 14496-3 Table 1.16).
    const SFI_48000: u8 = 3;
    const CHANNELS_STEREO: u8 = 2;
    let body = 100 + (n * 37) % 200;
    let len = ADTS_HEADER_SIZE + body;
    let mut f = broadcast_bitstream::aac_asc::build_adts_header(
        PROFILE_AAC_LC,
        SFI_48000,
        CHANNELS_STEREO,
        len as u16,
    )
    .to_vec();
    f.extend_from_slice(&body_bytes(n, body));
    assert_eq!(
        parse_adts_header(&f).expect("ADTS").frame_length() as usize,
        len
    );
    f
}
/// A synthetic elementary stream: the frames, their concatenation and each
/// frame's start offset in it.
pub(super) struct AudioEs {
    pub(super) frames: Vec<Vec<u8>>,
    pub(super) es: Vec<u8>,
    pub(super) starts: Vec<usize>,
}
pub(super) fn audio_es(frames: Vec<Vec<u8>>) -> AudioEs {
    let mut es = Vec::new();
    let mut starts = Vec::new();
    for f in &frames {
        starts.push(es.len());
        es.extend_from_slice(f);
    }
    AudioEs { frames, es, starts }
}
/// Packetise `es` into PES packets of the repeating `chunk_sizes` — cut
/// wherever those land, ignoring frame boundaries — each PES stamped, per
/// ISO/IEC 13818-1 §2.4.3.7, with the PTS of the first frame that
/// *commences* in it (and unstamped when none does).
pub(super) fn audio_ts(
    stream_type: u8,
    es: &AudioEs,
    chunk_sizes: &[usize],
    frame_ticks_90k: i64,
) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        out.extend_from_slice(&null_packet());
    }
    out.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    out.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(ES_PID_UNDER_TEST, stream_type),
    ));
    let (mut off, mut i, mut cc) = (0usize, 0usize, 0u8);
    while off < es.es.len() {
        let end = (off + chunk_sizes[i % chunk_sizes.len()]).min(es.es.len());
        i += 1;
        let first = es.starts.iter().position(|&s| s >= off && s < end);
        let pes = match first {
            Some(k) => pes_packet(
                ES_STREAM_ID_MPEG_AUDIO,
                CARRY_BASE_PTS_90K + k as i64 * frame_ticks_90k,
                None,
                &es.es[off..end],
            ),
            None => pes_packet_untimed(ES_STREAM_ID_MPEG_AUDIO, &es.es[off..end]),
        };
        let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        out.extend_from_slice(&packets);
        off = end;
    }
    out
}
/// Does some PES boundary of `chunk_sizes` fall 1..`hdr_len` bytes after a
/// frame start, i.e. inside a frame header?
pub(super) fn splits_inside_a_header(es: &AudioEs, chunk_sizes: &[usize], hdr_len: usize) -> bool {
    let (mut off, mut i) = (0usize, 0usize);
    while off < es.es.len() {
        off += chunk_sizes[i % chunk_sizes.len()];
        i += 1;
        if es.starts.iter().any(|&s| off > s && off < s + hdr_len) {
            return true;
        }
    }
    false
}
pub(super) fn observe(ts: &[u8], chunk: usize) -> Observed {
    let mut d = StreamingTsDemux::new(test_limits());
    let mut samples = Vec::new();
    let mut disc = 0usize;
    let mut drain = |d: &mut StreamingTsDemux| {
        while let Some(e) = d.poll_event() {
            match e {
                DemuxEvent::Sample { sample, .. } => samples.push((
                    sample.data.to_vec(),
                    sample.timing.and_then(|t| t.dts()),
                    sample.timing.and_then(|t| t.pts()),
                    sample.timing.and_then(|t| t.duration()),
                )),
                DemuxEvent::Discontinuity { .. } => disc += 1,
                _ => {}
            }
        }
    };
    for c in ts.chunks(chunk) {
        d.feed(c).expect("valid timing");
        drain(&mut d);
    }
    d.finish().expect("valid timing");
    drain(&mut d);
    (samples, disc)
}
/// The whole contract for one stream: every frame byte-exact, count equal,
/// PTS == the frame-exact rule, no `Discontinuity`, identical through the
/// batch demuxer and the streaming one fed in arbitrary chunk splits, and
/// zero gaps after a `TsMuxStage` round trip.
pub(super) fn assert_carry_contract(
    label: &str,
    stream_type: u8,
    es: &AudioEs,
    strip: usize,
    samples_per_frame: i64,
    chunk_sizes: &[usize],
) {
    let frame_ticks_90k = samples_per_frame * 90_000 / CARRY_SAMPLE_RATE;
    let ts = audio_ts(stream_type, es, chunk_sizes, frame_ticks_90k);

    let (whole, disc) = observe(&ts, ts.len());
    assert_eq!(
        disc, 0,
        "{label}: a continuous stream raises no Discontinuity"
    );
    let missing: Vec<usize> = (0..es.frames.len())
        .filter(|&n| !whole.iter().any(|w| w.0 == es.frames[n][strip..]))
        .collect();
    assert_eq!(
        whole.len(),
        es.frames.len(),
        "{label}: every frame recovered, none dropped, none invented (missing {missing:?})"
    );
    for (n, (data, dts, pts, dur)) in whole.iter().enumerate() {
        assert_eq!(
            data,
            &es.frames[n][strip..],
            "{label}: frame {n} byte-exact"
        );
        // THE PTS RULE: a frame — a carried one included — sits at the
        // frame-exact cursor, i.e. the PTS of the PES in which its first
        // byte arrived plus the intrinsic durations of the frames before it.
        let want = CARRY_BASE_TRACK + n as i64 * samples_per_frame;
        assert_eq!(*dts, Some(want), "{label}: frame {n} dts");
        assert_eq!(*pts, Some(want), "{label}: frame {n} pts");
        assert_eq!(
            *dur,
            Some(samples_per_frame as u32),
            "{label}: frame {n} duration"
        );
    }

    // Batch entry point.
    let media = crate::collect::media_from_ts(&ts).expect("batch demux");
    let batch: Vec<_> = media.tracks[0]
        .samples
        .iter()
        .map(|s| {
            (
                s.data.to_vec(),
                s.timing.and_then(|t| t.dts()),
                s.timing.and_then(|t| t.pts()),
                s.timing.and_then(|t| t.duration()),
            )
        })
        .collect();
    assert_eq!(batch, whole, "{label}: batch == streaming");

    // Streaming, arbitrary feed splits: identical sample sequence.
    for chunk in [1usize, 7, 187, 188, 189, 1000] {
        let (got, d) = observe(&ts, chunk);
        assert_eq!((got, d), (whole.clone(), 0), "{label}: feed chunk {chunk}");
    }

    // TS muxer round trip: zero gaps.
    let ts2 = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
        .expect("remux to TS");
    let (again, disc2) = observe(&ts2, ts2.len());
    assert_eq!(disc2, 0, "{label}: remux has no Discontinuity");
    assert_eq!(again.len(), whole.len(), "{label}: remux frame count");
    for (n, (a, w)) in again.iter().zip(&whole).enumerate() {
        assert_eq!(a.0, w.0, "{label}: remux frame {n} bytes");
    }
    for pair in again.windows(2) {
        assert_eq!(
            pair[1].1.unwrap() - pair[0].1.unwrap(),
            samples_per_frame,
            "{label}: remux has no timeline gap"
        );
    }
}
/// Append `value` as `bits` bits MSB-first (ETSI TS 102 114 / 366 syntax
/// tables are all MSB-first bit fields).
pub(super) fn put_bits(out: &mut Vec<u8>, nbits: &mut usize, value: u64, bits: usize) {
    for i in (0..bits).rev() {
        if (*nbits).is_multiple_of(8) {
            out.push(0);
        }
        let bit = ((value >> i) & 1) as u8;
        *out.last_mut().unwrap() |= bit << (7 - (*nbits % 8));
        *nbits += 1;
    }
}
/// AC-3 syncframe header + `body` filler bytes (ETSI TS 102 366 §4.3):
/// `syncword | crc1 | fscod(2) frmsizecod(6) | bsid=8 bsmod=0 acmod=2
/// dsurmod lfeon`. `fscod_frmsizecod` is the combined byte.
pub(super) fn ac3_header(fscod_frmsizecod: u8, body: usize) -> Vec<u8> {
    let mut h = alloc::vec![0x0B, 0x77, 0x00, 0x00, fscod_frmsizecod];
    let mut n = h.len() * 8;
    put_bits(&mut h, &mut n, 8, 5); // bsid
    put_bits(&mut h, &mut n, 0, 3); // bsmod
    put_bits(&mut h, &mut n, 2, 3); // acmod = 2/0
    put_bits(&mut h, &mut n, 0, 2); // dsurmod
    put_bits(&mut h, &mut n, 0, 1); // lfeon
    h.extend_from_slice(&body_bytes(3, body));
    h
}
/// A whole AC-3 syncframe: `fscod 0` (48 kHz), `frmsizecod 0` (32 kbit/s,
/// 64 words = 128 bytes, Table 4.13), body made distinct by `n`.
pub(super) fn ac3_frame(n: usize) -> Vec<u8> {
    let mut f = ac3_header(0x00, 0);
    let hdr = f.len();
    f.extend_from_slice(&body_bytes(n, 128 - hdr));
    assert_eq!(f.len(), 128);
    // Every real frame carries a valid `crc2` (ETSI TS 102 366 §4.4.5.2),
    // and the demux delivers a syncframe only when it checks out.
    test_harness::ac3::stamp_crc2(&mut f);
    assert_eq!(
        Ac3SyncframeInfo::parse_at(&f, 0).unwrap().frame_len_bytes(),
        Some(128)
    );
    f
}
/// E-AC-3 independent-substream header (ETSI TS 102 366 Annex E §E.1.2.2):
/// `syncword | strmtyp=0 substreamid=0 frmsiz | fscod=0 numblkscod=3
/// acmod=2 lfeon=0 | bsid=16`, then `body` filler. Frame = `(frmsiz+1)*2` B.
pub(super) fn eac3_header(frmsiz: u16, body: usize) -> Vec<u8> {
    let mut h = alloc::vec![0x0B, 0x77];
    let mut n = 16;
    put_bits(&mut h, &mut n, 0, 2); // strmtyp
    put_bits(&mut h, &mut n, 0, 3); // substreamid
    put_bits(&mut h, &mut n, frmsiz as u64, 11);
    put_bits(&mut h, &mut n, 0, 2); // fscod = 48 kHz
    put_bits(&mut h, &mut n, 3, 2); // numblkscod = 6 blocks
    put_bits(&mut h, &mut n, 2, 3); // acmod = 2/0
    put_bits(&mut h, &mut n, 0, 1); // lfeon
    put_bits(&mut h, &mut n, 16, 5); // bsid
    h.extend_from_slice(&body_bytes(4, body));
    h
}
/// A whole E-AC-3 syncframe of 128 bytes (`frmsiz = 63`), body varies by `n`.
pub(super) fn eac3_frame(n: usize) -> Vec<u8> {
    let mut f = eac3_header(63, 0);
    let hdr = f.len();
    f.extend_from_slice(&body_bytes(n, 128 - hdr));
    assert_eq!(f.len(), 128);
    // Every real frame carries a valid `crc2` (ETSI TS 102 366 §E.2.2), and
    // the demux delivers a syncframe only when it checks out.
    test_harness::ac3::stamp_crc2(&mut f);
    let info = Ec3SyncframeInfo::parse_at(&f, 0).unwrap();
    assert_eq!((info.frmsiz() as usize + 1) * 2, 128);
    assert_eq!(info.samples_per_frame(), 1536);
    f
}
/// DTS core frame header (ETSI TS 102 114 Table 5-1; private/specs-verified/mpeg/transmux/codec/
/// dts-core-frame.md): `SYNC | FTYPE=1 SHORT=31 CPF=0 NBLKS=15 FSIZE |
/// AMODE=2 SFREQ=13 RATE=15 | FixedBit..HFLAG=0`, then `body` filler.
/// A frame is `FSIZE + 1` bytes and decodes `32 * (NBLKS + 1)` = 512 samples.
pub(super) fn dts_header(fsize: u16, body: usize) -> Vec<u8> {
    let mut h = DTS_CORE_SYNC_WORD.to_be_bytes().to_vec();
    let mut n = 32;
    put_bits(&mut h, &mut n, 1, 1); // FTYPE: normal frame
    put_bits(&mut h, &mut n, 31, 5); // SHORT
    put_bits(&mut h, &mut n, 0, 1); // CPF
    put_bits(&mut h, &mut n, 15, 7); // NBLKS
    put_bits(&mut h, &mut n, fsize as u64, 14);
    put_bits(&mut h, &mut n, 2, 6); // AMODE: 2 channels (A + B)
    put_bits(&mut h, &mut n, 13, 4); // SFREQ: 48 kHz
    put_bits(&mut h, &mut n, 15, 5); // RATE
    put_bits(&mut h, &mut n, 0, 1); // FixedBit
    put_bits(&mut h, &mut n, 0, 1); // DYNF
    put_bits(&mut h, &mut n, 0, 1); // TIMEF
    put_bits(&mut h, &mut n, 0, 1); // AUXF
    put_bits(&mut h, &mut n, 0, 1); // HDCD
    put_bits(&mut h, &mut n, 0, 3); // EXT_AUDIO_ID
    put_bits(&mut h, &mut n, 0, 1); // EXT_AUDIO
    put_bits(&mut h, &mut n, 0, 1); // ASPF
    put_bits(&mut h, &mut n, 0, 2); // LFF: no LFE
    put_bits(&mut h, &mut n, 0, 1); // HFLAG
    h.extend_from_slice(&body_bytes(5, body));
    h
}
/// A whole DTS core frame of 512 bytes (`FSIZE = 511`).
pub(super) fn dts_frame(n: usize) -> Vec<u8> {
    let mut f = dts_header(511, 0);
    let hdr = f.len();
    f.extend_from_slice(&body_bytes(n, 512 - hdr));
    assert_eq!(f.len(), 512);
    let info = DtsCoreFrameInfo::parse_at(&f, 0).unwrap();
    assert_eq!(
        (
            info.frame_size(),
            info.samples_per_frame(),
            info.sample_rate()
        ),
        (512, 512, 48_000)
    );
    f
}
/// Dependent-substream syncframe of 64 bytes (`frmsiz = 31`): `syncword |
/// strmtyp=1 substreamid=0 frmsiz | fscod=0 numblkscod=3 acmod=2 lfeon=0 |
/// bsid=16 | dialnorm compre chanmape=1 chanmap | mixmdate=0 infomdate=0`
/// (§E.1.2.2), filler body varying by `n`.
pub(super) fn eac3_dependent_frame(n: usize) -> Vec<u8> {
    eac3_dependent_frame_sized(n, 64)
}
/// [`eac3_dependent_frame`] of `len` bytes (`frmsiz = len / 2 - 1`).
pub(super) fn eac3_dependent_frame_sized(n: usize, len: usize) -> Vec<u8> {
    let mut h = alloc::vec![0x0B, 0x77];
    let mut nb = 16;
    put_bits(&mut h, &mut nb, 1, 2); // strmtyp = dependent
    put_bits(&mut h, &mut nb, 0, 3); // substreamid (dependent substreams are numbered from 0)
    put_bits(&mut h, &mut nb, (len / 2 - 1) as u64, 11); // frmsiz
    put_bits(&mut h, &mut nb, 0, 2); // fscod
    put_bits(&mut h, &mut nb, 3, 2); // numblkscod
    put_bits(&mut h, &mut nb, 2, 3); // acmod
    put_bits(&mut h, &mut nb, 0, 1); // lfeon
    put_bits(&mut h, &mut nb, 16, 5); // bsid
    put_bits(&mut h, &mut nb, 31, 5); // dialnorm
    put_bits(&mut h, &mut nb, 0, 1); // compre
    put_bits(&mut h, &mut nb, 1, 1); // chanmape
    // Table E.1.4 bits 6 (Lrs/Rrs) and 7 (Cs), bit 0 = MSB.
    put_bits(&mut h, &mut nb, (1 << 9) | (1 << 8), 16); // chanmap
    put_bits(&mut h, &mut nb, 0, 1); // mixmdate
    put_bits(&mut h, &mut nb, 0, 1); // infomdate
    let hdr = h.len();
    h.extend_from_slice(&body_bytes(n + 1000, len - hdr));
    assert_eq!(h.len(), len);
    // Every real frame carries a valid `crc2` (§E.2.2), and the probe
    // chooses frames by it.
    test_harness::ac3::stamp_crc2(&mut h);
    let info = Ec3SyncframeInfo::parse_at(&h, 0).unwrap();
    assert_eq!(info.strmtyp(), EAC3_STRMTYP_DEPENDENT);
    h
}
/// `n` access units of `independent(i) ++ eac3_dependent_frame(i)`.
pub(super) fn eac3_aus(independent: impl Fn(usize) -> Vec<u8>, n: usize) -> AudioEs {
    audio_es(
        (0..n)
            .map(|i| [independent(i), eac3_dependent_frame(i)].concat())
            .collect(),
    )
}
/// The real independent frames of the committed Dolby E-AC-3 capture.
pub(super) fn real_eac3_independent_frames() -> Vec<Vec<u8>> {
    let path = test_fixtures::path("ts/dolby/eac3.ts");
    let ts = std::fs::read(path).expect("committed Dolby E-AC-3 capture");
    let media = crate::collect::media_from_ts(&ts).expect("demux real E-AC-3");
    media.tracks[0]
        .samples
        .iter()
        .map(|s| s.data.to_vec())
        .collect()
}
/// PES sizes that put a boundary at every `split` bytes into an access unit
/// of `au_len`: first PES = `split` bytes, then whole-AU strides.
pub(super) fn boundary_sizes(split: usize, au_len: usize) -> Vec<usize> {
    let mut v = alloc::vec![split];
    v.extend(core::iter::repeat_n(au_len, 64));
    v
}
/// Config of the first track of `ts`.
pub(super) fn first_track_config(ts: &[u8]) -> CodecConfig {
    let media = crate::collect::media_from_ts(ts).expect("demux");
    media.tracks[0].spec.config.clone()
}
/// Current carry length of the audio PID, if it is a live audio track.
pub(super) fn carry_len(d: &StreamingTsDemux) -> Option<usize> {
    match d.streams.get(&ES_PID_UNDER_TEST)?.track.as_ref()? {
        TrackState::Live(live) => match &live.kind {
            LiveKind::Audio { anchor, .. } => Some(anchor.carry.len()),
            _ => None,
        },
        _ => None,
    }
}
/// ADTS frames of the committed `fixtures/audio/aac.adts` fixture (48 kHz,
/// the frame length taken from each frame's own header).
pub(super) fn adts_frames() -> Vec<Vec<u8>> {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("../fixtures/audio/aac.adts");
    let es = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut frames = Vec::new();
    let mut at = 0usize;
    while at + 7 <= es.len() {
        assert_eq!((es[at], es[at + 1] & 0xF0), (0xFF, 0xF0), "ADTS syncword");
        let len = (usize::from(es[at + 3] & 0x03) << 11)
            | (usize::from(es[at + 4]) << 3)
            | (usize::from(es[at + 5]) >> 5);
        assert!(len >= 7 && at + len <= es.len());
        frames.push(es[at..at + len].to_vec());
        at += len;
    }
    frames
}
pub(super) fn real_h264_ts() -> Vec<u8> {
    std::fs::read(test_fixtures::path("ts/h264-aac.ts")).expect("ts/h264-aac.ts")
}
pub(super) fn video_pid_and_track(bytes: &[u8]) -> (u16, TrackId) {
    let media = crate::collect::media_from_ts(bytes).expect("demux");
    let track = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video())
        .expect("video track");
    (
        track.spec.source_pid.expect("source pid").value(),
        track.spec.track_id,
    )
}
pub(super) fn packets_of_pid(bytes: &[u8]) -> Vec<usize> {
    (0..bytes.len() / TS_PACKET_SIZE)
        .filter(|i| bytes[i * TS_PACKET_SIZE] == 0x47)
        .map(|i| i * TS_PACKET_SIZE)
        .collect()
}
pub(super) fn pid_of(bytes: &[u8], off: usize) -> u16 {
    ((u16::from(bytes[off + 1]) & 0x1F) << 8) | u16::from(bytes[off + 2])
}
pub(super) fn drain_events(demux: &mut StreamingTsDemux) -> Vec<DemuxEvent> {
    std::iter::from_fn(|| demux.poll_event()).collect()
}
pub(super) fn real_hevc_parameter_sets() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let bytes = std::fs::read(test_fixtures::path("ts/hevc/main.ts")).expect("hevc fixture");
    let media = crate::collect::media_from_ts(&bytes).expect("demux");
    let track = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Hevc { .. }))
        .expect("HEVC track");
    let (mut vps, mut sps, mut pps) = (None, None, None);
    for nal in broadcast_bitstream::iter_length_prefixed_nals(&track.samples[0].data).expect("lp") {
        match nal_unit_type(NalCodec::Hevc, nal) {
            Some(H265_NAL_VPS) => vps = Some(nal.to_vec()),
            Some(H265_NAL_SPS) => sps = Some(nal.to_vec()),
            Some(H265_NAL_PPS) => pps = Some(nal.to_vec()),
            _ => {}
        }
    }
    (vps.expect("VPS"), sps.expect("SPS"), pps.expect("PPS"))
}
pub(super) fn flipped_nal(nal: &[u8]) -> Vec<u8> {
    let mut out = nal.to_vec();
    let at = out.len() - 2;
    out[at] ^= 0x01;
    out
}
pub(super) fn invalid_hevc_nal(nal: &[u8]) -> Vec<u8> {
    let mut out = nal.to_vec();
    out[1] &= 0xF8;
    out
}
pub(super) fn hevc_sps_from(fixture: &str) -> Vec<u8> {
    let bytes = std::fs::read(test_fixtures::path(fixture)).expect("hevc fixture");
    let media = crate::collect::media_from_ts(&bytes).expect("demux");
    let track = media
        .tracks
        .iter()
        .find(|t| matches!(t.config(), CodecConfig::Hevc { .. }))
        .expect("HEVC track");
    broadcast_bitstream::iter_length_prefixed_nals(&track.samples[0].data)
        .expect("lp")
        .into_iter()
        .find(|n| nal_unit_type(NalCodec::Hevc, n) == Some(H265_NAL_SPS))
        .expect("SPS")
        .to_vec()
}
pub(super) fn mhas_config_packet(payload: &[u8]) -> Vec<u8> {
    const TYPE_CFG: u64 = 1;
    let extra = payload.len() as u64 - 0x7FF;
    let header = (TYPE_CFG << 37) | (0x7FF << 24) | (extra & 0xFF_FFFF);
    let mut out = header.to_be_bytes()[3..].to_vec();
    out.extend_from_slice(payload);
    out
}
pub(super) fn probing_stream(codec: Codec) -> (StreamingTsDemux, Pid) {
    let mut demux = StreamingTsDemux::new(test_limits());
    let pid = Pid::from_const(0x0500);
    demux
        .register_new_es(pid, codec, Vec::new())
        .expect("register");
    (demux, pid)
}
pub(super) fn psi_section_packets_section_numbers(
    pid: Pid,
    cc0: u8,
    table_id: u8,
    section_number: u8,
    last_section_number: u8,
    body: &[u8],
) -> Vec<u8> {
    let mut section = Vec::new();
    let section_length = (SECTION_BODY_PREFIX_LEN + body.len() + CRC32_LEN) as u16;
    section.push(table_id);
    section.push(0xB0 | (section_length >> 8) as u8);
    section.push(section_length as u8);
    section.extend_from_slice(&1u16.to_be_bytes());
    section.push(0xC1);
    section.push(section_number);
    section.push(last_section_number);
    section.extend_from_slice(body);
    let crc = broadcast_common::crc32_mpeg2::compute(&section);
    section.extend_from_slice(&crc.to_be_bytes());
    let mut packetised = alloc::vec![0x00];
    packetised.extend_from_slice(&section);
    pes_packets(pid, cc0, &packetised)
}
pub(super) fn avc_ts_with_pmt_sections(section: u8, last: u8) -> Vec<u8> {
    let (sps, pps, _) = real_avc_parameter_sets();
    let idr = [0x65u8, 0x88, 0x84, 0x21];
    let au = annexb_au(&[&sps, &pps, &idr]);
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    input.extend_from_slice(&psi_section_packets_section_numbers(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        section,
        last,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AVC),
    ));
    let pes = pes_packet(ES_STREAM_ID_VIDEO, 0, Some(0), &au);
    input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, 0, &pes));
    input
}
pub(super) fn payload_packet(pid: Pid, cc: u8, pusi: bool, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
    use mpeg_ts::ts::{AdaptationFieldControl, TsHeader};
    let mut packet = null_packet();
    TsHeader {
        tei: false,
        pusi,
        pid,
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::PayloadOnly,
        continuity_counter: ContinuityCounter::from_wire_masked(cc),
    }
    .serialize_into(&mut packet[..4])
    .expect("header");
    packet[4..4 + payload.len()].copy_from_slice(payload);
    packet
}
pub(super) fn empty_adaptation_packet(pid: Pid, cc: u8, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
    use mpeg_ts::ts::{AdaptationFieldControl, TsHeader};
    let mut packet = null_packet();
    TsHeader {
        tei: false,
        pusi: false,
        pid,
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::AdaptationAndPayload,
        continuity_counter: ContinuityCounter::from_wire_masked(cc),
    }
    .serialize_into(&mut packet[..4])
    .expect("header");
    packet[4] = 0;
    packet[5..5 + payload.len()].copy_from_slice(payload);
    packet
}
pub(super) fn video_ts_with_unbounded_pes() -> Vec<u8> {
    let (sps, pps, _) = real_avc_parameter_sets();
    let idr = [0x65u8, 0x88, 0x84, 0x51];
    let au = annexb_au(&[&sps, &pps, &idr]);
    let mut pes = alloc::vec![0x00, 0x00, 0x01, 0xE0, 0x00, 0x00];
    pes.extend_from_slice(&[0x80, 0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01]);
    pes.extend_from_slice(&au);
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AVC),
    ));
    input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, 0, &pes));
    input
}
pub(super) fn pcr_only_packet(pid: Pid, base: u64, cc: u8) -> [u8; TS_PACKET_SIZE] {
    use mpeg_ts::ts::{AdaptationField, AdaptationFieldControl, Pcr, TsHeader};
    let mut adaptation = AdaptationField::new();
    adaptation.pcr = Some(Pcr::from_parts(base, 0).expect("valid PCR"));
    let body_len = adaptation.serialized_len();
    let mut packet = null_packet();
    TsHeader {
        tei: false,
        pusi: false,
        pid,
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::AdaptationOnly,
        continuity_counter: ContinuityCounter::from_wire_masked(cc),
    }
    .serialize_into(&mut packet[..4])
    .expect("header");
    packet[4] = u8::try_from(body_len).expect("adaptation length");
    adaptation
        .serialize_into(&mut packet[5..])
        .expect("adaptation field");
    packet
}
pub(super) const HOSTILE_PROGRAMS_PER_PAT_SECTION: usize = 250;
pub(super) const HOSTILE_FIRST_PMT_PID: u16 = 0x0100;
pub(super) const HOSTILE_FIRST_ES_PID: u16 = 0x1000;
pub(super) const HOSTILE_VIDEO_PIDS_PER_PROGRAM_STREAM_TYPE: u8 = 0x1B;
/// `programs` programmes, each with its own PMT PID and one H.264 PID that
/// never sends a packet.
pub(super) fn silent_programmes_ts(programs: usize) -> Vec<u8> {
    let mut ts = Vec::new();
    let mut pat_cc = 0u8;
    for first in (0..programs).step_by(HOSTILE_PROGRAMS_PER_PAT_SECTION) {
        let last = (first + HOSTILE_PROGRAMS_PER_PAT_SECTION).min(programs);
        let mut body = Vec::new();
        for i in first..last {
            body.extend_from_slice(&((i + 1) as u16).to_be_bytes());
            body.extend_from_slice(&(0xE000 | (HOSTILE_FIRST_PMT_PID + i as u16)).to_be_bytes());
        }
        let packets = psi_section_packets(PAT_PID_UNDER_TEST, pat_cc, TABLE_ID_PAT, &body);
        pat_cc = pat_cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        ts.extend_from_slice(&packets);
    }
    for i in 0..programs {
        ts.extend(psi_section_packets_for(
            Pid::from_wire_masked(HOSTILE_FIRST_PMT_PID + i as u16),
            0,
            TABLE_ID_PMT,
            (i + 1) as u16,
            &pmt_body(
                Pid::from_wire_masked(HOSTILE_FIRST_ES_PID + i as u16),
                HOSTILE_VIDEO_PIDS_PER_PROGRAM_STREAM_TYPE,
            ),
        ));
    }
    ts
}
pub(super) const HOSTILE_PROGRAMMES: usize = 1000;
pub(super) const REAL_PMT_PID: Pid = Pid::from_const(0x0E00);
pub(super) const REAL_AUDIO_PID: Pid = Pid::from_const(0x0E01);
pub(super) const REAL_PROGRAM_NUMBER: u16 = 0x0E00;
pub(super) const WARM_UP_FRAMES: usize = 40;
pub(super) const STEADY_FRAMES: usize = 100;
pub(super) const WALL_BOUND_SECS: u64 = 20;
pub(super) fn hostile_set_with_a_real_audio_programme() -> Vec<u8> {
    let mut ts = silent_programmes_ts(HOSTILE_PROGRAMMES);
    let mut body = Vec::new();
    body.extend_from_slice(&REAL_PROGRAM_NUMBER.to_be_bytes());
    body.extend_from_slice(&(0xE000 | REAL_PMT_PID.value()).to_be_bytes());
    ts.extend(psi_section_packets(
        PAT_PID_UNDER_TEST,
        15,
        TABLE_ID_PAT,
        &body,
    ));
    ts.extend(psi_section_packets_for(
        REAL_PMT_PID,
        0,
        TABLE_ID_PMT,
        REAL_PROGRAM_NUMBER,
        &pmt_body(REAL_AUDIO_PID, STREAM_TYPE_MPEG2_AUDIO),
    ));
    ts
}
pub(super) fn audio_frames(first: usize, count: usize, cc: &mut u8) -> Vec<u8> {
    let mut out = Vec::new();
    for n in first..first + count {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + n as i64 * 2160,
            None,
            &mp2_frame(n),
        );
        let packets = pes_packets(REAL_AUDIO_PID, *cc, &pes);
        *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        out.extend_from_slice(&packets);
    }
    out
}
pub(super) const LOCK_PADDING_PACKETS: usize = 8;
pub(super) fn limit_reports(demux: &mut StreamingTsDemux) -> usize {
    let mut reports = 0;
    while let Some(event) = demux.poll_event() {
        if let DemuxEvent::Damage(damage) = event
            && damage.kind() == DamageKind::LimitReached
        {
            reports += 1;
        }
    }
    reports
}
pub(super) const AUDIO_PID_UNDER_TEST: Pid = Pid::from_const(0x0200);
pub(super) fn stuffed_ts_packet(
    pid: Pid,
    pusi: bool,
    cc: u8,
    payload: &[u8],
) -> [u8; TS_PACKET_SIZE] {
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47;
    p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | if pusi { 0x40 } else { 0 };
    p[2] = (pid.value() & 0xFF) as u8;
    let room = TS_PACKET_SIZE - 4;
    if payload.len() >= room {
        p[3] = 0x10 | (cc & 0x0F);
        p[4..].copy_from_slice(&payload[..room]);
    } else {
        p[3] = 0x30 | (cc & 0x0F);
        let af_len = room - 1 - payload.len();
        p[4] = af_len as u8;
        if af_len > 0 {
            p[5] = 0;
        }
        p[TS_PACKET_SIZE - payload.len()..].copy_from_slice(payload);
    }
    p
}
pub(super) fn audio_tables_ts() -> Vec<u8> {
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
    ts.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(AUDIO_PID_UNDER_TEST, STREAM_TYPE_MPEG2_AUDIO),
    ));
    for _ in 0..LOCK_PADDING_PACKETS {
        ts.extend_from_slice(&null_packet());
    }
    ts
}
pub(super) const SECTION_PID_UNDER_TEST: Pid = Pid::from_const(0x0210);
pub(super) const DSMCC_SECTIONS: u8 = 0x0B;
pub(super) const PRIVATE_SECTION_TABLE_ID: u8 = 0xFC;
pub(super) const SECTION_BODY_LEN: usize = 300;
pub(super) fn section_tables_ts() -> Vec<u8> {
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
    ts.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(SECTION_PID_UNDER_TEST, DSMCC_SECTIONS),
    ));
    for _ in 0..LOCK_PADDING_PACKETS {
        ts.extend_from_slice(&null_packet());
    }
    ts
}
pub(super) fn two_packet_section(second_cc: u8, scrambled: bool) -> Vec<u8> {
    let mut section = alloc::vec![
        PRIVATE_SECTION_TABLE_ID,
        0x30 | (SECTION_BODY_LEN >> 8) as u8,
        SECTION_BODY_LEN as u8,
    ];
    section.extend(core::iter::repeat_n(0x5A, SECTION_BODY_LEN));
    let mut payload = alloc::vec![0u8];
    payload.extend_from_slice(&section);
    let room = TS_PACKET_SIZE - 4;
    let mut first = stuffed_ts_packet(SECTION_PID_UNDER_TEST, true, 0, &payload[..room]);
    let mut second = stuffed_ts_packet(SECTION_PID_UNDER_TEST, false, second_cc, &payload[room..]);
    if scrambled {
        first[3] |= 0x80;
        second[3] |= 0x80;
    }
    let mut out = first.to_vec();
    out.extend_from_slice(&second);
    for _ in 0..LOCK_PADDING_PACKETS {
        out.extend_from_slice(&null_packet());
    }
    out
}
pub(super) fn samples_after(extra: &[u8]) -> usize {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&section_tables_ts()).expect("tables");
    demux.feed(extra).expect("section");
    demux.finish().expect("finish");
    let mut samples = 0;
    while let Some(event) = demux.poll_event() {
        samples += usize::from(matches!(event, DemuxEvent::Sample { .. }));
    }
    samples
}
pub(super) const FIRST_PROGRAMME_PMT: Pid = Pid::from_const(0x1000);
pub(super) const SECOND_PROGRAMME_PMT: Pid = Pid::from_const(0x1001);
pub(super) const THIRD_PROGRAMME_PMT: Pid = Pid::from_const(0x1002);
pub(super) const AUDIO_FRAMES_PER_PHASE: usize = 30;
pub(super) fn pat_version(version: u8, entries: &[(u16, Pid)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (program, pid) in entries {
        body.extend_from_slice(&program.to_be_bytes());
        body.extend_from_slice(&(0xE000 | pid.value()).to_be_bytes());
    }
    psi_section_packets_versioned(
        PAT_PID_UNDER_TEST,
        version,
        TABLE_ID_PAT,
        PROGRAM_NUMBER_UNDER_TEST,
        version,
        &body,
    )
}
pub(super) fn pmt_version(pmt_pid: Pid, program: u16, version: u8, audio: Pid) -> Vec<u8> {
    psi_section_packets_versioned(
        pmt_pid,
        version,
        TABLE_ID_PMT,
        program,
        version,
        &pmt_body(audio, STREAM_TYPE_MPEG2_AUDIO),
    )
}
pub(super) fn audio_run(pid: Pid, first_cc: u8, first_frame: usize) -> Vec<u8> {
    let mut cc = first_cc;
    let mut out = Vec::new();
    for n in first_frame..first_frame + AUDIO_FRAMES_PER_PHASE {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + n as i64 * 2160,
            None,
            &mp2_frame(n),
        );
        let packets = pes_packets(pid, cc, &pes);
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        out.extend_from_slice(&packets);
    }
    out
}
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Roster {
    Added(u16, u32),
    Removed(u32),
    Sample(u32),
}
pub(super) fn roster(demux: &mut StreamingTsDemux) -> Vec<Roster> {
    let mut out = Vec::new();
    while let Some(event) = demux.poll_event() {
        match event {
            DemuxEvent::TrackAdded(spec) => out.push(Roster::Added(
                spec.source_pid.map_or(0, |p| p.value()),
                spec.track_id.value(),
            )),
            DemuxEvent::TrackRemoved { track_id, .. } => {
                out.push(Roster::Removed(track_id.value()));
            }
            DemuxEvent::Sample { track_id, .. } => out.push(Roster::Sample(track_id.value())),
            _ => {}
        }
    }
    out
}
pub(super) fn padded(mut ts: Vec<u8>) -> Vec<u8> {
    for _ in 0..LOCK_PADDING_PACKETS {
        ts.extend_from_slice(&null_packet());
    }
    ts
}
pub(super) const PRE_PMT_LEAD_NULLS: usize = 8;
pub(super) const FRAMES_PER_PES: usize = 3;
pub(super) const PES_PER_CAPTURE: usize = 3;
pub(super) fn audio_frame_packets(first_frame: usize, cc: &mut u8) -> Vec<[u8; TS_PACKET_SIZE]> {
    let frames: Vec<u8> = (first_frame..first_frame + FRAMES_PER_PES)
        .flat_map(mp2_frame)
        .collect();
    let pes = pes_packet(
        ES_STREAM_ID_MPEG_AUDIO,
        CARRY_BASE_PTS_90K + first_frame as i64 * 2160,
        None,
        &frames,
    );
    let bytes = pes_packets(AUDIO_PID_UNDER_TEST, *cc, &pes);
    *cc = cc.wrapping_add((bytes.len() / TS_PACKET_SIZE) as u8);
    bytes
        .chunks_exact(TS_PACKET_SIZE)
        .map(|c| <[u8; TS_PACKET_SIZE]>::try_from(c).expect("one packet"))
        .collect()
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Arrival {
    BeforePmt,
    AfterPmt,
}
pub(super) fn capture(
    arrival: Arrival,
    policy: UnitLossPolicy,
    mutate: impl Fn(usize, &mut [u8; TS_PACKET_SIZE]) -> bool,
) -> Vec<DemuxEvent> {
    let mut ts = Vec::new();
    if arrival == Arrival::AfterPmt {
        ts.extend(audio_tables_ts());
    }
    for _ in 0..PRE_PMT_LEAD_NULLS {
        ts.extend_from_slice(&null_packet());
    }
    let mut cc = 0u8;
    let mut index = 0usize;
    for unit in 0..PES_PER_CAPTURE {
        for mut packet in audio_frame_packets(unit * FRAMES_PER_PES, &mut cc) {
            if mutate(index, &mut packet) {
                ts.extend_from_slice(&packet);
            }
            index += 1;
        }
    }
    if arrival == Arrival::BeforePmt {
        ts.extend(audio_tables_ts());
    }
    let mut demux = StreamingTsDemux::new(test_limits().with_damaged_units(policy));
    demux.feed(&ts).expect("capture");
    demux.finish().expect("finish");
    std::iter::from_fn(|| demux.poll_event()).collect()
}
pub(super) fn samples(events: &[DemuxEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
        .count()
}
pub(super) fn flagged(events: &[DemuxEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, DemuxEvent::Sample { sample, .. } if sample.flags.damaged))
        .count()
}
pub(super) fn reports(events: &[DemuxEvent], kind: DamageKind) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, DemuxEvent::Damage(d) if d.kind() == kind))
        .count()
}
pub(super) const SECOND_PACKET_OF_FIRST_FRAME: usize = 1;
pub(super) const ARRIVALS: [Arrival; 2] = [Arrival::BeforePmt, Arrival::AfterPmt];
pub(super) fn never_intact(events: &[DemuxEvent]) -> Vec<(u16, Option<u8>, u64)> {
    events
        .iter()
        .filter_map(|event| match event {
            DemuxEvent::InputDegraded {
                kind:
                    InputDegradation::StreamNeverIntact {
                        stream_type,
                        units_dropped,
                    },
                provenance,
                ..
            } => Some((
                provenance.pid.map_or(0, |pid| pid.value()),
                *stream_type,
                *units_dropped,
            )),
            _ => None,
        })
        .collect()
}
pub(super) const EVERY_FIFTH_PACKET: usize = 5;

pub(super) type Observed = (Vec<(Vec<u8>, Option<i64>, Option<i64>, Option<u32>)>, usize);
