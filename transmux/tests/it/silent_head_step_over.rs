//! A non-video PID that declares itself in the PMT but never sends a packet
//! must not hold the programme behind it for the whole live capture: the
//! step-over is bounded by input, never by the per-unit memory ceiling
//! (`TsDemuxLimits::max_probe_backlog_bytes`, sized for one 4K access unit).

use broadcast_core::Profile;
use transmux::ir::{CodecConfig, DemuxEvent};
use transmux::ts_demux::{StreamingTsDemux, TsDemuxLimits};

const PMT: u16 = 0x100;
const SILENT: u16 = 0x1C8F;
const DATA: u16 = 0x1C90;
const FILLER: u16 = 0x1A00;

fn crc32(b: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &x in b {
        c ^= u32::from(x) << 24;
        for _ in 0..8 {
            c = if c & 0x8000_0000 != 0 {
                (c << 1) ^ 0x04C1_1DB7
            } else {
                c << 1
            };
        }
    }
    c
}

fn section(table_id: u8, ext: u16, body: &[u8]) -> Vec<u8> {
    let len = body.len() + 5 + 4;
    let mut s = vec![
        table_id,
        0xB0 | (len >> 8) as u8,
        len as u8,
        (ext >> 8) as u8,
        ext as u8,
        0xC1,
        0,
        0,
    ];
    s.extend_from_slice(body);
    s.extend_from_slice(&crc32(&s).to_be_bytes());
    s
}

fn packet(cc: &mut [u8; 0x2000], pid: u16, payload: &[u8], pusi: bool) -> Vec<u8> {
    let c = &mut cc[pid as usize];
    let mut p = vec![
        0x47,
        if pusi { 0x40 } else { 0 } | (pid >> 8) as u8,
        pid as u8,
        0x10 | *c,
    ];
    *c = (*c + 1) & 15;
    if pusi {
        p.push(0);
    }
    p.extend_from_slice(payload);
    p.resize(188, 0xFF);
    p
}

/// A PMT whose first entry is a stream_type 0x0B PID that never carries a
/// packet (`silent_first`), then a DSM-CC carousel (stream_type 0x0C) with
/// one valid section every 501 packets: 100 600 packets in all.
fn stream(silent_first: bool) -> Vec<u8> {
    let mut cc = [0u8; 0x2000];
    let pat = section(0x00, 1, &[0, 1, 0xE0 | (PMT >> 8) as u8, PMT as u8]);
    let silent = [0x0B, 0xE0 | (SILENT >> 8) as u8, SILENT as u8, 0xF0, 0];
    let data = [0x0C, 0xE0 | (DATA >> 8) as u8, DATA as u8, 0xF0, 0];
    let mut es = Vec::new();
    if silent_first {
        es.extend_from_slice(&silent);
    }
    es.extend_from_slice(&data);
    let mut body = vec![0xE0 | (DATA >> 8) as u8, DATA as u8, 0xF0, 0];
    body.extend_from_slice(&es);
    let pmt = section(0x02, 1, &body);
    let mut out = Vec::new();
    for i in 0..200u16 {
        out.extend(packet(&mut cc, 0, &pat, true));
        out.extend(packet(&mut cc, PMT, &pmt, true));
        out.extend(packet(&mut cc, DATA, &section(0x3D, i, &[0u8; 40]), true));
        for _ in 0..500 {
            out.extend(packet(&mut cc, FILLER, &[], false));
        }
    }
    out
}

fn data_track_announced_at(bytes: &[u8], limits: TsDemuxLimits) -> Option<usize> {
    let mut d = StreamingTsDemux::new(limits);
    for (i, p) in bytes.chunks(188).enumerate() {
        d.feed(p).unwrap();
        while let Some(ev) = d.poll_event() {
            if let DemuxEvent::TrackAdded(t) = ev
                && matches!(t.config, CodecConfig::Data { .. })
            {
                return Some(i);
            }
        }
    }
    None
}

#[test]
fn control_without_a_silent_head_announces_at_once() {
    let at = data_track_announced_at(&stream(false), TsDemuxLimits::for_profile(Profile::Device));
    assert!(at.is_some_and(|i| i < 1000), "announced at {at:?}");
}

#[test]
fn old_4_mib_backlog_steps_over_the_silent_head() {
    let limits = TsDemuxLimits::for_profile(Profile::Device).with_max_probe_backlog_bytes(4 << 20);
    assert!(data_track_announced_at(&stream(true), limits).is_some());
}

#[test]
fn device_preset_steps_over_the_silent_head_while_live() {
    let at = data_track_announced_at(&stream(true), TsDemuxLimits::for_profile(Profile::Device));
    assert!(
        at.is_some_and(|i| i < 25_000),
        "data track held behind a PID that never sends, announced at {at:?} of 100 600 packets"
    );
}
