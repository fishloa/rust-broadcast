//! Event goldens on real DVB subtitle captures: `fixtures/ts/m6-single.ts`
//! (public) and the private `ts/france-tnt-uhf32-si-audio.ts`, decoded through
//! `SubtitleDecoder` and the PMT subtitling descriptor entry
//! (`SubtitleSource::from_subtitling_descriptor_entry`).

use std::time::Duration;

use broadcast_subtitle::{Item, SubtitleDecoder, SubtitleEvent, SubtitleLimits, SubtitleSource};

use super::capture_support::{FRANCE_TNT, M6, capture, dvb_subtitle_pes, subtitling_entries};

fn limits() -> SubtitleLimits {
    SubtitleLimits::for_profile(broadcast_core::Profile::Device)
        .with_max_region_bytes(1 << 20)
        .with_max_regions(64)
        .with_max_cluts(64)
}

fn decode(ts: &[u8], name: &str, pid: u16) -> Vec<SubtitleEvent> {
    let entries = subtitling_entries(ts);
    let entry = entries
        .iter()
        .filter(|e| e.pid == pid)
        .find(|e| e.subtitling_type == 0x24)
        .unwrap_or_else(|| panic!("{name} PMT lists a DVB subtitle entry on PID {pid:#06x}"));
    let source = SubtitleSource::Dvb {
        composition_page_id: entry.composition_page_id,
        ancillary_page_id: entry.ancillary_page_id,
    };
    let mut decoder = SubtitleDecoder::new(source, &limits());
    let mut events = Vec::new();
    for (pts, payload) in dvb_subtitle_pes(ts, pid) {
        decoder.push_pes(pts, &payload).expect("push accepted");
        while let Some(event) = decoder.poll() {
            events.push(event);
        }
    }
    decoder.finish().expect("drained before finish");
    while let Some(event) = decoder.poll() {
        events.push(event);
    }
    let damage = decoder.take_damage();
    assert!(damage.is_empty(), "{name} pid {pid:#06x}: {damage:?}");
    events
}

#[test]
fn m6_has_no_page() {
    let events = decode(capture(M6).expect("m6 is committed"), M6, 0x008C);
    eprintln!("m6 events: {events:?}");
    assert!(events.is_empty(), "m6: no page before acquisition");
}

