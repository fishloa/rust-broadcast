#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;

// Fuzz the `stsd` sample-entry readers (every codec the dispatcher knows) in
// BOTH box-header forms. A box may carry `size = 1` + a 64-bit `largesize`
// (ISO/IEC 14496-12:2026 §4.2), which moves its body from offset 8 to 16; a reader
// whose minimum-length guard still assumed 8 bytes indexed past a short
// `largesize` body and PANICKED on a hostile init segment (#1147 follow-up).
//
// First byte picks the entry fourcc; the rest is the entry body.
const FOURCCS: &[&[u8; 4]] = &[
    b"avc1", b"avc3", b"hvc1", b"hev1", b"vvc1", b"mp4v", b"mp4a", b"enca", b"ac-3", b"ec-3",
    b"stpp", b"wvtt", b"av01", b"vp09", b"ac-4", b"Opus", b"fLaC", b"mha1", b"dtsc", b"avs3",
    b"avst", b"lav3", b"lav2", b"rgan", b"xxxx", b"alac", b"tx3g", b"dims", b"sevc", b"sqcp",
    b"svmr", b"2vuy", b"yuv2", b"v308", b"v408", b"v216", b"v410", b"v210", b"vp08", b"FFV1",
    b"vc-1", b"iamf", b"dtsx", b"dtsy", b"mlpa", b"ipcm", b"fpcm", b"evte", b"g719", b"av3a",
];

// The QuickTime extension, channel layout and stereo video boxes keep every
// field and trailing byte, so whatever parses comes back byte for byte.
fn round_trips<T: for<'a> Parse<'a, Error = isobmff::Error> + Serialize<Error = isobmff::Error>>(
    body: &[u8],
) {
    if let Ok(parsed) = T::parse(body) {
        assert_eq!(parsed.try_to_bytes().expect("serializes"), body);
    }
}

// The NAL-unit sample-entry boxes keep every reserved bit and trailing byte,
// so whatever parses comes back byte for byte.
const NALU_BOXES: &[&[u8; 4]] = &[
    b"seib", b"vsib", b"3sib", b"qlif", b"svmC", b"hvtC", b"lhvC", b"vvnC",
];

// The timed text, DIMS and 3GPP2 child and modifier boxes write back byte for
// byte whenever they parse.
fn trip<T>(fourcc: &[u8; 4], body: &[u8])
where
    T: for<'a> Parse<'a, Error = isobmff::Error> + Serialize<Error = isobmff::Error>,
{
    let mut bytes = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(fourcc);
    bytes.extend_from_slice(body);
    if let Ok(value) = T::parse(&bytes) {
        let mut out = vec![0u8; value.serialized_len()];
        let n = value
            .serialize_into(&mut out)
            .expect("a parsed box serializes");
        assert_eq!(
            &out[..n],
            &bytes[..],
            "a parsed box writes back to its bytes"
        );
    }
}

fn trip_family(sel: u8, body: &[u8]) {
    use isobmff::{dims, threegpp2 as t2, timed_text as tt};
    match sel % 8 {
        0 => {
            trip::<tt::FontTableBox>(b"ftab", body);
            trip::<tt::TextStyleBox>(b"styl", body);
        }
        1 => {
            trip::<tt::TextHighlightBox>(b"hlit", body);
            trip::<tt::TextHilightColorBox>(b"hclr", body);
            trip::<tt::BlinkBox>(b"blnk", body);
        }
        2 => {
            trip::<tt::TextKaraokeBox>(b"krok", body);
            trip::<tt::TextScrollDelayBox>(b"dlay", body);
        }
        3 => {
            trip::<tt::TextHyperTextBox>(b"href", body);
            trip::<tt::TextboxBox>(b"tbox", body);
        }
        4 => {
            trip::<tt::TextWrapBox>(b"twrp", body);
            trip::<tt::DisparityBox>(b"disp", body);
        }
        5 => {
            trip::<dims::SceneConfigurationBox>(b"dimC", body);
            trip::<dims::DimsScriptTypesBox>(b"diST", body);
        }
        6 => {
            trip::<t2::SpeechSpecificBox>(b"devc", body);
            trip::<t2::SpeechSpecificBox>(b"dvmr", body);
        }
        _ => {
            trip::<t2::SpeechSpecificBox>(b"dqcp", body);
            trip::<t2::SpeechSpecificBox>(b"decw", body);
        }
    }
}

