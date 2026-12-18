//! Real-capture subtitling descriptor test — ETSI EN 300 468 Table 26
//! (`stream_content = 0x03`): the French TNT capture's PMTs carry DVB
//! subtitle streams of types 0x14 (normal, HD) and 0x24 (hard of hearing,
//! HD).
//!
//! Keyed on `private/fixtures/ts/france-tnt-uhf32-si-audio.ts`. When the
//! capture is absent, the test **skips loudly**.
#![cfg(feature = "ts")]

use std::collections::BTreeMap;

use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::descriptors::subtitling::{SubtitleAspectRatio, SubtitlingType};
use dvb_si::tables::AnyTableSection;
use mpeg_ts::ts::TS_PACKET_SIZE;

#[test]
fn france_tnt_pmt_subtitling_descriptors_decode() {
    let Some(path) = test_fixtures::require(
        "ts/france-tnt-uhf32-si-audio.ts",
        "subtitling_descriptor_capture",
    ) else {
        return;
    };
    let data = std::fs::read(&path).expect("read capture");
    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(core::num::NonZeroUsize::MAX),
    );
    let mut seen: BTreeMap<u8, usize> = BTreeMap::new();
    let mut descriptors = 0usize;
    for chunk in data.chunks(TS_PACKET_SIZE) {
        if chunk.len() != TS_PACKET_SIZE || chunk[0] != 0x47 {
            continue;
        }
        for ev in demux.feed(chunk) {
            let Ok(AnyTableSection::PmtSection(pmt)) = ev.table_section() else {
                continue;
            };
            for stream in &pmt.streams {
                for desc in stream.es_info.iter() {
                    let Ok(AnyDescriptor::Subtitling(sub)) = desc else {
                        continue;
                    };
                    descriptors += 1;
                    for e in &sub.entries {
                        *seen.entry(e.subtitling_type.to_u8()).or_default() += 1;
                    }
                }
            }
        }
    }
    eprintln!(
        "subtitling_descriptor_capture: {descriptors} subtitling descriptors, types {seen:?}"
    );
    assert!(
        descriptors > 0,
        "the capture's PMTs carry subtitling descriptors"
    );
    // The captured multiplex's DVB subtitle streams: 0x14 (normal, HD) and
    // 0x24 (hard of hearing, HD).
    assert_eq!(
        seen.get(&0x14).copied().unwrap_or(0) + seen.get(&0x24).copied().unwrap_or(0),
        descriptors,
        "every subtitling descriptor entry is 0x14 or 0x24: {seen:?}"
    );
    assert!(seen.contains_key(&0x14), "{seen:?}");
    assert!(seen.contains_key(&0x24), "{seen:?}");
    let hd = SubtitlingType::from_u8(0x14);
    let hd_hoh = SubtitlingType::from_u8(0x24);
    assert!(!hd.is_hard_of_hearing());
    assert!(hd_hoh.is_hard_of_hearing());
    assert_eq!(hd.aspect_ratio(), Some(SubtitleAspectRatio::HighDefinition));
    assert_eq!(
        hd_hoh.aspect_ratio(),
        Some(SubtitleAspectRatio::HighDefinition)
    );
    assert!(!hd.is_plano_stereoscopic());
    assert!(!hd_hoh.is_plano_stereoscopic());
}
