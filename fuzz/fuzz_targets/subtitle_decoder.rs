#![no_main]

use broadcast_core::Profile;
use broadcast_subtitle::{Item, SubtitleDecoder, SubtitleEvent, SubtitleLimits, SubtitleSource};
use libfuzzer_sys::fuzz_target;

/// Input layout: selector byte, then the PES data field starting at byte 1
/// (a `data_identifier` byte as the seed recipes' `ts_pes_private1` payloads
/// carry it).
const SELECTOR: usize = 0;
const PAYLOAD: usize = 1;
const MAX_REGION_BYTES: usize = 64 * 1024;
const MAX_REGIONS: usize = 8;
const MAX_CLUTS: usize = 8;
const MAX_PENDING: usize = 8;
const MAGAZINE_COUNT: u8 = 8;
const MAGAZINE_OFFSET: u8 = 1;
/// PES data fields are pushed in slices of this many bytes at consecutive
/// PTS values: a multi-page input exercises the collector's PTS-change close
/// and the page assembler's per-header termination.
const CHUNK: usize = 32;
/// The 90 kHz PTS is 33 bits (ISO/IEC 13818-1 §2.4.3.7).
const PTS_MODULUS: u64 = 1 << 33;
/// One 90 kHz second.
const PTS_STEP: u64 = 90_000;

// The `data_identifier` of a DVB subtitle PES data field (EN 300 743 §6.2
// Table 3) and of the EN 301 775 §4.4.2 Table 2 VBI forms.
const DVB_DATA_IDENTIFIER: u8 = 0x20;
const TELETEXT_COMPATIBLE: core::ops::RangeInclusive<u8> = 0x10..=0x1F;
const TELETEXT_VBI: core::ops::RangeInclusive<u8> = 0x99..=0x9B;

// Arbitrary PES data fields into `SubtitleDecoder::push_pes` for both source
// kinds, with small limits: DVB bitmap display sets on one side and a
// teletext page on the other. The source follows the payload's
// `data_identifier` when it is one of the two formats, else the selector's
// low bit, so the wrong-format damage path is exercised too. Must never panic
// (a hostile segment length, a Hamming error, an unparsable field), and the
// events held must stay under the limits: each Show's pixels are bounded by
// `max_region_bytes` per region and the pending queue by `max_pending_events`.
fuzz_target!(|data: &[u8]| {
    if data.len() <= PAYLOAD || data.len() - PAYLOAD > test_fixtures::fuzz::INPUT_CAP_256K {
        return;
    }
    let selector = data[SELECTOR];
    let payload = &data[PAYLOAD..];
    let teletext_source = SubtitleSource::Teletext {
        magazine: MAGAZINE_OFFSET + (selector >> 4) % MAGAZINE_COUNT,
        page: selector.reverse_bits() >> 4,
    };
    let dvb_source = SubtitleSource::Dvb {
        composition_page_id: 1,
        ancillary_page_id: 1,
    };
    let source = if TELETEXT_COMPATIBLE.contains(&payload[0]) || TELETEXT_VBI.contains(&payload[0])
    {
        teletext_source
    } else if payload[0] == DVB_DATA_IDENTIFIER {
        dvb_source
    } else if selector & 1 == 0 {
        dvb_source
    } else {
        teletext_source
    };
    let limits = SubtitleLimits::for_profile(Profile::Embedded)
        .with_max_region_bytes(MAX_REGION_BYTES)
        .with_max_regions(MAX_REGIONS)
        .with_max_cluts(MAX_CLUTS)
        .with_max_pending_events(MAX_PENDING);
    let mut decoder = SubtitleDecoder::new(source, &limits);
    for (index, chunk) in payload.chunks(CHUNK).enumerate() {
        let pts = (index as u64).wrapping_mul(PTS_STEP) % PTS_MODULUS;
        // The bound is strict: after every push (accepted or refused) the
        // queue holds at most MAX_PENDING events, so a push never yields more
        // than MAX_PENDING and the queue is empty again after the drain.
        let _ = decoder.push_pes(pts, chunk);
        let mut events = 0usize;
        while let Some(event) = decoder.poll() {
            events += 1;
            match event {
                SubtitleEvent::Show { items, .. } => {
                    for item in items {
                        if let Item::Bitmap {
                            width,
                            height,
                            rgba,
                            ..
                        } = item
                        {
                            assert_eq!(rgba.len(), usize::from(width) * usize::from(height) * 4);
                            assert!(usize::from(width) * usize::from(height) <= MAX_REGION_BYTES);
                        }
                    }
                }
                SubtitleEvent::Clear { .. } => {}
                _ => {}
            }
        }
        assert!(events <= MAX_PENDING, "pending queue bounded");
        let _ = decoder.take_damage();
    }
    decoder.finish().expect("the queue was drained before finish");
    let mut after = 0usize;
    while decoder.poll().is_some() {
        after += 1;
    }
    assert!(after <= MAX_PENDING, "flushed events bounded");
    let _ = decoder.take_damage();
});