fn stsd(entry: &[u8]) -> Vec<u8> {
    let mut b = ((16 + entry.len()) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(b"stsd");
    b.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
    b.extend_from_slice(entry);
    b
}

fuzz_target!(|data: &[u8]| {
    let Some((&sel, body)) = data.split_first() else {
        return;
    };
    let fourcc = FOURCCS[usize::from(sel) % FOURCCS.len()];
    let mut compact = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    compact.extend_from_slice(fourcc);
    compact.extend_from_slice(body);
    let mut large = 1u32.to_be_bytes().to_vec();
    large.extend_from_slice(fourcc);
    large.extend_from_slice(&((16 + body.len()) as u64).to_be_bytes());
    large.extend_from_slice(body);
    for entry in [&compact, &large] {
        let _ = isobmff::SampleDescriptionBox::parse(&stsd(entry));
    }
    // A `tmcd` entry decodes any four bytes without panicking, and a label it
    // reads writes back to the sample it was read from (an out-of-range
    // frame rate or a skipped drop-frame label is an error, never a panic).
    {
        let mut tmcd = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        tmcd.extend_from_slice(b"tmcd");
        tmcd.extend_from_slice(body);
        if let Ok(entry) = isobmff::quicktime::TimecodeEntry::parse(&tmcd) {
            let sample = &body[body.len().saturating_sub(4)..];
            if let Ok(timecode) = isobmff::quicktime::timecode_from_sample(&entry, sample) {
                if let Ok(written) = isobmff::quicktime::sample_from_timecode(&entry, &timecode) {
                    assert_eq!(
                        isobmff::quicktime::timecode_from_sample(&entry, &written)
                            .expect("a written sample reads"),
                        timecode
                    );
                }
            }
        }
    }
    // An `alac` entry keeps every child and every uncovered byte, so whatever
    // parses comes back byte for byte.
    if fourcc == b"alac"
        && let Ok(entry) = isobmff::AlacSampleEntry::parse(&compact)
    {
        assert_eq!(
            entry.try_to_bytes().expect("alac entry serializes"),
            compact
        );
    }
    // The timed text, DIMS and 3GPP2 speech entries keep every child and
    // every uncovered byte too, and so does one text sample.
    let typed = match fourcc {
        b"tx3g" => isobmff::timed_text::TextSampleEntry::parse(&compact)
            .ok()
            .map(|e| e.try_to_bytes().expect("tx3g entry serializes")),
        b"dims" => isobmff::dims::DimsSampleEntry::parse(&compact)
            .ok()
            .map(|e| e.try_to_bytes().expect("dims entry serializes")),
        b"sevc" | b"sqcp" | b"svmr" => isobmff::threegpp2::SpeechSampleEntry::parse(&compact)
            .ok()
            .map(|e| e.try_to_bytes().expect("3GPP2 entry serializes")),
        _ => None,
    };
    if let Some(out) = typed {
        assert_eq!(out, compact);
    }
    trip_family(sel, body);
    if let Ok(sample) = isobmff::timed_text::TextSample::parse(body) {
        assert_eq!(sample.try_to_bytes().expect("text sample serializes"), body);
    }
    let mut nalu = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    nalu.extend_from_slice(NALU_BOXES[usize::from(sel) % NALU_BOXES.len()]);
    nalu.extend_from_slice(body);
    if let Ok(Some(parsed)) = isobmff::nalu_config_ext::NaluEntryBox::parse_box(&nalu) {
        let mut out = vec![0u8; parsed.serialized_len()];
        parsed
            .serialize_into(&mut out)
            .expect("NAL-unit entry box serializes");
        assert_eq!(out, nalu);
    }
    if let Ok(entry) = isobmff::nalu_config_ext::TileRegionGroupEntry::parse(body) {
        let mut out = vec![0u8; entry.body_len()];
        entry
            .serialize_into(&mut out)
            .expect("trif entry serializes");
        assert_eq!(out, body);
    }
    if let Ok(entry) = isobmff::quicktime::QuickTimeVideoEntry::parse_box(&compact) {
        let _ = entry.uncompressed_ycbcr_findings();
        for extension in entry.extensions().flatten() {
            let _ = extension.to_body();
        }
        assert_eq!(
            entry
                .try_to_bytes()
                .expect("QuickTime video entry serializes"),
            compact
        );
    }
    match sel % 8 {
        0 => round_trips::<isobmff::quicktime::VideoExtendedUsageBox>(body),
        1 => round_trips::<isobmff::quicktime::StereoViewBox>(body),
        2 => round_trips::<isobmff::quicktime::StereoViewInformationBox>(body),
        3 => round_trips::<isobmff::quicktime::HeroStereoEyeDescriptionBox>(body),
        4 => round_trips::<isobmff::quicktime::RequiredBoxTypesBox>(body),
        5 => {
            if let Ok(chan) = isobmff::quicktime::AudioChannelLayoutAtom::parse(body) {
                let _ = chan.channel_layout_tag().to_string();
                let _ = chan.channel_layout_tag().channel_order();
                let _ = chan.channel_bitmap().undefined_bits();
                let _ = chan.descriptions_truncated();
                for description in chan.descriptions() {
                    let _ = description.label().to_string();
                    let _ = description.flags().undefined_bits();
                    assert_eq!(
                        isobmff::quicktime::ChannelLabel::from_value(description.label().value()),
                        description.label()
                    );
                }
            }
            round_trips::<isobmff::quicktime::AudioChannelLayoutAtom>(body)
        }
        6 => round_trips::<isobmff::quicktime::GammaLevelBox>(body),
        _ => round_trips::<isobmff::quicktime::TextMediaInformationAtom>(body),
    }
    let _ = isobmff::TrackExtendsBox::parse(data);
    trip::<isobmff::g719::G719SpecificBox>(b"d719", body);
    trip::<isobmff::hdr_vivid::CuvvConfigurationBox>(b"cuvv", body);
    let _ = isobmff::cenc::SchemeInformationBox::parse(data);
    let _ = isobmff::cenc::ProtectionSchemeInfoBox::parse(data);
});
