use transmux::ir::DemuxEvent;
use transmux::ts_demux::StreamingTsDemux;

fn load() -> Vec<u8> {
    std::fs::read(test_fixtures::path("ts/h264-aac.ts")).unwrap()
}

fn first_video_pusi_index(bytes: &[u8]) -> usize {
    for (i, pkt) in bytes.chunks(188).enumerate() {
        if pkt.len() < 188 {
            break;
        }
        let pid = u16::from_be_bytes([pkt[1] & 0x1f, pkt[2]]) as usize;
        let pusi = pkt[1] & 0x40 != 0;
        if pusi && (256..=511).contains(&pid) {
            return i;
        }
    }
    panic!("no video pusi");
}

fn corrupt_first_au_slice(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let fi = first_video_pusi_index(bytes);
    // corrupt the next packet on the same PID (slice data) -> continuity gap
    let pid = u16::from_be_bytes([bytes[fi * 188 + 1] & 0x1f, bytes[fi * 188 + 2]]);
    for (i, pkt) in bytes.chunks(188).enumerate().skip(fi + 1) {
        if pkt.len() < 188 {
            break;
        }
        let p = u16::from_be_bytes([pkt[1] & 0x1f, pkt[2]]);
        if p == pid {
            let off = i * 188;
            let cc = out[off + 3] & 0x0f;
            out[off + 3] = (out[off + 3] & 0xf0) | ((cc + 2) & 0x0f);
            break;
        }
    }
    out
}

fn corrupt_sps_in_first_au(bytes: &[u8]) -> Vec<u8> {
    let mut out = corrupt_first_au_slice(bytes);
    // corrupt an SPS NAL in the first video PUSI packet payload
    let fi = first_video_pusi_index(bytes);
    let base = fi * 188;
    // find annexb sps start code in packet payload (bytes 4..188) but PES header present;
    // search whole packet
    let mut idx = None;
    for i in base..base + 184 {
        if i + 4 < out.len()
            && out[i] == 0x00
            && out[i + 1] == 0x00
            && (out[i + 2] == 0x01 || (out[i + 2] == 0x00 && out[i + 3] == 0x01))
        {
            // determine nal type
            let nal_off = if out[i + 2] == 0x01 { i + 3 } else { i + 4 };
            if nal_off < out.len() && (out[nal_off] & 0x1f) == 7 {
                idx = Some(nal_off);
                break;
            }
        }
    }
    if let Some(n) = idx {
        // flip a byte a few positions into the SPS payload to break validation
        if n + 5 < out.len() {
            out[n + 5] ^= 0xff;
        }
    }
    out
}

fn first_track_added_packet(bytes: &[u8]) -> Option<usize> {
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut first = None;
    for (i, chunk) in bytes.chunks(188).enumerate() {
        demux.feed(chunk).expect("valid timing");
        while let Some(e) = demux.poll_event() {
            if matches!(e, DemuxEvent::TrackAdded(_)) && first.is_none() {
                first = Some(i);
            }
        }
    }
    demux.finish().expect("valid timing");
    while let Some(e) = demux.poll_event() {
        if matches!(e, DemuxEvent::TrackAdded(_)) && first.is_none() {
            first = Some(usize::MAX);
        }
    }
    first
}

fn count_invalid_param_sets(bytes: &[u8]) -> usize {
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut n = 0usize;
    for chunk in bytes.chunks(188) {
        demux.feed(chunk).expect("valid timing");
        while let Some(e) = demux.poll_event() {
            if let DemuxEvent::InputDegraded { kind, .. } = e
                && format!("{:?}", kind).contains("InvalidParameterSet")
            {
                n += 1;
            }
        }
    }
    demux.finish().expect("valid timing");
    while let Some(e) = demux.poll_event() {
        if let DemuxEvent::InputDegraded { kind, .. } = e
            && format!("{:?}", kind).contains("InvalidParameterSet")
        {
            n += 1;
        }
    }
    n
}

/// A continuity gap inside the first access unit (a jumped continuation
/// counter) discards that unit inside `PesAssembler` (ISO/IEC 13818-1
/// §2.4.3.3), but its bytes still reach `harvest_damaged_au` through
/// `OnGap::HandOut`'s `pop_lost`: its valid parameter sets initialise the
/// track at the first packet after the PES start (packet 4), as they did
/// before the assembler owned the gap discard.
#[test]
fn g1_positive_damaged_first_au_yields_init() {
    let clean = load();
    let damaged = corrupt_first_au_slice(&clean);
    let clean_first = first_track_added_packet(&clean).unwrap();
    let damaged_first = first_track_added_packet(&damaged).unwrap();
    println!(
        "CLEAN first init: {} DAMAGED first init: {}",
        clean_first, damaged_first
    );
    assert!(damaged_first < clean_first, "damaged should init earlier");
    assert!(damaged_first <= 5, "expected init from first AU");
}

/// The corrupted SPS sits in the same first access unit; the continuity gap
/// discards the unit, but the bytes up to the gap reach `harvest_damaged_au`
/// (the hand-out of the lost unit), where the corrupted SPS fails validation
/// and is counted.
#[test]
fn g1_negative_invalid_sps_ignored_and_counted() {
    let clean = load();
    let damaged = corrupt_sps_in_first_au(&clean);
    let invalid = count_invalid_param_sets(&damaged);
    let first = first_track_added_packet(&damaged);
    println!("invalid param sets: {} first init: {:?}", invalid, first);
    assert!(invalid > 0, "invalid SPS must be counted");
    assert!(
        first.is_some(),
        "the track is still announced from the valid sets"
    );
}

#[test]
fn g1_audio_only_stray_damaged_video_yields_no_video_track() {
    let Some(private) = test_fixtures::private_root() else {
        eprintln!("skipping: no private fixtures");
        return;
    };
    let path = private.join("fixtures/ts/france-tnt-uhf32-si-audio.ts");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: fixture missing");
        return;
    };
    let media = test_harness::collect::media_from_ts(&bytes).unwrap();
    // 26 -> 28: a unit held from before the PMT now follows the live rule, so
    // a damaged video unit there promotes its PID from its own parameter sets
    // as a live one does (PIDs 620 and 720, beside the AVC track on 120). Each
    // such unit is a whole bounded PES (closed at its stated length, not
    // spliced across a continuity gap) since #5048.
    //
    // 28 -> 20: this excerpt keeps every packet of the audio PIDs and drops
    // the video PES payload, so the eight data PIDs (0x8C/0x8D/0x8E ...) here
    // carry only `padding_stream` PES, which are dropped at demux and announce
    // no track (issue #5037); the video and E-AC-3 tracks are unchanged (the
    // strays on 620 and 720 are still announced).
    assert_eq!(media.tracks.len(), 20, "phantom video track added");
}
