//! A transport stream as a sender puts it on the wire: its packets, and when
//! each datagram leaves.

const TS_PACKET: usize = 188;
const DATAGRAM: usize = 7 * TS_PACKET;
const PES_CLOCK: f64 = 90_000.0;

fn pid(packet: &[u8]) -> u16 {
    u16::from(packet[1] & 0x1F) << 8 | u16::from(packet[2])
}

fn pcr_secs(packet: &[u8]) -> Option<f64> {
    let has = packet[3] & 0x20 != 0 && packet[4] > 0 && packet[5] & 0x10 != 0;
    has.then(|| {
        let base = u64::from(packet[6]) << 25
            | u64::from(packet[7]) << 17
            | u64::from(packet[8]) << 9
            | u64::from(packet[9]) << 1
            | u64::from(packet[10] >> 7);
        base as f64 / PES_CLOCK
    })
}

/// The stream id and presentation time of the PES packet that starts in
/// `packet`.
fn pes_start(packet: &[u8]) -> Option<(u8, f64)> {
    if packet[1] & 0x40 == 0 {
        return None;
    }
    let at = 4 + if packet[3] & 0x20 != 0 {
        usize::from(packet[4]) + 1
    } else {
        0
    };
    let pes = packet.get(at..at + 14)?;
    if pes[..3] != [0, 0, 1] || pes[7] & 0x80 == 0 {
        return None;
    }
    let b = &pes[9..14];
    let pts = u64::from(b[0] >> 1 & 7) << 30
        | u64::from(b[1]) << 22
        | u64::from(b[2] >> 1) << 15
        | u64::from(b[3]) << 7
        | u64::from(b[4] >> 1);
    Some((pes[3], pts as f64 / PES_CLOCK))
}

fn is_video(stream_id: u8) -> bool {
    stream_id & 0xF0 == 0xE0
}

/// `ts` without the audio and video packets that `lost` names, by whether
/// they are of its video and by the time of its clock, counted from its first
/// clock reference.
pub fn without(ts: &[u8], lost: impl Fn(bool, f64) -> bool) -> Vec<u8> {
    let mut kinds = std::collections::BTreeMap::new();
    let starts = ts
        .chunks_exact(TS_PACKET)
        .filter_map(|p| Some((pid(p), pes_start(p)?.0)));
    for (pid, stream_id) in starts {
        kinds.entry(pid).or_insert(is_video(stream_id));
    }
    let mut first = None;
    let mut now = 0.0;
    let mut out = Vec::with_capacity(ts.len());
    for packet in ts.chunks_exact(TS_PACKET) {
        if let Some(pcr) = pcr_secs(packet) {
            now = pcr - *first.get_or_insert(pcr);
        }
        if kinds
            .get(&pid(packet))
            .is_none_or(|video| !lost(*video, now))
        {
            out.extend_from_slice(packet);
        }
    }
    out
}

/// When each datagram of `ts` leaves a sender that paces it by the stream's
/// clock references and, where those are missing, by its PES times.
pub fn sent_at(ts: &[u8]) -> Vec<(f64, &[u8])> {
    let mut clock: Option<f64> = None;
    let mut first = None;
    let mut ahead = std::collections::BTreeMap::new();
    let mut out = Vec::new();
    for datagram in ts.chunks(DATAGRAM) {
        for packet in datagram.chunks_exact(TS_PACKET) {
            if let Some(pcr) = pcr_secs(packet) {
                clock = Some(clock.map_or(pcr, |c: f64| c.max(pcr)));
                first.get_or_insert(pcr);
            }
            if let (Some((_, pts)), Some(c)) = (pes_start(packet), clock) {
                let lead = *ahead.entry(pid(packet)).or_insert(pts - c);
                clock = Some(c.max(pts - lead));
            }
        }
        let at = clock.zip(first).map_or(0.0, |(c, f)| c - f);
        out.push((at, datagram));
    }
    out
}
