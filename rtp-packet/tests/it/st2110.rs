//! SMPTE ST 2110-20 and -30 payloads against `ffmpeg`-generated streams
//! (`private/fixtures/rtp/st2110-video/`, `private/fixtures/rtp/st2110-audio/`, see
//! their `PROVENANCE.md`): every packet parses and writes back byte for byte,
//! the reader returns exactly the samples `ffmpeg` encodes (regenerated with
//! `ffmpeg` when it is installed), and the header fields agree with
//! Wireshark's own RTP and ST 2110-20 dissectors (`tshark`, when installed).

use broadcast_core::{Parse, Serialize};
use rtp_packet::RtpPacket;
use rtp_packet::payload::st2110_20::fmtp::VideoFmtp;
use rtp_packet::payload::st2110_20::{
    self, DepacketiseLimits, Packing, Picture, Scan, VideoFormat, VideoPayload,
    depacketise as video_depacketise,
};
use rtp_packet::payload::st2110_30::{
    self, ConformanceLevel, PcmEncoding, PcmFormat, StreamShape, decode_samples, encode_samples,
};
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use test_fixtures::process::{output_bounded, require_tool, scratch_dir, tool};

const WHO: &str = "rtp-packet st2110";
const TOOL_DEADLINE: Duration = Duration::from_secs(120);
const UDP_PORT: &str = "5004";

fn datagrams(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while let [hi, lo, tail @ ..] = rest {
        let len = usize::from(u16::from_be_bytes([*hi, *lo]));
        out.push(tail[..len].to_vec());
        rest = &tail[len..];
    }
    out
}

fn load(rel: &str, sdp: &str) -> Option<(Vec<Vec<u8>>, String)> {
    let path = test_fixtures::require(&format!("{rel}.dgrams"), WHO)?;
    let sdp = test_fixtures::require(sdp, WHO)?;
    Some((
        datagrams(&std::fs::read(path).unwrap()),
        std::fs::read_to_string(sdp).unwrap(),
    ))
}

fn fmtp_params(sdp: &str) -> &str {
    let line = sdp.lines().find_map(|l| l.strip_prefix("a=fmtp:")).unwrap();
    line.split_once(' ').unwrap().1
}

fn ffmpeg(args: &[&str]) -> Option<Vec<u8>> {
    if !require_tool("ffmpeg", "-version", "REQUIRE_FFMPEG") {
        return None;
    }
    let out = output_bounded(
        Command::new(tool("ffmpeg"))
            .args(["-hide_banner", "-loglevel", "error"])
            .args(args)
            .arg("pipe:1"),
        TOOL_DEADLINE,
    )
    .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(out.stdout)
}

/// One line per packet of `tshark -T fields`, the packets wrapped in UDP to
/// port 5004 by `text2pcap`.
fn tshark(packets: &[Vec<u8>], decode_as: &[&str], fields: &[&str]) -> Option<Vec<String>> {
    if !require_tool("tshark", "-v", "REQUIRE_TSHARK")
        || !require_tool("text2pcap", "-v", "REQUIRE_TSHARK")
    {
        return None;
    }
    let dir = scratch_dir("st2110-tshark");
    let hex = dir.join("packets.txt");
    let pcap = dir.join("packets.pcap");
    let mut text = String::new();
    for p in packets {
        text.push_str("000000");
        for b in p {
            text.push_str(&format!(" {b:02x}"));
        }
        text.push('\n');
    }
    std::fs::write(&hex, text).unwrap();
    let ports = format!("{UDP_PORT},{UDP_PORT}");
    let made = output_bounded(
        Command::new(tool("text2pcap"))
            .args(["-q", "-u", &ports])
            .arg(&hex)
            .arg(&pcap),
        TOOL_DEADLINE,
    )
    .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let mut cmd = Command::new(tool("tshark"));
    cmd.arg("-r").arg(Path::new(&pcap));
    for d in decode_as {
        cmd.args(["-d", d]);
    }
    cmd.args(["-T", "fields", "-E", "separator=;"]);
    for f in fields {
        cmd.args(["-e", f]);
    }
    let out = output_bounded(&mut cmd, TOOL_DEADLINE).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect(),
    )
}

const AUDIO: &str = "rtp/st2110-audio/l24-48k-st-2ch-1ms";
const AUDIO_SDP: &str = "rtp/st2110-audio/l24.sdp";
const AUDIO_FRAMES: usize = 96_000;

