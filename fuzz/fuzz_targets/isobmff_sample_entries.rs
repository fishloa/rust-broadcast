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
    b"avst", b"lav3", b"lav2", b"rgan", b"xxxx", b"alac", b"2vuy", b"yuv2", b"v308", b"v408",
    b"v216", b"v410", b"v210",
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
    // An `alac` entry keeps every child and every uncovered byte, so whatever
    // parses comes back byte for byte.
    if fourcc == b"alac"
        && let Ok(entry) = isobmff::AlacSampleEntry::parse(&compact)
    {
        assert_eq!(entry.try_to_bytes().expect("alac entry serializes"), compact);
    }
    let mut nalu = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    nalu.extend_from_slice(NALU_BOXES[usize::from(sel) % NALU_BOXES.len()]);
    nalu.extend_from_slice(body);
    if let Ok(Some(parsed)) = isobmff::nalu_config_ext::NaluEntryBox::parse_box(&nalu) {
        let mut out = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut out).expect("NAL-unit entry box serializes");
        assert_eq!(out, nalu);
    }
    if let Ok(entry) = isobmff::nalu_config_ext::TileRegionGroupEntry::parse(body) {
        let mut out = vec![0u8; entry.body_len()];
        entry.serialize_into(&mut out).expect("trif entry serializes");
        assert_eq!(out, body);
    }
    if let Ok(entry) = isobmff::quicktime::QuickTimeVideoEntry::parse_box(&compact) {
        let _ = entry.uncompressed_ycbcr_findings();
        for extension in entry.extensions().flatten() {
            let _ = extension.to_body();
        }
        assert_eq!(entry.try_to_bytes().expect("QuickTime video entry serializes"), compact);
    }
    match sel % 8 {
        0 => round_trips::<isobmff::quicktime::VideoExtendedUsageBox>(body),
        1 => round_trips::<isobmff::quicktime::StereoViewBox>(body),
        2 => round_trips::<isobmff::quicktime::StereoViewInformationBox>(body),
        3 => round_trips::<isobmff::quicktime::HeroStereoEyeDescriptionBox>(body),
        4 => round_trips::<isobmff::quicktime::RequiredBoxTypesBox>(body),
        5 => round_trips::<isobmff::quicktime::AudioChannelLayoutAtom>(body),
        6 => round_trips::<isobmff::quicktime::GammaLevelBox>(body),
        _ => round_trips::<isobmff::quicktime::TextMediaInformationAtom>(body),
    }
    let _ = isobmff::TrackExtendsBox::parse(data);
    let _ = isobmff::cenc::SchemeInformationBox::parse(data);
    let _ = isobmff::cenc::ProtectionSchemeInfoBox::parse(data);
});
