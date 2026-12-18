//! Decoder goldens on real captures: ETSI EN 300 743 §5 decode of
//! `fixtures/ts/m6-single.ts` (public) and the private
//! `ts/france-tnt-uhf32-si-audio.ts`.

use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::AnyDescriptor;
use dvb_si::tables::AnyTableSection;
use dvb_subtitle::decoder::state::{Decoder, DecoderLimits, Page};
use dvb_subtitle::decoder::{DisplaySetCollector, ServicePages};
use mpeg_ts::TS_PACKET_SIZE;

use super::fixture_subtitle::{capture_bytes, subtitle_pes_of};

/// One subtitling descriptor entry found in a capture's PMT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SubtitleComponent {
    pub pid: u16,
    pub subtitling_type: u8,
    pub composition_page_id: u16,
    pub ancillary_page_id: u16,
}

/// Every `subtitling_descriptor` (tag 0x59) entry in the capture's PMTs, by
/// elementary PID: read from the TS through `dvb_si::demux::SiDemux` (PAT
/// followed to its PMT). The capture's order is kept in the returned vector.
pub(crate) fn subtitle_components(path: &str) -> Vec<SubtitleComponent> {
    let Some(ts) = capture_bytes(path) else {
        return Vec::new();
    };
    let mut demux = SiDemux::new(SiDemuxConfig::for_profile(broadcast_core::Profile::Server));
    let mut out: Vec<SubtitleComponent> = Vec::new();
    for chunk in ts.chunks_exact(TS_PACKET_SIZE) {
        for event in demux.feed(chunk) {
            let Ok(AnyTableSection::PmtSection(pmt)) = event.table_section() else {
                continue;
            };
            for stream in &pmt.streams {
                for desc in stream.es_info.iter() {
                    let Ok(AnyDescriptor::Subtitling(sub)) = desc else {
                        continue;
                    };
                    for entry in &sub.entries {
                        out.push(SubtitleComponent {
                            pid: stream.elementary_pid.value(),
                            subtitling_type: entry.subtitling_type.to_u8(),
                            composition_page_id: entry.composition_page_id,
                            ancillary_page_id: entry.ancillary_page_id,
                        });
                    }
                }
            }
        }
    }
    out
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Decode every page of one subtitle component of a capture.
pub(crate) fn decode_component(
    path: &str,
    component: &SubtitleComponent,
) -> (Vec<Page>, Vec<broadcast_core::damage::Damage>) {
    let pages = ServicePages {
        composition_page_id: component.composition_page_id,
        ancillary_page_id: component.ancillary_page_id,
    };
    let mut collector = DisplaySetCollector::new(pages);
    let mut decoder = Decoder::new(
        pages,
        &DecoderLimits::for_profile(broadcast_core::Profile::Embedded)
            .with_max_region_bytes(1 << 20)
            .with_max_regions(64)
            .with_max_cluts(64),
    );
    let mut decoded = Vec::new();
    let mut damage = Vec::new();
    for (pts, payload) in subtitle_pes_of(path, component.pid) {
        let field = super::decoder_support::field(&payload);
        if let Some(set) = collector.push(pts.unwrap_or(0), &field)
            && let Some(page) = decoder.apply(&set)
        {
            decoded.push(page);
        }
    }
    if let Some(set) = collector.finish()
        && let Some(page) = decoder.apply(&set)
    {
        decoded.push(page);
    }
    decoder.take_damage(&mut damage);
    (decoded, damage)
}

fn transparent_pixels(region: &dvb_subtitle::decoder::state::PageRegion) -> usize {
    region.rgba.chunks_exact(4).filter(|p| p[3] != 0).count()
}

/// The capture's subtitling descriptor entry of `subtitling_type` (ETSI EN
/// 300 468 Table 26) whose PID carries the most DVB subtitle PES data fields;
/// `None` when no PMT entry of that type has any.
fn component_with_subtitle_data(path: &str, subtitling_type: u8) -> Option<SubtitleComponent> {
    subtitle_components(path)
        .into_iter()
        .filter(|c| c.subtitling_type == subtitling_type)
        .max_by_key(|c| subtitle_pes_of(path, c.pid).len())
        .filter(|c| !subtitle_pes_of(path, c.pid).is_empty())
}

/// The capture's first PMT subtitling descriptor entry of `subtitling_type`.
fn component_of_type(path: &str, subtitling_type: u8) -> SubtitleComponent {
    subtitle_components(path)
        .into_iter()
        .find(|c| c.subtitling_type == subtitling_type)
        .unwrap_or_else(|| panic!("{path}: PMT lists a {subtitling_type:#04x} subtitle component"))
}

/// A region's rectangle `(x, y, width, height)` and the FNV-1a 64 hash of
/// its straight RGBA8 bytes.
type RegionFingerprint = ((u16, u16, u16, u16), u64);

/// Every decoded page of a component as `(pts, display size, regions,
/// non-transparent pixel count)`.
#[derive(Debug, PartialEq, Eq)]
struct PageFingerprint {
    pts: u64,
    display: (u16, u16),
    regions: Vec<RegionFingerprint>,
    non_transparent: usize,
}

fn fingerprint(pages: &[Page]) -> (Vec<PageFingerprint>, usize) {
    let mut out = Vec::new();
    let mut non_transparent = 0usize;
    for page in pages {
        let mut regions = Vec::new();
        for region in &page.regions {
            let n = transparent_pixels_inverted(region);
            non_transparent += n;
            regions.push((
                (region.x, region.y, region.width, region.height),
                fnv1a64(&region.rgba),
            ));
        }
        out.push(PageFingerprint {
            pts: page.pts,
            display: (page.display.width, page.display.height),
            regions,
            non_transparent: page.regions.iter().map(transparent_pixels_inverted).sum(),
        });
    }
    (out, non_transparent)
}

fn transparent_pixels_inverted(region: &dvb_subtitle::decoder::state::PageRegion) -> usize {
    transparent_pixels(region)
}

#[test]
fn m6_pages_render() {
    // `fixtures/ts/m6-single.ts`: the PMT on PID 0x64 lists the subtitle
    // component on PID 0x008C (subtitling_type 0x24, composition page 1,
    // ancillary page 1). Its only intact subtitle PES is a *normal case*
    // page composition (no acquisition point, no mode change) with zero
    // regions, and §5.1.1 has a decoder show nothing before it has
    // acquired the service: zero pages, zero damage.
    //
    // m6 has NO page with object pixels (no page at all, because it carries
    // no acquisition point); `france_tnt_pages_render` below is the capture
    // that renders object pixels (> 1000 non-transparent pixels).
    let path = "ts/m6-single.ts";
    let components = subtitle_components(path);
    assert!(
        components
            .iter()
            .any(|c| c.pid == 0x008C && c.subtitling_type == 0x24),
        "m6 PMT lists the subtitle component on PID 0x008C: {components:?}"
    );
    let component = component_of_type(path, 0x24);
    let _ = component;
    let (pages, damage) = decode_component(path, &component);
    let (prints, _) = fingerprint(&pages);
    eprintln!("m6-single.ts: {prints:?}, {} damage", damage.len());
    assert_eq!(pages.len(), 0, "m6: pages decoded");
    assert_eq!(damage.len(), 0, "m6: damage count");
}

#[test]
fn france_tnt_pages_render() {
    let path = "ts/france-tnt-uhf32-si-audio.ts";
    if capture_bytes(path).is_none() {
        eprintln!(
            "SKIP france_tnt_pages_render: private fixture `{path}` not available \
             (no private checkout, or SKIP_PRIVATE_FIXTURES=1)"
        );
        return;
    }
    // The 0x24 component (PID 0x0096 on PMT PID 0x64, composition and
    // ancillary page 1) carries 19 subtitle PES and renders 19 pages: 9
    // with regions and 10 that clear the screen (PCS with no regions).
    let component = component_with_subtitle_data(path, 0x24)
        .expect("a 0x24 PMT component carries subtitle PES");
    assert_eq!(
        component,
        SubtitleComponent {
            pid: 0x0096,
            subtitling_type: 0x24,
            composition_page_id: 1,
            ancillary_page_id: 1,
        }
    );
    let (pages, damage) = decode_component(path, &component);
    let (prints, non_transparent) = fingerprint(&pages);
    eprintln!(
        "france-tnt-uhf32-si-audio.ts 0x24: {prints:?}, {} damage",
        damage.len()
    );
    assert!(
        non_transparent > 1000,
        "object pixels rendered: {non_transparent}"
    );
    assert_eq!(pages.len(), 19, "0x24: pages decoded");
    assert_eq!(damage.len(), 0, "0x24: damage count");
    // Pinned from the decoded output of this capture (see the printed
    // `PageFingerprint` list); 9 pages carry regions and 10 clear the
    // screen. Each region is `((x, y, width, height), FNV-1a 64 of its
    // straight RGBA8 bytes)`.
    const EXPECTED_DISPLAY: (u16, u16) = (1920, 1080);
    const EXPECTED: &[(u64, &[RegionFingerprint])] = &[
        (
            3116609607,
            &[
                ((200, 792, 1520, 76), 0xA37C_6C17_75F6_DF8C),
                ((200, 870, 1520, 76), 0xAEEB_89DB_7B26_8ED3),
            ],
        ),
        (3116786007, &[((200, 948, 1520, 76), 0x8592_990A_A371_F7DC)]),
        (3116861607, &[]),
        (3116883207, &[((200, 948, 1520, 76), 0x3331_4675_26B7_BEAA)]),
        (3116962407, &[]),
        (3117164007, &[]),
        (3117311607, &[]),
        (
            3117326007,
            &[
                ((200, 792, 1520, 76), 0xD764_4DF1_6F63_2588),
                ((200, 870, 1520, 76), 0x228F_B9C0_220A_C7F1),
            ],
        ),
        (3117513207, &[]),
        (
            3117531207,
            &[
                ((200, 792, 1520, 76), 0xF6E8_7E31_2109_9654),
                ((200, 870, 1520, 76), 0xD0B9_B47D_0466_B215),
            ],
        ),
        (3117808407, &[]),
        (3117830007, &[((200, 870, 1520, 76), 0x01F7_4377_5D6C_5838)]),
        (3117945207, &[]),
        (
            3117963207,
            &[
                ((200, 128, 1520, 76), 0x297E_4844_31DB_6993),
                ((200, 206, 1520, 76), 0xE3A0_8088_C0FA_118B),
            ],
        ),
        (3118157607, &[]),
        (3118179207, &[((200, 948, 1520, 76), 0xE869_BA99_12A8_6DA1)]),
        (3118229607, &[]),
        (3118247607, &[((200, 948, 1520, 76), 0x2296_5BF5_CDE2_3EBC)]),
        (3118301607, &[]),
    ];
    assert_eq!(prints.len(), EXPECTED.len());
    for (print, (pts, regions)) in prints.iter().zip(EXPECTED) {
        assert_eq!(print.pts, *pts, "page PTS");
        assert_eq!(print.display, EXPECTED_DISPLAY, "page display size");
        assert_eq!(print.regions, *regions, "page regions at pts {pts}");
    }

    // The 0x14 components in the PMT (PIDs 0x0097, 0x00FB, 0x028B, 0x0227)
    // carry only padding_stream PES in this excerpt, so they render no page;
    // the SiDemux lists PMTs in PID order, so the first is PID 0x028B.
    let hd = component_of_type(path, 0x14);
    assert_eq!(hd.pid, 0x028B, "0x14: first PMT component PID");
    assert_eq!(hd.subtitling_type, 0x14);
    assert_eq!(hd.composition_page_id, 1);
    assert_eq!(hd.ancillary_page_id, 1);
    let (hd_pages, hd_damage) = decode_component(path, &hd);
    assert_eq!(hd_pages.len(), 0, "0x14: pages decoded");
    assert_eq!(hd_damage.len(), 0, "0x14: damage count");
}
