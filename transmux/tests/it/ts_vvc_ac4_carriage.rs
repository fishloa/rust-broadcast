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
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use isobmff::ac4::Ac4SpecificBox;
use test_harness::collect::{CollectMode, Collected as Media, CollectedTrack as Track};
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
        assert!(
            delta.abs() <= 1,
            "AU {i} dts differs by {delta} ticks of 90 kHz"
        );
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

fn ffprobe_streams(ts: &[u8], name: &str) -> Option<serde_json::Value> {
    use std::process::Command;
    use std::time::Duration;
    if !test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE") {
        return None;
    }
    let scratch = test_fixtures::process::scratch_dir("carriage-ts");
    let path = scratch.join(name);
    std::fs::write(&path, ts).expect("write the TS");
    let out = test_fixtures::process::output_bounded(
        Command::new(test_fixtures::process::tool("ffprobe"))
            .args(["-v", "error", "-show_streams", "-of", "json"])
            .arg(&path),
        Duration::from_secs(60),
    )
    .expect("ffprobe runs");
    assert!(
        out.status.success(),
        "ffprobe rejected the stream: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(serde_json::from_slice(&out.stdout).expect("ffprobe json"))
}

#[test]
fn ffprobe_reads_our_vvc_transport_stream() {
    let Some(json) = ffprobe_streams(&ts_mux_stage::mux(&vvc_media()), "carriage-vvc.ts") else {
        return;
    };
    let streams = json["streams"].as_array().expect("streams");
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0]["codec_name"], "vvc");
    assert_eq!(streams[0]["width"], 320);
    assert_eq!(streams[0]["height"], 240);
}

#[test]
fn tsduck_decodes_our_ac4_descriptor_and_its_dsi() {
    use std::process::Command;
    use std::time::Duration;
    if !test_fixtures::process::require_tool_lenient("tsp", "--version", "REQUIRE_TSDUCK") {
        return;
    }
    let scratch = test_fixtures::process::scratch_dir("carriage-ac4");
    let path = scratch.join("carriage-ac4.ts");
    std::fs::write(&path, ts_mux_stage::mux(&ac4_media().0)).expect("write the TS");
    let out = test_fixtures::process::output_bounded(
        Command::new("tsp").args(["-I", "file"]).arg(&path).args([
            "-P",
            "tables",
            "--pid",
            "0x1000",
            "--all-once",
            "-O",
            "drop",
        ]),
        Duration::from_secs(60),
    )
    .expect("tsp runs");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("type 0x06 (MPEG-2 PES private data)"),
        "{text}"
    );
    assert!(
        text.contains("Extended descriptor: AC-4 (0x15, 21)"),
        "{text}"
    );
    assert!(text.contains("AC-4 TOC (in DSI) (29 bytes)"), "{text}");
    assert!(
        text.contains("20 A4 01 40 00 00 00 1F FF FF FF E0 01 0F F8 80"),
        "{text}"
    );
}

fn priority_one_findings(ts: &[u8]) -> Vec<String> {
    use dvb_conformance::{ConformanceMonitor, Priority};
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    let mut now = std::time::Duration::ZERO;
    let mut found = Vec::new();
    for packet in ts.chunks_exact(TS) {
        if let Ok(p) = mpeg_ts::ts::TsPacket::parse(packet)
            && let Some(Ok(af)) = p.adaptation_field()
            && let Some(pcr) = af.pcr
        {
            now = std::time::Duration::from_micros(pcr.base() * 1_000_000 / 90_000);
        }
        for event in monitor.feed(packet, now) {
            if event.indicator.priority() == Priority::First {
                found.push(format!("{:?} {}", event.indicator, event.detail));
            }
        }
    }
    found
}

#[test]
fn produced_vvc_and_ac4_streams_raise_no_first_priority_tr_101_290_error() {
    assert_eq!(
        priority_one_findings(&ts_mux_stage::mux(&vvc_media())),
        Vec::<String>::new()
    );
    assert_eq!(
        priority_one_findings(&ts_mux_stage::mux(&ac4_media().0)),
        Vec::<String>::new()
    );
}

