//! Real-fixture gates for issue #5078: idle DVB-subtitle PIDs do not hold
//! `DemuxEvent::TracksResolved` back, and `DemuxEvent::ProgramDeclared` lists
//! the PMT's declared components before any track event.
//!
//! Fixture: `fixtures/ts/france2.ts`, whose PMT lists PID 0x8E with a DVB
//! subtitling descriptor (`fra`, subtitling_type 0x14) and whose 0x8E carries
//! only `padding_stream` PES (#5037 drops them). On main the first
//! `TracksResolved` fires at 4,187,136 B (~13 s of the capture): the 4 MiB
//! step-over budget with 0x8E still idle.

use broadcast_core::Parse;
use broadcast_core::Profile;
use dvb_si::descriptors::any::{AnyDescriptor, parse_loop};
use dvb_si::descriptors::subtitling::SubtitlingType;
use dvb_si::tables::pmt::StreamType;
use mpeg_ts::pid::Pid;
use transmux::ir::DeclaredComponent;
use transmux::ts_demux::{DemuxEvent, StreamingTsDemux, TsDemuxLimits};

const TS_PACKET_LEN: usize = 188;
const CHUNK_PACKETS: usize = 64;
const SUBTITLE_PID: u16 = 0x8E;
const VIDEO_PID: u16 = 0x78;
const AUDIO_PIDS: [u16; 3] = [0x82, 0x83, 0x84];
const RESOLVED_LIMIT_BYTES: usize = 1024 * 1024;

fn demux_server() -> StreamingTsDemux {
    StreamingTsDemux::new(TsDemuxLimits::for_profile(Profile::Server))
}

fn subtitle_component(components: &[DeclaredComponent]) -> &DeclaredComponent {
    components
        .iter()
        .find(|c| c.elementary_pid().value() == SUBTITLE_PID)
        .expect("the PMT lists PID 0x8E")
}

/// The PMT's subtitling entry for `pid`, parsed from the raw PMT sections the
/// demuxer treated as authoritative (found by walking the stream's packets),
/// so the expectation does not come from the code under test.
fn wire_subtitling_entry(data: &[u8], pid: u16) -> (String, u8) {
    let mut reasm = mpeg_ts::ts::SectionReassembler::default();
    for chunk in data.chunks_exact(TS_PACKET_LEN) {
        let Ok(pkt) = mpeg_ts::ts::TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pid.value() != 0x6E {
            continue;
        }
        let Some(payload) = pkt.payload else {
            continue;
        };
        reasm.feed(payload, pkt.header.pusi);
        while let Some(section) = reasm.pop_section() {
            if !mpeg_ts::section::crc_ok(&section) {
                continue;
            }
            let Ok(pmt) = dvb_si::tables::pmt::PmtSection::parse(&section) else {
                continue;
            };
            for stream in &pmt.streams {
                if stream.elementary_pid.value() != pid {
                    continue;
                }
                for d in parse_loop(stream.es_info.raw()).flatten() {
                    if let AnyDescriptor::Subtitling(s) = d
                        && let Some(e) = s.entries.first()
                    {
                        return (
                            e.language_code.as_str().to_string(),
                            e.subtitling_type.to_u8(),
                        );
                    }
                }
            }
        }
    }
    panic!("no subtitling entry for PID {pid:#x} on the wire");
}

