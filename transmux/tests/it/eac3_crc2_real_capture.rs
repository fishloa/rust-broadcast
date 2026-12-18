//! The AC-3 `crc2` check on a real capture (ETSI TS 102 366 §4.4.5.2 / §6.10.1;
//! #1255).
//!
//! PID 0x82 of the `m6-*` DVB captures (`stream_type 0x06` + Enhanced AC-3
//! descriptor) carries E-AC-3 (`bsid` 16) whose payload is full of `0B 77`
//! pairs. At four of them the next five bytes read as a valid AC-3 `bsi()`
//! header (`bsid` 4 / 7 / 8 / 0), which E-AC-3 splitting accepts as an AC-3
//! syncframe standing in for independent substream 0 (Annex J.1.5.2.2). Only
//! the AC-3 CRC tells those false headers from real frames; without it the
//! garbage "frame" swallows the real E-AC-3 frame that follows (track 1 had 7
//! samples instead of 8).
//!
//! Revert-verified: with the `crc2` check in `Ec3SyncframeInfo::
//! from_ac3_independent` disabled, both tests fail (the false headers parse
//! and the demuxed track loses its eighth frame).
//!
//! `the_real_eac3_frame_after_a_false_header_is_recovered` was re-pinned when
//! `PesAssembler` began closing a bounded PES at its stated
//! `PES_packet_length` (#5048): the reassembled E-AC-3 units are no longer
//! the raw payload concatenation `payload_of` splices across lost packets, so
//! the frame after the false header is now looked up in the *reassembled*
//! track (the first frame starting at or after the false header's position
//! within the delivered samples).
use broadcast_bitstream::ac3_syncframe::{Ac3SyncframeInfo, Ec3SyncframeInfo};
use broadcast_core::error::InvalidValue;
use transmux::pipeline::CodecConfig;

const CAPTURES: [&str; 3] = ["m6-single.ts", "m6-discontinuity.ts", "m6-duplicate.ts"];
const PID: u16 = 0x82;
/// Offsets (in the PID's reassembled payload) of the AC-3-header-shaped false
/// syncs, identical in all three captures (they share the track's payload).
const FALSE_HEADER_OFFSETS: [usize; 4] = [9165, 16764, 30064, 69270];

fn capture(name: &str) -> Vec<u8> {
    let path = test_fixtures::path(&format!("ts/{}", name));
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// The PID's PES payload bytes, concatenated.
fn payload_of(ts: &[u8], pid: u16) -> Vec<u8> {
    let mut out = Vec::new();
    let mut in_pes = false;
    for p in ts.chunks_exact(188) {
        if p[0] != 0x47 || (u16::from(p[1] & 0x1F) << 8 | u16::from(p[2])) != pid {
            continue;
        }
        let afc = (p[3] >> 4) & 3;
        let mut off = 4;
        if afc & 2 != 0 {
            off += 1 + usize::from(p[4]);
        }
        if afc & 1 == 0 || off >= 188 {
            continue;
        }
        let mut pl = &p[off..];
        if p[1] & 0x40 != 0 {
            in_pes = true;
            pl = &pl[9 + usize::from(pl[8])..];
        }
        if in_pes {
            out.extend_from_slice(pl);
        }
    }
    out
}

#[test]
fn false_ac3_headers_in_the_real_payload_are_rejected_by_crc2() {
    for name in CAPTURES {
        let es = payload_of(&capture(name), PID);
        let mut crc_rejected = Vec::new();
        for off in 0..es.len() - 1 {
            if es[off..off + 2] != [0x0B, 0x77] {
                continue;
            }
            let ac3 = Ac3SyncframeInfo::from_es(&es[off..]);
            let ec3 = Ec3SyncframeInfo::from_es(&es[off..]);
            // Header-shaped as AC-3 (bsid <= 8) yet not an E-AC-3 frame: the
            // reason must be the CRC, not a reserved code.
            if ac3.is_ok_and(|a| a.bsid() <= 8) {
                match ec3 {
                    Err(broadcast_bitstream::Error::InvalidValue(InvalidValue {
                        field: "AC-3 crc2",
                        ..
                    })) => crc_rejected.push(off),
                    Err(_) => {}
                    Ok(e) => panic!("{name}: false AC-3 header @{off} accepted: {e:?}"),
                }
            }
        }
        assert_eq!(
            crc_rejected, FALSE_HEADER_OFFSETS,
            "{name}: AC-3-shaped false syncs rejected by crc2"
        );
    }
}

/// The first E-AC-3 syncframe starting after `after` in a payload, by an
/// independent walk: a sync word whose header parses as E-AC-3 with a valid
/// `crc2` is a frame and the walk jumps its `frmsiz`; anything else (a false
/// header) is stepped over a byte.
fn first_frame_after(es: &[u8], after: usize) -> Option<Vec<u8>> {
    let mut off = 0;
    while off + 1 < es.len() {
        if es[off..off + 2] == [0x0B, 0x77]
            && let Ok(info) = Ec3SyncframeInfo::from_es(&es[off..])
        {
            let len = (usize::from(info.frmsiz()) + 1) * 2;
            if off > after {
                return es.get(off..off + len).map(<[u8]>::to_vec);
            }
            off += len;
            continue;
        }
        off += 1;
    }
    None
}

/// The capture loses packets, so only the stretch before its first lost
/// packet holds a false header followed by an intact frame: the first false
/// header's offset. The other three lie inside lost stretches, where the
/// frame after them is not carried whole.
#[test]
fn the_real_eac3_frame_after_a_false_header_is_recovered() {
    for name in CAPTURES {
        let ts = capture(name);
        let media = test_harness::collect::media_from_ts_delivering(&ts).expect("demux");
        let track = media
            .tracks
            .iter()
            .find(|t| {
                t.spec.source_pid.is_some_and(|p| p.value() == PID)
                    && matches!(t.spec.config, CodecConfig::Eac3 { .. })
            })
            .unwrap_or_else(|| panic!("{name}: E-AC-3 track on PID {PID:#x}"));
        let first_false = FALSE_HEADER_OFFSETS[0];
        // The reassembled payload bytes the track exposes, concatenated, with
        // the offset of each sample within it. The delivered units still match
        // the raw concatenation up to the first lost stretch, so the false
        // header at `first_false` falls inside one delivered sample.
        let mut es = Vec::new();
        for s in &track.samples {
            es.extend_from_slice(&s.data);
        }
        let real = first_frame_after(&es, first_false)
            .unwrap_or_else(|| panic!("{name}: a frame after the false header"));
        assert!(
            track.samples.iter().any(|s| s.data[..] == real[..]),
            "{name}: the real frame after the false header at {first_false} was swallowed"
        );
    }
}