fn audio_format(sdp: &str) -> PcmFormat {
    let rtpmap = sdp
        .lines()
        .find_map(|l| l.strip_prefix("a=rtpmap:"))
        .unwrap();
    let (_, encoding) = rtpmap.split_once(' ').unwrap();
    let mut parts = encoding.split('/');
    let encoding = PcmEncoding::from_name(parts.next().unwrap()).unwrap();
    let rate = parts.next().unwrap().parse().unwrap();
    let channels = parts.next().unwrap().parse().unwrap();
    PcmFormat::new(encoding, rate, channels).unwrap()
}

#[test]
fn audio_packets_round_trip_and_are_level_a() {
    let Some((packets, sdp)) = load(AUDIO, AUDIO_SDP) else {
        return;
    };
    let format = audio_format(&sdp);
    assert_eq!(packets.len(), 2062);
    let mut level_a = 0;
    for p in &packets {
        let header = RtpPacket::parse(p).unwrap();
        assert_eq!(header.try_to_bytes().unwrap(), *p);
        let samples = decode_samples(&format, header.payload).unwrap();
        let mut again = Vec::new();
        encode_samples(&format, &samples, &mut again).unwrap();
        assert_eq!(again, header.payload);
        let frames = (samples.len() / usize::from(format.channels())) as u32;
        match st2110_30::packet_time(format.sample_rate(), frames) {
            Some(packet_time) => {
                let shape = StreamShape::new(format.sample_rate(), packet_time, format.channels());
                assert_eq!(shape.sender_levels(), vec![ConformanceLevel::A]);
                assert_eq!(packet_time, st2110_30::STANDARD_PACKET_TIME);
                level_a += 1;
            }
            None => assert_eq!(frames, 16, "the tail of a 1024-sample source frame"),
        }
    }
    assert_eq!(level_a, 1969);
    let out = st2110_30::depacketise(&format, &packets).unwrap();
    assert!(out.damage.is_empty());
    assert_eq!(out.units.len(), 1);
    assert_eq!(out.units[0].samples.len(), AUDIO_FRAMES * 2);
}

/// The fixture's generator, rerun to a raw big-endian 24-bit file: the reader
/// must return those samples exactly.
#[test]
fn audio_samples_equal_what_ffmpeg_encodes() {
    let Some((packets, sdp)) = load(AUDIO, AUDIO_SDP) else {
        return;
    };
    let Some(raw) = ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=1000:sample_rate=48000:duration=2",
        "-ac",
        "2",
        "-c:a",
        "pcm_s24be",
        "-flags",
        "+bitexact",
        "-f",
        "s24be",
    ]) else {
        return;
    };
    let format = audio_format(&sdp);
    let expected = decode_samples(&format, &raw).unwrap();
    assert_eq!(expected.len(), AUDIO_FRAMES * 2);
    let out = st2110_30::depacketise(&format, &packets).unwrap();
    assert_eq!(out.units[0].samples, expected);
    assert!(expected.iter().any(|&s| s < 0) && expected.iter().any(|&s| s > 0));
}

#[test]
fn audio_headers_agree_with_tshark() {
    let Some((packets, _)) = load(AUDIO, AUDIO_SDP) else {
        return;
    };
    let decode = format!("udp.port=={UDP_PORT},rtp");
    let Some(lines) = tshark(
        &packets,
        &[&decode],
        &[
            "rtp.seq",
            "rtp.timestamp",
            "rtp.marker",
            "rtp.p_type",
            "rtp.ssrc",
        ],
    ) else {
        return;
    };
    assert_eq!(lines.len(), packets.len());
    for (line, p) in lines.iter().zip(&packets) {
        let h = RtpPacket::parse(p).unwrap();
        let ours = format!(
            "{};{};{};{};0x{:08x}",
            h.sequence_number.get(),
            h.timestamp,
            if h.marker { "True" } else { "False" },
            h.payload_type,
            h.ssrc.get(),
        );
        assert_eq!(*line, ours);
    }
}

struct Video {
    rel: &'static str,
    pix_fmt: &'static str,
    codec: &'static str,
    filter: Option<&'static str>,
}