#[test]
fn idle_subtitle_pid_does_not_delay_tracks_resolved_on_france2() {
    let data = test_fixtures::read("ts/france2.ts");
    let (wire_lang, wire_type) = wire_subtitling_entry(&data, SUBTITLE_PID);
    let mut demux = demux_server();

    let mut resolved_offset: Option<usize> = None;
    let mut added_before_resolved: Vec<Option<u16>> = Vec::new();
    let mut program_declared_at: Option<usize> = None;
    let mut first_track_added_at: Option<usize> = None;
    let mut declared: Option<Vec<DeclaredComponent>> = None;
    let mut declared_subtitle_at: Option<usize> = None;
    let mut event_index = 0usize;
    let mut fed_to = 0usize;

    for chunk in data.chunks(CHUNK_PACKETS * TS_PACKET_LEN) {
        fed_to += chunk.len();
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            match &ev {
                DemuxEvent::TracksResolved { .. } if resolved_offset.is_none() => {
                    resolved_offset = Some(fed_to);
                }
                DemuxEvent::TrackAdded(spec) => {
                    if first_track_added_at.is_none() {
                        first_track_added_at = Some(event_index);
                    }
                    if resolved_offset.is_none() {
                        added_before_resolved.push(spec.source_pid.map(Pid::value));
                    }
                }
                DemuxEvent::ProgramDeclared {
                    program_number,
                    components,
                    ..
                } => {
                    assert_ne!(program_number.value(), 0);
                    if program_declared_at.is_none() {
                        program_declared_at = Some(event_index);
                        declared = Some(components.clone());
                        let sub = subtitle_component(components);
                        let entries = sub.subtitling();
                        assert_eq!(entries.len(), 1, "one subtitling entry on 0x8E");
                        assert_eq!(entries[0].language_code.as_str(), wire_lang);
                        assert_eq!(
                            entries[0].subtitling_type,
                            SubtitlingType::from_u8(wire_type)
                        );
                        assert_eq!(entries[0].composition_page_id, 1);
                        assert_eq!(entries[0].ancillary_page_id, 1);
                        declared_subtitle_at = Some(event_index);
                    }
                }
                _ => {}
            }
            event_index += 1;
        }
    }
    demux.finish().expect("valid timing");

    let resolved_offset = resolved_offset.expect("TracksResolved fires");
    assert!(
        resolved_offset < RESOLVED_LIMIT_BYTES,
        "first TracksResolved at {resolved_offset} B, expected below {RESOLVED_LIMIT_BYTES}"
    );

    let program_declared_at = program_declared_at.expect("ProgramDeclared fires");
    let first_track_added_at = first_track_added_at.expect("a TrackAdded fires");
    assert!(
        program_declared_at < first_track_added_at,
        "ProgramDeclared ({program_declared_at}) before first TrackAdded ({first_track_added_at})"
    );
    assert!(
        declared_subtitle_at.expect("subtitle listed") < first_track_added_at,
        "idle subtitle PID appears in ProgramDeclared before any TrackAdded"
    );

    let declared = declared.expect("components recorded");
    let video = declared
        .iter()
        .find(|c| c.elementary_pid().value() == VIDEO_PID)
        .expect("video listed");
    assert_eq!(video.stream_type(), StreamType::H264);
    let audio = declared
        .iter()
        .find(|c| c.elementary_pid().value() == 0x82)
        .expect("audio listed");
    assert_eq!(
        audio.languages().first().map(|l| l.language.as_str()),
        Some("fre")
    );

    assert!(
        added_before_resolved.contains(&Some(VIDEO_PID)),
        "video announced before the first TracksResolved: {added_before_resolved:?}"
    );
    for pid in AUDIO_PIDS {
        assert!(
            added_before_resolved.contains(&Some(pid)),
            "audio PID {pid:#x} announced before the first TracksResolved: {added_before_resolved:?}"
        );
    }
    assert!(
        !added_before_resolved.contains(&Some(SUBTITLE_PID)),
        "idle subtitle PID 0x8E is not announced before the first TracksResolved"
    );
}

#[test]
fn program_declared_fires_once_per_applied_pmt_version_not_on_identical_resend() {
    let data = test_fixtures::read("ts/france2.ts");
    let mut demux = demux_server();
    let mut declared = 0usize;
    for chunk in data.chunks(CHUNK_PACKETS * TS_PACKET_LEN) {
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            if matches!(ev, DemuxEvent::ProgramDeclared { .. }) {
                declared += 1;
            }
        }
    }
    demux.finish().expect("valid timing");
    while let Some(ev) = demux.poll_event() {
        if matches!(ev, DemuxEvent::ProgramDeclared { .. }) {
            declared += 1;
        }
    }
    assert_eq!(
        declared, 1,
        "one applied PMT version, many carousel repeats"
    );
}