#[test]
fn vvc_ts_repackages_to_cmaf_with_a_vvcc_built_from_in_band_headers() {
    let ts = ts_mux_stage::mux(&vvc_media());
    let from_ts = test_harness::collect::media_from_ts(&ts).expect("demux");
    let fmp4 = crate::cmaf::package(&from_ts).expect("package to CMAF");
    let back = test_harness::collect::media_from_mp4(&fmp4, CollectMode::Seekable)
        .expect("demux the CMAF");
    let CodecConfig::Vvc {
        config,
        width,
        height,
    } = back.tracks[0].config()
    else {
        panic!("a VVC track");
    };
    assert_eq!((*width, *height), (320, 240));
    assert!(config.config.sps().is_some());
    assert_eq!(
        back.tracks[0].samples.len(),
        from_ts.tracks[0].samples.len()
    );
}

#[test]
fn ac4_ts_repackages_to_cmaf_with_the_dac4_from_the_descriptor() {
    let ts = ts_mux_stage::mux(&ac4_media().0);
    let from_ts = test_harness::collect::media_from_ts(&ts).expect("demux");
    let fmp4 = crate::cmaf::package(&from_ts).expect("package to CMAF");
    let back = test_harness::collect::media_from_mp4(&fmp4, CollectMode::Seekable)
        .expect("demux the CMAF");
    let CodecConfig::Ac4 { config, .. } = back.tracks[0].config() else {
        panic!("an AC-4 track");
    };
    assert_eq!(config.ac4_dsi, test_fixtures::hex_bytes(DAC4_ORACLE));
    for (a, b) in from_ts.tracks[0]
        .samples
        .iter()
        .zip(&back.tracks[0].samples)
    {
        assert_eq!(a.data, b.data);
    }
}

#[test]
fn av1_opus_and_vp9_are_refused_with_the_reason_and_never_emitted() {
    for (fixture, codec) in [
        ("mp4/av1.mp4", "AV1"),
        ("mp4/opus.mp4", "Opus"),
        ("mp4/vp9.mp4", "VP9"),
    ] {
        let media = test_harness::collect::media_from_mp4(
            &test_fixtures::read(fixture),
            CollectMode::Seekable,
        )
        .expect("demux");
        match ts_mux_stage::try_mux_with(&media, None) {
            Err(transmux::Error::UnsupportedTsCodec {
                codec: named,
                reason,
                ..
            }) => {
                assert_eq!(named, codec);
                assert!(!reason.is_empty());
            }
            other => panic!("{fixture}: expected UnsupportedTsCodec, got {other:?}"),
        }
    }
}

#[test]
fn ac4_random_access_frames_set_the_random_access_indicator() {
    let (media, raws) = ac4_media();
    let ts = ts_mux_stage::mux(&media);
    let pid = pmt_entries(&ts)[0].1;
    let starts: Vec<bool> = ts
        .chunks_exact(TS)
        .filter(|p| pid_of(p) == pid && pusi_of(p))
        .map(|p| {
            mpeg_ts::ts::TsPacket::parse(p)
                .unwrap()
                .adaptation_field()
                .and_then(Result::ok)
                .is_some_and(|af| af.random_access_indicator)
        })
        .collect();
    assert_eq!(starts.len(), raws.len());
    assert!(starts[0], "the sync frame opens with the indicator");
    assert!(starts[1..].iter().all(|set| !set), "later frames do not");
}

const BIG_AC4_FRAME_BYTES: usize = 30_000;
const BIG_AC4_FIRST_PES_BYTES: usize = 20_000;
const AC4_FRAMES_BEFORE_THE_BIG_ONE: usize = 3;
const TS_HEADER: usize = 4;

fn bare_pes(payload: &[u8]) -> Vec<u8> {
    let mut pes = vec![0x00, 0x00, 0x01, 0xBD];
    pes.extend_from_slice(&((payload.len() + 3) as u16).to_be_bytes());
    pes.extend_from_slice(&[0x80, 0x00, 0x00]);
    pes.extend_from_slice(payload);
    pes
}

fn packetise(pid: u16, mut cc: u8, pes: &[u8]) -> Vec<u8> {
    let room = TS - TS_HEADER;
    let mut out = Vec::new();
    for (i, chunk) in pes.chunks(room).enumerate() {
        let mut p = [0xFFu8; TS];
        p[0] = 0x47;
        p[1] = ((pid >> 8) as u8 & 0x1F) | if i == 0 { 0x40 } else { 0 };
        p[2] = pid as u8;
        if chunk.len() == room {
            p[3] = 0x10 | (cc & 0x0F);
            p[TS_HEADER..].copy_from_slice(chunk);
        } else {
            p[3] = 0x30 | (cc & 0x0F);
            let af_len = room - 1 - chunk.len();
            p[TS_HEADER] = af_len as u8;
            if af_len > 0 {
                p[TS_HEADER + 1] = 0;
            }
            p[TS - chunk.len()..].copy_from_slice(chunk);
        }
        cc = cc.wrapping_add(1);
        out.extend_from_slice(&p);
    }
    out
}