const VIDEO: [Video; 4] = [
    Video {
        rel: "rtp/st2110-video/ycbcr422-8-320x180",
        pix_fmt: "uyvy422",
        codec: "rawvideo",
        filter: None,
    },
    Video {
        rel: "rtp/st2110-video/ycbcr422-10-320x180",
        pix_fmt: "yuv422p10",
        codec: "bitpacked",
        filter: None,
    },
    Video {
        rel: "rtp/st2110-video/rgb-8-320x180",
        pix_fmt: "rgb24",
        codec: "rawvideo",
        filter: None,
    },
    Video {
        rel: "rtp/st2110-video/ycbcr422-8-320x180-tff",
        pix_fmt: "uyvy422",
        codec: "rawvideo",
        filter: Some("setfield=tff"),
    },
];
const RFC_4175_420: &str = "rtp/st2110-video/ycbcr420-8-320x180";
const FRAMES: usize = 2;
/// The `pkt_size` the fixtures were made with (1400) less the 12-octet RTP
/// header: ffmpeg's payload budget.
const FFMPEG_MAX_PAYLOAD: usize = 1388;

fn limits() -> DepacketiseLimits {
    DepacketiseLimits::for_profile(broadcast_core::Profile::Server)
}

fn video(rel: &str) -> Option<(Vec<Vec<u8>>, VideoFormat)> {
    let (packets, sdp) = load(rel, &format!("{rel}.sdp"))?;
    let format = VideoFmtp::parse(fmtp_params(&sdp))
        .unwrap()
        .format()
        .unwrap();
    Some((packets, format))
}

#[test]
fn video_packets_round_trip() {
    for v in VIDEO.iter().map(|v| v.rel).chain([RFC_4175_420]) {
        let Some((packets, _)) = video(v) else {
            return;
        };
        for p in &packets {
            let header = RtpPacket::parse(p).unwrap();
            assert_eq!(header.try_to_bytes().unwrap(), *p, "{v}");
            let payload = VideoPayload::parse(header.payload).unwrap();
            assert_eq!(payload.try_to_bytes().unwrap(), header.payload, "{v}");
        }
    }
}

/// ffmpeg's raw frames of the same source: the progressive pictures are the
/// frames, and for top-field-first video field 0 holds the even lines.
fn expected_pictures(v: &Video, format: &VideoFormat) -> Option<Vec<Vec<u8>>> {
    let frames = FRAMES.to_string();
    let mut args = vec![
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=320x180:rate=25",
        "-frames:v",
        &frames,
    ];
    if let Some(filter) = v.filter {
        args.extend(["-vf", filter]);
    }
    args.extend(["-pix_fmt", v.pix_fmt, "-c:v", v.codec, "-f", "rawvideo"]);
    let raw = ffmpeg(&args)?;
    let row = format.row_octets();
    let frame = row * usize::from(format.height());
    assert_eq!(raw.len(), frame * FRAMES);
    Some(
        raw.chunks(frame)
            .flat_map(|f| match format.scan() {
                Scan::Progressive => vec![f.to_vec()],
                _ => [0, 1]
                    .map(|parity| {
                        f.chunks(row)
                            .skip(parity)
                            .step_by(2)
                            .flatten()
                            .copied()
                            .collect()
                    })
                    .to_vec(),
            })
            .collect(),
    )
}

#[test]
fn video_pictures_equal_what_ffmpeg_encodes() {
    for v in &VIDEO {
        let Some((packets, format)) = video(v.rel) else {
            return;
        };
        let out = video_depacketise(&format, &limits(), &packets).unwrap();
        assert!(out.damage.is_empty(), "{}: {:?}", v.rel, out.damage);
        let per_frame = if format.scan() == Scan::Progressive {
            1
        } else {
            2
        };
        assert_eq!(out.units.len(), FRAMES * per_frame, "{}", v.rel);
        let Some(expected) = expected_pictures(v, &format) else {
            continue;
        };
        let got: Vec<&Vec<u8>> = out.units.iter().map(|p| &p.data).collect();
        assert_eq!(got, expected.iter().collect::<Vec<_>>(), "{}", v.rel);
    }
}

fn srd_headers(packet: &[u8]) -> usize {
    let header = RtpPacket::parse(packet).unwrap();
    VideoPayload::parse(header.payload).unwrap().segments.len()
}

