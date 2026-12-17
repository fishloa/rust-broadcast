//! Real-capture gate for the PCR pacer: every PCR of a committed TS file is
//! released at the anchor plus its exact PCR elapsed time.

use core::time::Duration;

use broadcast_common::clock33::{Clock27, pcr_forward_distance};
use broadcast_core::stage::Instant;
use buffering_runtime::pacer::{PacerConfig, PacerEvent, PcrPacer};
use mpeg_ts::ts::TsPacket;

#[test]
fn every_pcr_of_a_real_capture_is_released_on_the_original_anchor() {
    let path = test_fixtures::path("ts/aac-5-1-640k.ts");
    let bytes = std::fs::read(path).expect("committed TS capture");
    assert_eq!(bytes.len() % 188, 0);
    let config = PacerConfig::for_profile(broadcast_core::Profile::Server)
        .with_max_anchor_offset(Duration::from_secs(4))
        .unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let anchor = Instant::from_millis(42_000);
    let mut first = None;
    let mut last = None;
    let mut pcrs = 0;
    let mut events = Vec::new();

    for (index, packet) in bytes.chunks_exact(188).enumerate() {
        let packet = TsPacket::parse(packet).expect("valid TS packet");
        let pcr = packet
            .adaptation_field()
            .transpose()
            .expect("valid adaptation field")
            .and_then(|field| field.pcr)
            .map(|pcr| pcr.to_clock27().expect("on-clock PCR"));
        let release = pacer.observe(pcr, anchor);
        if let Some(event) = release.event() {
            events.push(event);
        }
        if let Some(pcr) = pcr {
            first.get_or_insert(pcr);
            pcrs += 1;
            last = Some(pcr);
        }
        let expected = first.zip(last).map(|(first, last)| {
            let elapsed = pcr_forward_distance(first.ticks(), last.ticks());
            anchor
                .checked_add(Duration::from_nanos(
                    u64::try_from(u128::from(elapsed) * 1_000_000_000 / 27_000_000).unwrap(),
                ))
                .unwrap()
        });
        assert_eq!(release.at(), expected, "packet {index}");
    }

    assert!(pcrs >= 20, "only {pcrs} PCRs in the capture");
    assert_eq!(events, [PacerEvent::Anchored]);
    let span = pcr_forward_distance(first.unwrap().ticks(), last.unwrap().ticks());
    assert_eq!(span * 1_000 / 27_000_000, 3_008);
    assert_eq!(pacer.stats().anchor, anchor);
}

#[test]
fn capture_pcr_values_are_strictly_increasing_without_wrap() {
    let path = test_fixtures::path("ts/aac-5-1-640k.ts");
    let bytes = std::fs::read(path).expect("committed TS capture");
    let values: Vec<Clock27> = bytes
        .chunks_exact(188)
        .filter_map(|raw| TsPacket::parse(raw).ok())
        .filter_map(|packet| {
            packet
                .adaptation_field()
                .transpose()
                .ok()
                .flatten()
                .and_then(|field| field.pcr)
                .map(|pcr| pcr.to_clock27().unwrap())
        })
        .collect();
    assert!(
        values
            .windows(2)
            .all(|window| window[0].ticks() < window[1].ticks())
    );
}