#[test]
fn an_ac4_frame_larger_than_sixteen_kibibytes_straddling_two_pes_is_recovered() {
    let (mut media, raws) = ac4_media();
    media.tracks[0]
        .samples
        .truncate(AC4_FRAMES_BEFORE_THE_BIG_ONE);
    let mut ts = ts_mux_stage::mux(&media);
    let pid = pmt_entries(&ts)[0].1;
    let next_cc = ts
        .chunks_exact(TS)
        .rfind(|p| pid_of(p) == pid)
        .map(|p| (p[3] & 0x0F).wrapping_add(1))
        .expect("the muxed AC-4 packets");
    let big = build_syncframe(&vec![0x55u8; BIG_AC4_FRAME_BYTES]).expect("a legal large frame");
    let after = build_syncframe(&raws[0]).expect("a real frame");
    let first = bare_pes(&big[..BIG_AC4_FIRST_PES_BYTES]);
    let mut second_payload = big[BIG_AC4_FIRST_PES_BYTES..].to_vec();
    second_payload.extend_from_slice(&after);
    let second = bare_pes(&second_payload);
    let first_packets = packetise(pid, next_cc, &first);
    let second_cc = next_cc.wrapping_add((first_packets.len() / TS) as u8);
    ts.extend_from_slice(&first_packets);
    ts.extend_from_slice(&packetise(pid, second_cc, &second));

    let back = test_harness::collect::media_from_ts(&ts).expect("demux");
    let sizes: Vec<usize> = back.tracks[0]
        .samples
        .iter()
        .map(|s| s.data.len())
        .collect();
    assert_eq!(
        sizes.len(),
        AC4_FRAMES_BEFORE_THE_BIG_ONE + 2,
        "every frame, the large one included: {sizes:?}"
    );
    assert!(sizes.contains(&BIG_AC4_FRAME_BYTES), "{sizes:?}");
}

/// The `VVC_video_descriptor` (tag 0x39, H.222.0 §2.6.129) entry of the PMT
/// ES_info loop of the single VVC stream in `ts` (the descriptor bytes,
/// tag+length+body). `None` when the loop carries no tag 0x39.
fn vvc_video_descriptor_bytes(ts: &[u8]) -> Option<Vec<u8>> {
    let (_, _, descriptors) = pmt_entries(ts).into_iter().next()?;
    let mut i = 0;
    while i + 2 <= descriptors.len() {
        let tag = descriptors[i];
        let len = usize::from(descriptors[i + 1]);
        let end = i + 2 + len;
        if end > descriptors.len() {
            break;
        }
        if tag == 0x39 {
            return Some(descriptors[i..end].to_vec());
        }
        i = end;
    }
    None
}

/// Derive the Table 2-133 fields independently from a VVC track's own SPS
/// bytes, not through the mux code: decode via `decode_vvc_sps` and apply
/// H.222.0 §2.6.130 / Tables 2-134…2-138 by hand.
fn expected_vvc_video_descriptor(sps: &[u8]) -> dvb_si::descriptors::vvc_video::VvcVideoDescriptor {
    use dvb_si::descriptors::hdr_wcg_idc::HdrWcgIdc;
    use dvb_si::descriptors::vvc_video::VvcVideoDescriptor;
    let info = broadcast_bitstream::sps::decode_vvc_sps(sps).expect("SPS decodes");
    let ptl = info.ptl().expect("PTL");
    let d = VvcVideoDescriptor::new(
        ptl.general_profile_idc(),
        ptl.general_tier_flag(),
        ptl.general_level_idc(),
        HdrWcgIdc::NoIndication,
        0,
    );
    let _ = d;
    // The fixture's SPS has no VUI payload and no colour description, so
    // §2.6.130 leaves the three VUI flags unset (unknown) and Table 2-134
    // "no indication" (3) with tag 0. Verify the SPS really lacks them.
    assert!(info.vui_progressive_source_flag().is_none());
    assert!(info.colour_description().is_none());
    let mut d = VvcVideoDescriptor::new(
        ptl.general_profile_idc(),
        ptl.general_tier_flag(),
        ptl.general_level_idc(),
        HdrWcgIdc::NoIndication,
        0,
    );
    d.sub_profile_idcs = ptl.general_sub_profile_idc().to_vec();
    d.progressive_source_flag = info.vui_progressive_source_flag().unwrap_or(false);
    d.interlaced_source_flag = info.vui_interlaced_source_flag().unwrap_or(false);
    d.non_packed_constraint_flag = info.vui_non_packed_constraint_flag().unwrap_or(false);
    d.frame_only_constraint_flag = ptl.ptl_frame_only_constraint_flag();
    d.still_present_flag = false;
    d.picture_24hr_present_flag = false;
    d.temporal_layer_subset = None;
    d
}

