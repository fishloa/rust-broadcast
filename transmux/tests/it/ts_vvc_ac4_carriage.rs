//! MPEG-2 TS carriage of VVC (ISO/IEC 13818-1 clause 2.23, `stream_type` 0x33)
//! and AC-4 (ETSI TS 101 154 V2.10.1 §6.6/§6.7: `private_stream_1`, AC-4 sync
//! frames, AC-4 descriptor carrying the `ac4_dsi`).
//!
//! No real transport stream carrying either codec is held (the TS fixture scan
//! found none), so the proof is a round trip from real MP4 / AC-4 elementary
//! stream bytes through this crate's own muxer and demuxer: it checks
//! self-consistency, not interoperability. The external-oracle tests at the
//! end skip loudly when `ffprobe` is absent.

use crate::ts_mux_stage;
use crate::ts_psi::{TS, first_section, parse_pat, payload_offset, pid_of, pusi_of};
use broadcast_bitstream::ac4_syncframe::{build_syncframe, split_syncframes};
use broadcast_bitstream::annexb::iter_length_prefixed_nals;
use broadcast_core::timescale::Timescale;
use isobmff::ac4::Ac4SpecificBox;
use test_harness::collect::{CollectMode, Collected as Media, CollectedTrack as Track};
use transmux::TrackId;
use transmux::pipeline::{CodecConfig, Sample, TrackSpec};

const VVC_AUD: u8 = 20;
const VVC_VPS: u8 = 14;
const VVC_SPS: u8 = 15;
const VVC_PPS: u8 = 16;
const DAC4_ORACLE: &str = "20a401400000001fffffffe0010ff88000004200000250100000030080";
const AC4_FRAME_TICKS: u32 = 1920;
const AC4_TIMESCALE: u32 = 48_000;

fn vvc_nal_type(nal: &[u8]) -> u8 {
    (nal[1] >> 3) & 0x1F
}

/// `(stream_type, pid, descriptor bytes)` of every PMT entry in `ts`.
fn pmt_entries(ts: &[u8]) -> Vec<(u8, u16, Vec<u8>)> {
    let pat = first_section(ts, 0).expect("PAT");
    let (_, pmt_pid) = parse_pat(&pat)[0];
    let sec = first_section(ts, pmt_pid).expect("PMT");
    let body = &sec[8..sec.len() - 4];
    let program_info = (usize::from(body[2] & 0x0F) << 8) | usize::from(body[3]);
    let mut i = 4 + program_info;
    let mut out = Vec::new();
    while i + 5 <= body.len() {
        let st = body[i];
        let pid = (u16::from(body[i + 1] & 0x1F) << 8) | u16::from(body[i + 2]);
        let n = (usize::from(body[i + 3] & 0x0F) << 8) | usize::from(body[i + 4]);
        out.push((st, pid, body[i + 5..i + 5 + n].to_vec()));
        i += 5 + n;
    }
    out
}

/// Every PES packet payload of `pid`, with its `stream_id`.
fn pes_payloads(ts: &[u8], pid: u16) -> Vec<(u8, Vec<u8>)> {
    let mut out: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut cur: Option<(u8, Vec<u8>)> = None;
    for pkt in ts.chunks_exact(TS).filter(|p| pid_of(p) == pid) {
        let off = payload_offset(pkt);
        if off >= TS {
            continue;
        }
        let payload = &pkt[off..];
        if pusi_of(pkt) {
            out.extend(cur.take());
            let header_len = 9 + usize::from(payload[8]);
            cur = Some((payload[3], payload[header_len..].to_vec()));
        } else if let Some((_, data)) = cur.as_mut() {
            data.extend_from_slice(payload);
        }
    }
    out.extend(cur);
    out
}

fn vvc_media() -> Media {
    test_harness::collect::media_from_mp4(
        &test_fixtures::read("mp4/frag/vvc.frag.mp4"),
        CollectMode::Seekable,
    )
    .expect("demux vvc.frag.mp4")
}

fn nals_without_framing(sample: &Sample) -> Vec<Vec<u8>> {
    iter_length_prefixed_nals(&sample.data)
        .expect("length-prefixed")
        .into_iter()
        .filter(|n| !matches!(vvc_nal_type(n), VVC_AUD | VVC_VPS | VVC_SPS | VVC_PPS))
        .map(<[u8]>::to_vec)
        .collect()
}

