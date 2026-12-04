//! Every typed sample entry reports where its children start (#4785).
//!
//! The reader reads each committed file; for every entry the walk from
//! `SampleEntryVariant::fixed_len` must cover the rest of the body with whole
//! child boxes, the entry must write back byte for byte, and the child
//! accessors (`bit_rate`) must find the `btrt` the file carries. The `btrt`
//! values are the ones `MP4Box -diso` reports for the same files.

use broadcast_core::Serialize;
use isobmff::box_types::{BoxIter, parse_box};
use isobmff::init_segment::{SampleEntryVariant, sample_entry_variant};
use isobmff::reader::{SampleEntryInfo, Step};
use isobmff::{Reader, ReaderConfig};

const BOX_HEADER: usize = 8;

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn entries(bytes: &[u8]) -> Vec<SampleEntryInfo> {
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(bytes.len() as u64)),
    );
    loop {
        match reader.step().expect("read") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap();
                let end = usize::try_from(range.end().expect("range end"))
                    .unwrap()
                    .min(bytes.len());
                reader
                    .supply(range.offset(), &bytes[start..end])
                    .expect("supply");
            }
            Step::Tracks(tracks) => {
                return tracks.iter().flat_map(|t| t.entries.clone()).collect();
            }
            Step::Done => panic!("no tracks"),
            _ => {}
        }
    }
}

fn entry(bytes: &[u8], code: &[u8; 4]) -> SampleEntryInfo {
    entries(bytes)
        .into_iter()
        .find(|info| &info.fourcc == code)
        .unwrap_or_else(|| panic!("no {} entry", String::from_utf8_lossy(code)))
}

/// The four-CCs of the children found from the typed entry's fixed part.
fn children_after_fixed_part(body: &[u8], typed: &SampleEntryVariant) -> Vec<String> {
    let entry_body = parse_box(body).expect("entry box").0.body;
    let region = &entry_body[typed.fixed_len()..];
    let mut used = 0;
    let mut codes = Vec::new();
    for child in BoxIter::new(region) {
        let Ok(child) = child else { break };
        used += child.bytes.len();
        codes.push(String::from_utf8_lossy(&child.four_cc()).into_owned());
    }
    let tail = &region[used..];
    assert!(
        tail.len() < BOX_HEADER && tail.iter().all(|&b| b == 0),
        "children cover the entry up to zero padding: {tail:02x?}"
    );
    codes
}

fn assert_children(bytes: &[u8], code: &[u8; 4], expected: &[&str]) {
    let info = entry(bytes, code);
    let typed = info.typed.as_ref().expect("typed entry");
    assert_eq!(bytes_of(typed), info.body, "entry round trip");
    assert_eq!(
        children_after_fixed_part(&info.body, typed),
        expected,
        "{} children",
        String::from_utf8_lossy(code)
    );
}

fn assert_bit_rate(info: &SampleEntryInfo, expected: (u32, u32, u32)) {
    let rate = info.bit_rate().expect("btrt");
    assert_eq!(
        (
            rate.buffer_size_db(),
            rate.max_bitrate(),
            rate.avg_bitrate()
        ),
        expected
    );
}

/// `bytes` with `child` appended to the first `code` sample entry, every
/// enclosing box grown to hold it.
fn with_entry_child(bytes: &[u8], code: &[u8; 4], child: &[u8]) -> Vec<u8> {
    fn find(bytes: &[u8], at: usize, end: usize, code: &[u8; 4], path: &mut Vec<usize>) -> bool {
        let mut cursor = at;
        while cursor + BOX_HEADER <= end {
            let size = u32::from_be_bytes(bytes[cursor..cursor + 4].try_into().unwrap()) as usize;
            assert!(size >= BOX_HEADER, "compact box sizes only");
            let kind = &bytes[cursor + 4..cursor + BOX_HEADER];
            let body = match kind {
                b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => Some(cursor + BOX_HEADER),
                b"stsd" => Some(cursor + BOX_HEADER + 8),
                _ => None,
            };
            if kind == code {
                path.push(cursor);
                return true;
            }
            if let Some(body) = body {
                path.push(cursor);
                if find(bytes, body, cursor + size, code, path) {
                    return true;
                }
                path.pop();
            }
            cursor += size;
        }
        false
    }
    let mut path = Vec::new();
    assert!(find(bytes, 0, bytes.len(), code, &mut path), "entry found");
    let entry = *path.last().unwrap();
    let entry_end =
        entry + u32::from_be_bytes(bytes[entry..entry + 4].try_into().unwrap()) as usize;
    let mut out = bytes.to_vec();
    for at in path {
        let size = u32::from_be_bytes(out[at..at + 4].try_into().unwrap());
        let grown = size + u32::try_from(child.len()).unwrap();
        out[at..at + 4].copy_from_slice(&grown.to_be_bytes());
    }
    out.splice(entry_end..entry_end, child.iter().copied());
    out
}

fn btrt(buffer_size_db: u32, max_bitrate: u32, avg_bitrate: u32) -> Vec<u8> {
    bytes_of(&isobmff::sample_entries::BitRateBox::new(
        buffer_size_db,
        max_bitrate,
        avg_bitrate,
    ))
}