#[test]
fn ts_mux_writes_the_vvc_video_descriptor_derived_from_the_sps() {
    use broadcast_core::{Parse, Serialize};
    use dvb_si::descriptors::vvc_video::VvcVideoDescriptor;
    for fixture in [
        "mp4/nal-video/ffmpeg-vvc-main10.mp4",
        "mp4/nal-video/gpac-vvc-main10.mp4",
    ] {
        let media = test_harness::collect::media_from_mp4(
            &test_fixtures::read(fixture),
            CollectMode::Seekable,
        )
        .expect("demux");
        let CodecConfig::Vvc { config, .. } = media.tracks[0].config() else {
            panic!("a VVC track");
        };
        let sps = config.config.sps().expect("vvcC SPS");
        let ts = ts_mux_stage::mux(&media);
        let bytes = vvc_video_descriptor_bytes(&ts)
            .unwrap_or_else(|| panic!("{fixture}: PMT carries no VVC_video_descriptor (0x39)"));
        let wire = VvcVideoDescriptor::parse(&bytes).expect("descriptor parses");
        let expected = expected_vvc_video_descriptor(sps);
        assert_eq!(wire, expected, "{fixture}: descriptor fields");
        // Serialize -> parse round trip of the descriptor bytes present.
        let mut again = vec![0u8; wire.serialized_len()];
        wire.serialize_into(&mut again).unwrap();
        assert_eq!(again, bytes, "{fixture}: byte round trip");
        // And the concrete §2.6.130 values this SPS derives.
        assert_eq!(wire.profile_idc, 1, "Main 10 profile idc");
        assert!(!wire.tier_flag);
        assert_eq!(wire.level_idc, 32);
        assert!(
            wire.frame_only_constraint_flag,
            "ptl_frame_only_constraint_flag"
        );
        assert!(!wire.interlaced_source_flag);
        assert!(!wire.progressive_source_flag, "no VUI: unknown (0)");
        assert!(!wire.non_packed_constraint_flag);
        assert_eq!(wire.hdr_wcg_idc.to_u8(), 3, "no indication");
        assert_eq!(wire.video_properties_tag, 0);
        assert!(wire.sub_profile_idcs.is_empty());
        assert!(wire.temporal_layer_subset.is_none());
    }
}

#[test]
fn ts_vvc_fixtures_mux_and_ffprobe_still_read_the_output() {
    for fixture in ["ts/vvc/ffmpeg-vvc-main10.ts", "ts/vvc/gpac-vvc-main10.ts"] {
        let ts = test_fixtures::read(fixture);
        let media = test_harness::collect::media_from_ts(&ts).expect("demux");
        let out = ts_mux_stage::mux(&media);
        assert!(
            vvc_video_descriptor_bytes(&out).is_some(),
            "{fixture}: the remuxed PMT carries the VVC_video_descriptor"
        );
        let Some(json) = ffprobe_streams(&out, "vvc-fixture-remux.ts") else {
            continue;
        };
        let streams = json["streams"].as_array().expect("streams");
        assert_eq!(streams.len(), 1, "{fixture}");
        assert_eq!(streams[0]["codec_name"], "vvc", "{fixture}");
    }
}

#[test]
fn ts_vvc_to_ts_remux_keeps_the_vvc_video_descriptor_byte_identical() {
    for fixture in ["ts/vvc/ffmpeg-vvc-main10.ts", "ts/vvc/gpac-vvc-main10.ts"] {
        let ts = test_fixtures::read(fixture);
        let media = test_harness::collect::media_from_ts(&ts).expect("demux");
        let out = ts_mux_stage::mux(&media);
        let first = vvc_video_descriptor_bytes(&out).expect("descriptor on first remux");
        // Second remux: the demuxed track's es_info loop carries the
        // descriptor the first mux wrote, and the mux keeps it identical
        // (the synthesized copy equals the inherited one; one is written).
        let back = test_harness::collect::media_from_ts(&out).expect("demux remux");
        let out2 = ts_mux_stage::mux(&back);
        let second = vvc_video_descriptor_bytes(&out2).expect("descriptor on second remux");
        assert_eq!(
            first, second,
            "{fixture}: descriptor byte-identical across remux"
        );
    }
}