#[test]
fn vvc_mp4_to_ts_signals_stream_type_0x33_and_an_aud_per_access_unit() {
    let media = vvc_media();
    let track = &media.tracks[0];
    assert!(matches!(track.config(), CodecConfig::Vvc { .. }));
    let ts = ts_mux_stage::mux(&media);

    let entries = pmt_entries(&ts);
    assert_eq!(entries.len(), 1);
    let (stream_type, pid, _) = &entries[0];
    assert_eq!(*stream_type, 0x33);

    let aus = pes_payloads(&ts, *pid);
    assert_eq!(aus.len(), track.samples.len());
    for (i, (stream_id, payload)) in aus.iter().enumerate() {
        assert!((0xE0..=0xEF).contains(stream_id), "video stream_id family");
        let first: Vec<&[u8]> = broadcast_bitstream::annexb::iter_annexb_nals(payload)
            .take(1)
            .collect();
        assert_eq!(vvc_nal_type(first[0]), VVC_AUD, "AU {i} starts with an AUD");
        let auds = broadcast_bitstream::annexb::iter_annexb_nals(payload)
            .filter(|n| vvc_nal_type(n) == VVC_AUD)
            .count();
        assert_eq!(auds, 1, "exactly one AUD per access unit");
    }
    let key_has_sps = broadcast_bitstream::annexb::iter_annexb_nals(&aus[0].1)
        .any(|n| vvc_nal_type(n) == VVC_SPS);
    assert!(key_has_sps, "the first (IRAP) access unit repeats the SPS");
}

#[test]
fn vvc_ts_round_trip_recovers_the_same_samples_and_a_usable_config() {
    let media = vvc_media();
    let src = &media.tracks[0];
    let ts = ts_mux_stage::mux(&media);
    let back = test_harness::collect::media_from_ts(&ts).expect("demux the produced TS");
    assert_eq!(back.tracks.len(), 1);
    let dst = &back.tracks[0];

    let (
        CodecConfig::Vvc {
            width: sw,
            height: sh,
            config: sc,
        },
        CodecConfig::Vvc {
            width: dw,
            height: dh,
            config: dc,
        },
    ) = (src.config(), dst.config())
    else {
        panic!("both tracks are VVC");
    };
    assert_eq!((sw, sh), (dw, dh));
    assert_eq!((*dw, *dh), (320, 240));
    assert_eq!(dc.config.sps(), sc.config.sps(), "same SPS bytes");

    assert_eq!(dst.samples.len(), src.samples.len());
    let to_90k = |ticks: i64, scale: Timescale| ticks * 90_000 / i64::from(scale.get());
    for (i, (a, b)) in src.samples.iter().zip(&dst.samples).enumerate() {
        assert_eq!(
            nals_without_framing(a),
            nals_without_framing(b),
            "AU {i} NALs"
        );
        let ta = a.timing.expect("timed");
        let tb = b.timing.expect("timed");
        let rel = |dts: i64, first: &Sample, scale: Timescale| {
            to_90k(dts, scale) - to_90k(first.timing.unwrap().dts().unwrap(), scale)
        };
        let delta = rel(ta.dts().unwrap(), &src.samples[0], src.timescale())
            - rel(tb.dts().unwrap(), &dst.samples[0], dst.timescale());
        assert!(delta.abs() <= 1, "AU {i} dts differs by {delta} ticks of 90 kHz");
        assert_eq!(a.flags.is_sync, b.flags.is_sync, "AU {i} sync flag");
    }
}

#[test]
fn vvc_remux_is_idempotent_on_the_elementary_stream() {
    let first = ts_mux_stage::mux(&vvc_media());
    let media1 = test_harness::collect::media_from_ts(&first).expect("demux 1");
    let second = ts_mux_stage::mux(&media1);
    let pid_of_video = |ts: &[u8]| pmt_entries(ts)[0].1;
    let es1 = pes_payloads(&first, pid_of_video(&first));
    let es2 = pes_payloads(&second, pid_of_video(&second));
    assert_eq!(es1, es2, "PES payloads byte-identical across a remux");
}