/// A region's rectangle `(x, y, width, height)`, the FNV-1a 64 hash of its
/// straight RGBA8 bytes (the `dvb-subtitle` decoder output, before this
/// crate premultiplies it) and the FNV-1a 64 hash of its premultiplied RGBA8
/// bytes (the `Item::Bitmap` output).
type RegionHash = ((u16, u16, u16, u16), u64, u64);

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[test]
fn france_tnt_events_match_the_pinned_sequence() {
    let Some(ts) = capture(FRANCE_TNT) else {
        eprintln!("SKIP france_tnt_events: private fixture {FRANCE_TNT} not available");
        return;
    };
    let events = decode(ts, FRANCE_TNT, 0x0096);
    assert_eq!(events.len(), 19, "0x0096: 19 events");
    // The event sequence: 9 Shows (with regions) and 10 Clears (a page
    // composition with no region). Every Show has timeout 10 s (the PCS
    // page_time_out) and the 1920x1080 DDS display. Each region is
    // `((x, y, width, height), FNV-1a 64 straight, FNV-1a 64 premultiplied)`.
    // The straight hashes are the ones `dvb-subtitle`'s decoder capture test
    // pins for this capture (`decoder_capture.rs`,
    // `france_tnt_pages_render`); the premultiplied hashes are this crate's
    // output for the same pages.
    const EXPECTED_DISPLAY: (u16, u16) = (1920, 1080);
    const EXPECTED_TIMEOUT: Duration = Duration::from_secs(10);
    enum Pinned {
        Show(u64, &'static [RegionHash]),
        Clear(u64),
    }
    const EXPECTED: &[Pinned] = &[
        Pinned::Show(
            3116609607,
            &[
                (
                    (200, 792, 1520, 76),
                    0xA37C_6C17_75F6_DF8C,
                    0xA37C_6C17_75F6_DF8C,
                ),
                (
                    (200, 870, 1520, 76),
                    0xAEEB_89DB_7B26_8ED3,
                    0xAEEB_89DB_7B26_8ED3,
                ),
            ],
        ),
        Pinned::Show(
            3116786007,
            &[(
                (200, 948, 1520, 76),
                0x8592_990A_A371_F7DC,
                0x8592_990A_A371_F7DC,
            )],
        ),
        Pinned::Clear(3116861607),
        Pinned::Show(
            3116883207,
            &[(
                (200, 948, 1520, 76),
                0x3331_4675_26B7_BEAA,
                0x3331_4675_26B7_BEAA,
            )],
        ),
        Pinned::Clear(3116962407),
        Pinned::Clear(3117164007),
        Pinned::Clear(3117311607),
        Pinned::Show(
            3117326007,
            &[
                (
                    (200, 792, 1520, 76),
                    0xD764_4DF1_6F63_2588,
                    0xD764_4DF1_6F63_2588,
                ),
                (
                    (200, 870, 1520, 76),
                    0x228F_B9C0_220A_C7F1,
                    0x228F_B9C0_220A_C7F1,
                ),
            ],
        ),
        Pinned::Clear(3117513207),
        Pinned::Show(
            3117531207,
            &[
                (
                    (200, 792, 1520, 76),
                    0xF6E8_7E31_2109_9654,
                    0xF6E8_7E31_2109_9654,
                ),
                (
                    (200, 870, 1520, 76),
                    0xD0B9_B47D_0466_B215,
                    0xD0B9_B47D_0466_B215,
                ),
            ],
        ),
        Pinned::Clear(3117808407),
        Pinned::Show(
            3117830007,
            &[(
                (200, 870, 1520, 76),
                0x01F7_4377_5D6C_5838,
                0x01F7_4377_5D6C_5838,
            )],
        ),
        Pinned::Clear(3117945207),
        Pinned::Show(
            3117963207,
            &[
                (
                    (200, 128, 1520, 76),
                    0x297E_4844_31DB_6993,
                    0x297E_4844_31DB_6993,
                ),
                (
                    (200, 206, 1520, 76),
                    0xE3A0_8088_C0FA_118B,
                    0xE3A0_8088_C0FA_118B,
                ),
            ],
        ),
        Pinned::Clear(3118157607),
        Pinned::Show(
            3118179207,
            &[(
                (200, 948, 1520, 76),
                0xE869_BA99_12A8_6DA1,
                0xE869_BA99_12A8_6DA1,
            )],
        ),
        Pinned::Clear(3118229607),
        Pinned::Show(
            3118247607,
            &[(
                (200, 948, 1520, 76),
                0x2296_5BF5_CDE2_3EBC,
                0x2296_5BF5_CDE2_3EBC,
            )],
        ),
        Pinned::Clear(3118301607),
    ];
    assert_eq!(events.len(), EXPECTED.len());
    for (event, expected) in events.iter().zip(EXPECTED) {
        match (event, expected) {
            (
                SubtitleEvent::Show {
                    pts,
                    timeout,
                    display,
                    items,
                },
                Pinned::Show(want_pts, want_regions),
            ) => {
                assert_eq!(pts, want_pts, "Show PTS");
                assert_eq!(*timeout, Some(EXPECTED_TIMEOUT), "Show timeout at {pts}");
                assert_eq!(
                    (display.width, display.height),
                    EXPECTED_DISPLAY,
                    "Show display at {pts}"
                );
                assert_eq!(items.len(), want_regions.len(), "region count at {pts}");
                for (item, (rect, straight, premultiplied)) in items.iter().zip(*want_regions) {
                    let Item::Bitmap {
                        x,
                        y,
                        width,
                        height,
                        rgba,
                    } = item
                    else {
                        panic!("expected Bitmap at {pts}");
                    };
                    assert_eq!((*x, *y, *width, *height), *rect, "region rect at {pts}");
                    assert_eq!(
                        rgba.len(),
                        usize::from(*width) * usize::from(*height) * 4,
                        "region byte length at {pts}"
                    );
                    let actual = fnv1a64(rgba);
                    assert_eq!(actual, *premultiplied, "premultiplied hash at {pts}");
                    // For this capture the premultiplied output hashes equal
                    // the `dvb-subtitle` straight-alpha golden
                    // (`decoder_capture.rs`, `france_tnt_pages_render`): the
                    // partial-alpha pixels of the text edges have zero colour
                    // channels (see
                    // `france_tnt_partial_alpha_pixels_are_unchanged_by_premultiplication`),
                    // so premultiplication leaves every pixel unchanged.
                    assert_eq!(
                        *premultiplied, *straight,
                        "premultiplied hash equals the straight hash at {pts}"
                    );
                }
            }
            (SubtitleEvent::Clear { pts }, Pinned::Clear(want_pts)) => {
                assert_eq!(pts, want_pts, "Clear PTS");
            }
            (event, _) => panic!("unexpected event {event:?}"),
        }
    }
}

/// The premultiplied output of this capture keeps the straight-alpha
/// bytes: some pixels are partial alpha (the CS/EDS edge) yet every such
/// pixel's colour channels are 0, so premultiplication leaves them
/// unchanged. This confirms that condition on the capture so the equality of
/// the straight and premultiplied hashes above is explained, not assumed.
#[test]
fn france_tnt_partial_alpha_pixels_are_unchanged_by_premultiplication() {
    let Some(ts) = capture(FRANCE_TNT) else {
        eprintln!(
            "SKIP france_tnt_partial_alpha_pixels: private fixture {FRANCE_TNT} not available"
        );
        return;
    };
    let events = decode(ts, FRANCE_TNT, 0x0096);
    let mut partial = 0usize;
    let mut opaque = 0usize;
    let mut transparent = 0usize;
    for event in &events {
        if let SubtitleEvent::Show { items, .. } = event {
            for item in items {
                if let Item::Bitmap { rgba, .. } = item {
                    for px in rgba.chunks_exact(4) {
                        match px[3] {
                            0 => transparent += 1,
                            255 => opaque += 1,
                            _ => {
                                partial += 1;
                                assert_eq!(
                                    &px[..3],
                                    &[0, 0, 0],
                                    "a partial-alpha pixel of this capture has zero colour"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    eprintln!("0x0096 pixels: {opaque} opaque, {transparent} transparent, {partial} partial");
    assert!(opaque > 1000, "object pixels rendered: {opaque}");
    assert!(partial > 0, "partial-alpha pixels exist in the capture");
}