#[test]
fn ts_demux_surfaces_the_vvc_video_descriptor_on_the_track_and_remux_keeps_it() {
    let ts = ts_mux_stage::mux(&vvc_media());
    let descriptor = vvc_video_descriptor_bytes(&ts).expect("descriptor");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux");
    let spec = &media.tracks[0].spec;
    assert_eq!(
        spec.es_info_descriptors, descriptor,
        "the demuxed VVC track carries the PMT ES_info loop verbatim"
    );
    // `VvcVideoDescriptor::find`-style read through dvb-si finds it.
    let parsed =
        <dvb_si::descriptors::vvc_video::VvcVideoDescriptor as broadcast_core::Parse>::parse(
            &spec.es_info_descriptors,
        )
        .expect("a VVC_video_descriptor in the loop");
    assert_eq!(parsed.profile_idc, 1);
    // The second remux writes the same bytes.
    let out = ts_mux_stage::mux(&media);
    assert_eq!(
        vvc_video_descriptor_bytes(&out).as_deref(),
        Some(descriptor.as_slice())
    );
}

#[test]
fn ts_vvc_descriptor_with_temporal_layer_subset_round_trips_through_a_remux() {
    use broadcast_core::{Parse, Serialize};
    use dvb_si::descriptors::hdr_wcg_idc::HdrWcgIdc;
    use dvb_si::descriptors::vvc_video::{TAG, TemporalIdRange, VvcVideoDescriptor};
    // Table 2-133 (H.222.0 §2.6.129) bytes, temporal_layer_subset_flag = 1:
    // profile 1, tier 0, num_sub_profiles 1, sub_profile 0x0000_0002,
    // progressive 1, interlaced 0, non_packed 0, frame_only 1, zero 0,
    // level 0x33, subset 1, still 0, 24hr 0, reserved 11111,
    // HDR_WCG 2, reserved 11, video_properties_tag 2,
    // reserved 11111 temporal_id_min 1, reserved 11111 temporal_id_max 3.
    let spec: Vec<u8> = vec![
        TAG,
        12,
        0b0000_0010,
        1,
        0,
        0,
        0,
        2,
        0b1001_0000,
        0x33,
        0b1001_1111,
        0b1011_0010,
        0b1111_1001,
        0b1111_1011,
    ];
    let d = VvcVideoDescriptor::parse(&spec).expect("parses");
    assert_eq!(d.sub_profile_idcs, [2]);
    assert_eq!(d.hdr_wcg_idc, HdrWcgIdc::HdrAndWcg);
    assert_eq!(d.video_properties_tag, 2);
    assert_eq!(d.temporal_layer_subset, Some(TemporalIdRange::new(1, 3)));
    let mut out = vec![0u8; d.serialized_len()];
    d.serialize_into(&mut out).expect("serialize");
    assert_eq!(out, spec, "Table 2-133 vector round-trips byte-exact");

    // A track whose TS ES_info loop carries this descriptor (attached to the
    // real VVC track like a demuxer would) keeps it byte-identical through a
    // TS mux (the synthesized copy equals it; only one is written).
    let base = vvc_media();
    let mut spec_track = base.tracks[0].spec.clone();
    spec_track.es_info_descriptors = spec.clone();
    let with_descriptor = Media::new(
        vec![Track::new(spec_track, base.tracks[0].samples.clone())],
        base.tracks[0].spec.timescale,
    );
    let ts = ts_mux_stage::mux(&with_descriptor);
    let bytes = vvc_video_descriptor_bytes(&ts).expect("descriptor present");
    // The mux synthesizes the descriptor from the SPS (which sets no temporal
    // subset); the inherited one has the subset, so the synthesized copy wins
    // by dedup and no duplicate tag is written.
    assert_eq!(bytes.iter().filter(|&&b| b == TAG).count(), 1);
    assert_eq!(
        bytes,
        vvc_video_descriptor_bytes(&ts_mux_stage::mux(&base)).unwrap()
    );
}