/// Our General Packing Mode packetiser, given ffmpeg's payload budget and its
/// Extended Sequence Number, writes ffmpeg's payloads byte for byte for the
/// streams where ffmpeg keeps to three headers a packet (RGB and 10-bit
/// 4:2:2). In its 8-bit 4:2:2 streams ffmpeg packs a fourth header, which
/// RFC 4175 allows and ST 2110-20 §6.2.1 does not.
#[test]
fn video_packetiser_reproduces_ffmpeg() {
    for v in &VIDEO {
        let Some((packets, format)) = video(v.rel) else {
            return;
        };
        let most = packets.iter().map(|p| srd_headers(p)).max().unwrap();
        if most > st2110_20::MAX_SRD_HEADERS {
            assert_eq!(format.depth(), st2110_20::Depth::Bits8, "{}", v.rel);
            assert_eq!(most, st2110_20::MAX_SRD_HEADERS + 1, "{}", v.rel);
            continue;
        }
        let pictures: Vec<Picture> = video_depacketise(&format, &limits(), &packets)
            .unwrap()
            .units;
        let mut wire = packets.iter();
        for picture in &pictures {
            let plans = st2110_20::packetise(
                &format,
                picture.field,
                picture.data.len(),
                Packing::General {
                    max_payload_len: FFMPEG_MAX_PAYLOAD,
                },
            )
            .unwrap();
            for plan in plans {
                let theirs = RtpPacket::parse(wire.next().unwrap()).unwrap();
                let esn = VideoPayload::parse(theirs.payload)
                    .unwrap()
                    .extended_sequence_number;
                let ours = plan
                    .payload(esn, picture.field, &picture.data)
                    .unwrap()
                    .try_to_bytes()
                    .unwrap();
                assert_eq!(ours, theirs.payload, "{}", v.rel);
                assert_eq!(plan.marker, theirs.marker, "{}", v.rel);
            }
        }
        assert!(wire.next().is_none(), "{}", v.rel);
    }
}

/// ffmpeg's RFC 4175 sender numbers 4:2:0 rows one by one (0, 1, 2, ...),
/// where RFC 4175 §4.3 Figure 3 and ST 2110-20 §6.1.5 signal only the first
/// line of each pair: every picture is refused as misplaced, never misread.
#[test]
fn ffmpeg_420_row_numbering_is_reported() {
    let Some((packets, format)) = video(RFC_4175_420) else {
        return;
    };
    let out = video_depacketise(&format, &limits(), &packets).unwrap();
    assert!(out.units.is_empty());
    assert_eq!(out.damage.len(), FRAMES);
    let odd = packets.iter().any(|p| {
        let header = RtpPacket::parse(p).unwrap();
        let payload = VideoPayload::parse(header.payload).unwrap();
        payload.segments.iter().any(|s| s.row_number % 2 == 1)
    });
    assert!(odd);
}

/// Wireshark's ST 2110-20 dissector shows at most three headers (§6.2.1), so a
/// fourth is compared only through the third header's C bit.
#[test]
fn video_headers_agree_with_tshark() {
    for v in VIDEO.iter().map(|v| v.rel).chain([RFC_4175_420]) {
        let Some((packets, _)) = video(v) else {
            return;
        };
        let decode = format!("udp.port=={UDP_PORT},rtp");
        let Some(lines) = tshark(
            &packets,
            &[&decode, "rtp.pt==96,st2110_20"],
            &[
                "st2110_20.ext_seq",
                "st2110_20.srd_length",
                "st2110_20.srd_field_ident",
                "st2110_20.srd_row_num",
                "st2110_20.srd_cont_bit",
                "st2110_20.srd_offset",
            ],
        ) else {
            return;
        };
        assert_eq!(lines.len(), packets.len(), "{v}");
        for (line, p) in lines.iter().zip(&packets) {
            let header = RtpPacket::parse(p).unwrap();
            let payload = VideoPayload::parse(header.payload).unwrap();
            let s = &payload.segments[..payload.segments.len().min(st2110_20::MAX_SRD_HEADERS)];
            let join =
                |f: &dyn Fn(usize) -> String| (0..s.len()).map(f).collect::<Vec<_>>().join(",");
            let ours = [
                payload.extended_sequence_number.to_string(),
                join(&|i| s[i].data.len().to_string()),
                join(&|i| u8::from(s[i].field).to_string()),
                join(&|i| s[i].row_number.to_string()),
                join(&|i| u8::from(i + 1 < payload.segments.len()).to_string()),
                join(&|i| s[i].offset.to_string()),
            ]
            .join(";");
            assert_eq!(*line, ours, "{v}");
        }
    }
}