/// The capture's PAT and PES of every non-subtitle PID over `packets` packets
/// of `data`: the subtitle PID's packets are dropped so the head carries no
/// subtitle PES at all, whatever the capture later does.
fn without_pid(data: &[u8], skip: u16, max_packets: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in data.chunks_exact(TS_PACKET_LEN).take(max_packets) {
        let Ok(pkt) = mpeg_ts::ts::TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pid.value() == skip {
            continue;
        }
        out.extend_from_slice(chunk);
    }
    out
}

/// Every real (`private_stream_1`, bounded) subtitle PES on `pid` of `data`
/// as its raw TS packets (the PUSI packet and its continuations, up to the
/// next PUSI on `pid`).
fn subtitle_pes_list(data: &[u8], pid: u16) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut cur: Option<Vec<u8>> = None;
    for chunk in data.chunks_exact(TS_PACKET_LEN) {
        let Ok(pkt) = mpeg_ts::ts::TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pid.value() != pid {
            continue;
        }
        if pkt.header.pusi {
            if let Some(c) = cur.take() {
                out.push(c);
            }
            let Some(pl) = pkt.payload else { continue };
            if pl.len() >= 6 && pl[3] == 0xBD && !(pl[4] == 0 && pl[5] == 0) {
                cur = Some(chunk.to_vec());
            }
        } else if let Some(c) = cur.as_mut() {
            c.extend_from_slice(chunk);
        }
    }
    if let Some(c) = cur {
        out.push(c);
    }
    out
}

#[test]
fn late_subtitle_pes_is_promoted_after_tracks_resolved_and_rearms_it() {
    let data = test_fixtures::read("ts/france2.ts");
    // The head as it would be before the DVB subtitle PID 0x8C has sent a
    // single packet: every 0x8C packet of the capture dropped.
    let head = without_pid(&data, 0x8C, 16000);
    // One real subtitle PES off the wire: the capture's first
    // `private_stream_1` PES on 0x8C.
    let pes = subtitle_pes_list(&data, 0x8C);
    assert!(!pes.is_empty(), "france2.ts carries a subtitle PES on 0x8C");
    let tail = &pes[0];

    let mut demux = demux_server();
    demux.feed(&head).expect("valid timing");
    let mut resolved_head = 0usize;
    let mut added_head = Vec::new();
    while let Some(ev) = demux.poll_event() {
        match ev {
            DemuxEvent::TracksResolved { .. } => resolved_head += 1,
            DemuxEvent::TrackAdded(spec) => added_head.push(spec.source_pid.map(Pid::value)),
            _ => {}
        }
    }
    assert_eq!(
        added_head,
        vec![Some(0x78), Some(0x82), Some(0x83), Some(0x84)],
        "head: video and audio resolve, the subtitle PIDs do not"
    );
    assert!(
        resolved_head >= 1,
        "head: TracksResolved fires while 0x8C has sent nothing"
    );

    demux.feed(tail).expect("valid timing");
    demux.finish().expect("valid timing");

    let mut subtitle_track = None;
    let mut subtitle_samples = 0usize;
    let mut resolved_tail = 0usize;
    while let Some(ev) = demux.poll_event() {
        match ev {
            DemuxEvent::TrackAdded(spec) if spec.source_pid.map(Pid::value) == Some(0x8C) => {
                subtitle_track = Some(spec.track_id.value());
                assert_eq!(spec.subtitling_entries().len(), 1);
            }
            DemuxEvent::TracksResolved { .. } => resolved_tail += 1,
            DemuxEvent::Sample { track_id, .. } if Some(track_id.value()) == subtitle_track => {
                subtitle_samples += 1;
            }
            _ => {}
        }
    }
    assert!(
        subtitle_track.is_some(),
        "subtitle PID 0x8C announced with a later TrackAdded"
    );
    assert!(subtitle_samples > 0, "subtitle samples delivered");
    assert!(
        resolved_tail >= 1,
        "TracksResolved re-armed for the late subtitle track"
    );
}
