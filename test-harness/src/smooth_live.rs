//! A live Smooth Streaming origin made of the committed `smooth/av` fixture: its manifest with
//! any chunks listed, and its first fragments moved to any time.

use std::ops::Range;

/// Ticks per second of the fixture's streams.
pub const TICKS_PER_SECOND: u64 = 10_000_000;
/// The first stream of the manifest, and its place in every array here.
pub const VIDEO: usize = 0;
/// The second stream of the manifest.
pub const AUDIO: usize = 1;

const PATHS: [&str; 2] = [
    "QualityLevels(64528)/Fragments(video=",
    "QualityLevels(98429)/Fragments(audio=",
];
/// The `uuid` of the `TfxdBox`, MS-SSTR 2.2.4.4.
const TFXD: [u8; 16] = [
    0x6d, 0x1d, 0x9b, 0x05, 0x42, 0xd5, 0x44, 0xe6, 0x80, 0xe2, 0x14, 0x1d, 0xaf, 0xf7, 0x57, 0xb2,
];
const VERSION_AND_FLAGS: usize = 4;

/// The manifest, live or ended, listing `chunks` of `chunk_s` seconds of each stream; a chunk
/// starts at its number times its length.
#[must_use]
pub fn manifest(chunks: &[Range<u64>; 2], chunk_s: [u64; 2], live: bool) -> Vec<u8> {
    let state = if live {
        "Duration=\"0\" IsLive=\"TRUE\""
    } else {
        "Duration=\"0\""
    };
    let text = String::from_utf8(test_fixtures::read("smooth/av/Manifest"))
        .expect("the manifest is UTF-8")
        .replace("Duration=\"30415941\"", state);
    let mut out = String::new();
    for (stream, part) in text.split_inclusive("</StreamIndex>").enumerate() {
        let Some(list) = part.find("<c n") else {
            out.push_str(part);
            continue;
        };
        out.push_str(&part[..list]);
        let ticks = chunk_s[stream] * TICKS_PER_SECOND;
        for chunk in chunks[stream].clone() {
            let start = chunk * ticks;
            out.push_str(&format!("<c t=\"{start}\" d=\"{ticks}\"/>"));
        }
        out.push_str("</StreamIndex>");
    }
    out.into_bytes()
}

/// The stream's first fragment, its `tfxd` set to `start`.
#[must_use]
pub fn fragment(stream: usize, start: u64) -> Vec<u8> {
    let mut body = test_fixtures::read(&format!("smooth/av/{}0)", PATHS[stream]));
    let uuid = body.windows(TFXD.len()).position(|w| w == TFXD);
    let time = uuid.expect("the fragment has a tfxd") + TFXD.len() + VERSION_AND_FLAGS;
    body[time..time + size_of::<u64>()].copy_from_slice(&start.to_be_bytes());
    body
}

/// The stream and start time a fragment URL asks for.
#[must_use]
pub fn requested(url: &str) -> Option<(usize, u64)> {
    let url = url.replace("%28", "(").replace("%29", ")");
    PATHS.iter().enumerate().find_map(|(stream, path)| {
        let (_, start) = url.split_once(path)?;
        Some((stream, start.strip_suffix(')')?.parse().ok()?))
    })
}
