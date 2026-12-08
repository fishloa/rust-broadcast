#![no_main]

use caption_convert::{
    imsc_text_from_cues, parse_srt, parse_ttml, parse_webvtt, ttml_to_srt, ttml_to_webvtt,
};
use libfuzzer_sys::fuzz_target;

const XML_LIMITS: caption_convert::TtmlLimits =
    caption_convert::TtmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_xml(
            broadcast_common::xml_chars::XmlLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_bytes(64 << 20)
                .with_max_depth(128)
                .with_max_elements(2_000_000)
                .with_max_attribute_bytes(64 * 1024)
                .with_max_attributes(256),
        )
        .with_max_style_depth(64);

// TTML / IMSC source path: any input must not panic, and what the converters
// write must read back through this crate's own WebVTT, SRT and TTML readers
// with the same cues.
fuzz_target!(|data: &[u8]| {
    if data.len() > test_fixtures::fuzz::INPUT_CAP_256K {
        return;
    }
    let Ok(xml) = core::str::from_utf8(data) else {
        return;
    };
    let Ok(cues) = parse_ttml(xml, XML_LIMITS) else {
        return;
    };
    let vtt = ttml_to_webvtt(xml, XML_LIMITS).expect("parsed once, converts");
    let parsed = parse_webvtt(&vtt.text)
        .unwrap_or_else(|e| panic!("own WebVTT does not parse: {e:?}\n{:?}", vtt.text));
    assert_eq!(parsed.cues.len(), cues.cues.len(), "{:?}", vtt.text);
    let srt = ttml_to_srt(xml, XML_LIMITS).expect("parsed once, converts");
    let back = parse_srt(&srt.text)
        .unwrap_or_else(|e| panic!("own SRT does not parse: {e:?}\n{:?}", srt.text));
    assert_eq!(back.len(), cues.cues.len(), "{:?}", srt.text);

    let plain = cues.plain_cues();
    if let Ok(imsc) = imsc_text_from_cues(&plain, "") {
        let again = parse_ttml(&imsc.text, XML_LIMITS)
            .unwrap_or_else(|e| panic!("own IMSC does not parse: {e:?}\n{:?}", imsc.text));
        let times = |c: &[caption_convert::Cue]| -> Vec<(u64, u64)> {
            c.iter()
                .map(|c| (c.start.ticks_90khz(), c.end.ticks_90khz()))
                .collect()
        };
        assert_eq!(times(&again.plain_cues()), times(&plain), "{:?}", imsc.text);
    }
});