fn ac4_media() -> (Media, Vec<Vec<u8>>) {
    let es = test_fixtures::read("ts/ac4/ac4-channel.ac4");
    let raws: Vec<Vec<u8>> = split_syncframes(&es)
        .iter()
        .map(|f| f.raw_frame().to_vec())
        .collect();
    let dsi = test_fixtures::hex_bytes(DAC4_ORACLE);
    let timescale = Timescale::try_new(AC4_TIMESCALE).unwrap();
    let spec = TrackSpec::new(
        TrackId::new(1),
        timescale,
        CodecConfig::Ac4 {
            config: Ac4SpecificBox::new(dsi),
            channel_count: 2,
            sample_rate: AC4_TIMESCALE,
            sample_size: 16,
        },
    );
    let samples: Vec<Sample> = raws
        .iter()
        .enumerate()
        .map(|(i, raw)| {
            let dts = i64::from(AC4_FRAME_TICKS) * i as i64;
            Sample::new(
                raw.clone(),
                Some(dts),
                Some(dts),
                Some(AC4_FRAME_TICKS),
                i == 0,
            )
            .unwrap()
        })
        .collect();
    (Media::new(vec![Track::new(spec, samples)], timescale), raws)
}

#[test]
fn ac4_real_frames_to_ts_use_private_stream_1_and_the_ac4_descriptor() {
    let (media, raws) = ac4_media();
    let ts = ts_mux_stage::mux(&media);
    let entries = pmt_entries(&ts);
    assert_eq!(entries.len(), 1);
    let (stream_type, pid, descriptors) = &entries[0];
    assert_eq!(*stream_type, 0x06);
    assert_eq!(descriptors[0], 0x7F, "extension_descriptor");
    assert_eq!(descriptors[2], 0x15, "AC-4 descriptor_tag_extension");

    let pes = pes_payloads(&ts, *pid);
    assert_eq!(pes.len(), raws.len());
    for ((stream_id, payload), raw) in pes.iter().zip(&raws) {
        assert_eq!(*stream_id, 0xBD);
        assert_eq!(payload, &build_syncframe(raw).unwrap());
    }
}

#[test]
fn ac4_ts_round_trip_returns_the_raw_frames_the_timing_and_the_dsi() {
    let (media, raws) = ac4_media();
    let ts = ts_mux_stage::mux(&media);
    let back = test_harness::collect::media_from_ts(&ts).expect("demux the produced TS");
    assert_eq!(back.tracks.len(), 1);
    let dst = &back.tracks[0];
    let CodecConfig::Ac4 {
        config,
        sample_rate,
        ..
    } = dst.config()
    else {
        panic!("an AC-4 track");
    };
    assert_eq!(config.ac4_dsi, test_fixtures::hex_bytes(DAC4_ORACLE));
    assert_eq!(*sample_rate, 48_000);
    assert_eq!(dst.timescale().get(), AC4_TIMESCALE);
    assert_eq!(dst.samples.len(), raws.len());
    let first_dts = dst.samples[0].timing.unwrap().dts().unwrap();
    for (i, (sample, raw)) in dst.samples.iter().zip(&raws).enumerate() {
        assert_eq!(sample.data.as_ref(), raw.as_slice(), "frame {i}");
        let t = sample.timing.unwrap();
        assert_eq!(t.duration(), Some(AC4_FRAME_TICKS));
        assert_eq!(
            t.dts().unwrap() - first_dts,
            i64::from(AC4_FRAME_TICKS) * i as i64
        );
    }
}

#[test]
fn ac4_descriptor_without_a_dsi_stays_an_opaque_data_track() {
    use transmux::pipeline::{DataCarriage, DataIdentity};
    let descriptor = vec![0x7F, 0x02, 0x15, 0x00];
    let timescale = Timescale::try_new(90_000).unwrap();
    let spec = TrackSpec::new(
        TrackId::new(1),
        timescale,
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: descriptor,
                carriage: DataCarriage::Pes,
            },
        },
    );
    let samples: Vec<Sample> = (0..4i64)
        .map(|i| {
            Sample::new(
                vec![1, 2, 3],
                Some(i * 3600),
                Some(i * 3600),
                Some(3600),
                true,
            )
            .unwrap()
        })
        .collect();
    let media = Media::new(vec![Track::new(spec, samples)], timescale);
    let ts = ts_mux_stage::mux(&media);
    let back = test_harness::collect::media_from_ts(&ts).expect("demux");
    assert!(matches!(back.tracks[0].config(), CodecConfig::Data { .. }));
}
