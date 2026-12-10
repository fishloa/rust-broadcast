//! Merge two redundant ST 2022-7 paths into one RTP stream.
//!
//! Path A loses one datagram and path B arrives 4 ms late; the merger fills
//! A's hole from B, uses A's copy of everything else, and reports the one
//! datagram both paths lost.

use broadcast_core::profile::Profile;
use broadcast_core::stage::{Instant, Stage};
use st2022::seamless::{
    MergeBounds, MergeOutput, PathId, ReceiverClass, SeamlessMerger, StreamClass,
};

const PACKETS: u16 = 20;
const WINDOW_PACKETS: usize = 64;
const LOST_ON_A: u16 = 5;
const LOST_ON_BOTH: u16 = 12;
const PATH_B_DELAY_US: u64 = 4_000;
const PACKET_TIME_US: u64 = 1_000;
const TICKS_PER_PACKET: u32 = 48;
const SSRC: u32 = 0x1234_5678;
const PAYLOAD_TYPE: u8 = 97;
const RTP_VERSION_2: u8 = 0x80;

fn datagram(seq: u16) -> Vec<u8> {
    let mut d = vec![RTP_VERSION_2, PAYLOAD_TYPE];
    d.extend_from_slice(&seq.to_be_bytes());
    d.extend_from_slice(&(u32::from(seq) * TICKS_PER_PACKET).to_be_bytes());
    d.extend_from_slice(&SSRC.to_be_bytes());
    d.extend_from_slice(b"payload");
    d
}

fn main() {
    let bounds = MergeBounds::for_profile(Profile::Device, ReceiverClass::A, StreamClass::Sbr)
        .with_max_held(WINDOW_PACKETS);
    let mut merger = SeamlessMerger::new(2, bounds).expect("two paths and a window");

    let mut arrivals = Vec::new();
    for seq in 0..PACKETS {
        let sent = u64::from(seq) * PACKET_TIME_US;
        if seq != LOST_ON_A && seq != LOST_ON_BOTH {
            arrivals.push((sent, 0, datagram(seq)));
        }
        if seq != LOST_ON_BOTH {
            arrivals.push((sent + PATH_B_DELAY_US, 1, datagram(seq)));
        }
    }
    arrivals.sort_by_key(|(t, _, _)| *t);

    let report = |merger: &mut SeamlessMerger<Vec<u8>>| {
        while let Some(output) = merger.poll() {
            match output {
                MergeOutput::Packet(p) => {
                    println!("seq {:>2} from path {}", p.seq().get(), p.path().get());
                }
                MergeOutput::Lost(loss) => {
                    println!("lost {} from seq {}", loss.count(), loss.first().get());
                }
                MergeOutput::Damage(damage) => println!("{}", damage.kind()),
                _ => {}
            }
        }
    };
    for (t, path, d) in arrivals {
        let now = Instant::from_micros(t);
        while let Some(due) = merger.next_deadline().filter(|due| *due <= now) {
            merger.on_deadline(due).expect("deadline");
            report(&mut merger);
        }
        merger
            .feed((PathId::new(path), d), now)
            .expect("known path");
        report(&mut merger);
    }
    merger.finish().expect("finish");
    report(&mut merger);
}