#[test]
fn quicktime_v2_lpcm_children_start_after_the_v2_extension() {
    let Some(file) =
        test_fixtures::require_bytes("mp4/quicktime/iphone-x-live-photo.mov", "lpcm v2")
    else {
        return;
    };
    assert_children(&file, b"lpcm", &["chan"]);
    assert_children(&file, b"hvc1", &["hvcC", "colr", "clap"]);
    assert_children(&file, b"mebx", &["keys"]);

    let patched = with_entry_child(&file, b"lpcm", &btrt(10, 20, 30));
    assert_children(&patched, b"lpcm", &["chan", "btrt"]);
    assert_bit_rate(&entry(&patched, b"lpcm"), (10, 20, 30));
}

#[test]
fn quicktime_v1_sound_and_timecode_children_start_after_their_fixed_parts() {
    let file = test_fixtures::read("mp4/quicktime/qt-mpeg2-stps-text-tmcd.mov");
    assert_children(&file, b"sowt", &["chan"]);
    assert_children(&file, b"tmcd", &[]);
    let alac = test_fixtures::read("audio/srat/qt-alac-v1.mov");
    assert_children(&alac, b"alac", &["wave", "chan"]);
    let pcm = test_fixtures::read("mp4/quicktime/qt-pcm-s24le.mov");
    assert_children(&pcm, b"in24", &["wave", "chan"]);

    let patched = with_entry_child(&pcm, b"in24", &btrt(1, 2, 3));
    assert_bit_rate(&entry(&patched, b"in24"), (1, 2, 3));

    let Some(gopro) = test_fixtures::require_bytes("mp4/camera/gopro-karma.mp4", "tmcd tail")
    else {
        return;
    };
    assert_children(&gopro, b"tmcd", &[]);
}

#[test]
fn string_field_entries_find_their_bit_rate() {
    // MP4Box -diso fixtures/mp4/stpp.mp4:
    //   <BitRateBox ... BufferSizeDB="0" avgBitRate="1654" maxBitRate="1654">
    let stpp = test_fixtures::read("mp4/stpp.mp4");
    assert_children(&stpp, b"stpp", &["btrt"]);
    assert_bit_rate(&entry(&stpp, b"stpp"), (0, 1654, 1654));
    // MP4Box -diso fixtures/mp4/timed-text/ffmpeg-tx3g-styl.mp4:
    //   <BitRateBox ... BufferSizeDB="0" avgBitRate="300" maxBitRate="300">
    let tx3g = test_fixtures::read("mp4/timed-text/ffmpeg-tx3g-styl.mp4");
    assert_children(&tx3g, b"tx3g", &["ftab", "btrt"]);
    assert_bit_rate(&entry(&tx3g, b"tx3g"), (0, 300, 300));
}

#[test]
fn rtp_hint_entry_children_start_after_the_hint_fields() {
    let file = test_fixtures::read("mp4/boxes/hint-offsets.mp4");
    assert_children(&file, b"rtp ", &["tims", "tsro", "snro"]);
}

#[test]
fn untyped_protected_entry_keeps_its_wrapped_class() {
    // MP4Box -diso fixtures/mp4/cenc-interop/ff-cenc-hevc.mp4:
    //   <BitRateBox ... BufferSizeDB="0" avgBitRate="156992" maxBitRate="156992">
    let file = test_fixtures::read("mp4/cenc-interop/ff-cenc-hevc.mp4");
    assert_bit_rate(&entry(&file, b"encv"), (0, 156_992, 156_992));
}

/// Entries no committed file carries, built from their syntax: each one's
/// children still start where its own fixed part ends.
#[test]
fn entries_without_a_fixture_report_their_own_fixed_part() {
    fn built(code: &[u8; 4], fields: &[u8], children: &[&[u8]]) -> Vec<u8> {
        let mut body = vec![0u8; 6];
        body.extend_from_slice(&1u16.to_be_bytes());
        body.extend_from_slice(fields);
        for child in children {
            body.extend_from_slice(child);
        }
        let mut out = u32::try_from(body.len() + BOX_HEADER)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(code);
        out.extend_from_slice(&body);
        out
    }
    fn walk(bytes: &[u8]) -> Vec<String> {
        let typed = sample_entry_variant(bytes).expect("typed entry");
        assert_eq!(bytes_of(&typed), bytes, "entry round trip");
        children_after_fixed_part(bytes, &typed)
    }
    let rate = btrt(1, 2, 3);
    let tims = [0, 0, 0, 12, b't', b'i', b'm', b's', 0, 0, 0x03, 0xE8];

    let rgan = bytes_of(&isobmff::region::RegionSampleEntry::new(
        isobmff::region::RegionTrackConfigBox::new(1920, 1080),
    ));
    assert_eq!(walk(&rgan), ["rgaC"]);
    assert_eq!(walk(&built(b"mett", b"\0text/plain\0", &[&rate])), ["btrt"]);
    assert_eq!(walk(&built(b"sbtt", b"\0text/plain\0", &[&rate])), ["btrt"]);
    assert_eq!(
        walk(&built(b"metx", b"\0urn:ns\0urn:schema\0", &[&rate])),
        ["btrt"]
    );
    assert_eq!(walk(&built(b"3gvo", &[1], &[&rate])), ["btrt"]);
    assert_eq!(
        walk(&built(b"rm2t", &[0, 1, 0, 1, 0, 0, 0], &[&tims])),
        ["tims"]
    );
    assert_eq!(
        walk(&built(b"fdp ", &[0, 1, 0, 1, 0, 1, 0, 0], &[&tims])),
        ["tims"]
    );
}
