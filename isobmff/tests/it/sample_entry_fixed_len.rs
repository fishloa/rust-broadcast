//! Child lookups on audio entries use the entry's own fixed part: an MP4-mode
//! `alac` entry and a QuickTime v1 `mp4a` both carry `btrt`, but their children
//! start at different offsets (#4785).

use broadcast_core::Serialize;

use isobmff::box_support::OpaqueBox;
use isobmff::init_segment::{Mp4aSampleEntry, sample_entry_variant};
use isobmff::quicktime::sound::{QuickTimeSound, SoundDescriptionV1};
use isobmff::reader::SampleEntryInfo;
use isobmff::sample_entries::BitRateBox;

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn info(bytes: Vec<u8>) -> SampleEntryInfo {
    let typed = sample_entry_variant(&bytes).expect("typed entry");
    let mut fourcc = [0u8; 4];
    fourcc.copy_from_slice(&bytes[4..8]);
    SampleEntryInfo::new(fourcc, bytes, Some(typed))
}

fn btrt() -> OpaqueBox {
    let rate = BitRateBox::new(10, 20, 30);
    OpaqueBox {
        box_type: *b"btrt",
        data: bytes_of(&rate)[8..].to_vec(),
        to_end: false,
        largesize: false,
    }
}

#[test]
fn alac_entry_finds_its_btrt_child() {
    let rate = bytes_of(&BitRateBox::new(10, 20, 30));
    let mut body = vec![0u8; 8 + 28];
    body[4..8].copy_from_slice(b"alac");
    body[10] = 1;
    let size = u32::try_from(body.len() + rate.len()).unwrap();
    body[..4].copy_from_slice(&size.to_be_bytes());
    body.extend_from_slice(&rate);
    let rate = info(body).bit_rate().expect("alac btrt");
    assert_eq!(
        (
            rate.buffer_size_db(),
            rate.max_bitrate(),
            rate.avg_bitrate()
        ),
        (10, 20, 30)
    );
}

#[test]
fn quicktime_v1_mp4a_finds_its_btrt_child() {
    let entry = Mp4aSampleEntry {
        reserved: [0; 6],
        codec_type: *b"mp4a",
        entry_version: 1,
        reserved_1: [0; 6],
        data_reference_index: 1,
        channelcount: 2,
        samplesize: 16,
        compression_id_and_packet_size: [0; 4],
        samplerate: 48_000 << 16,
        quicktime: Some(QuickTimeSound::V1(SoundDescriptionV1 {
            samples_per_packet: 1,
            bytes_per_packet: 4,
            bytes_per_frame: 4,
            bytes_per_sample: 2,
        })),
        config_boxes: vec![btrt()],
        trailing: Vec::new(),
    };
    let bytes = bytes_of(&entry);
    let parsed = sample_entry_variant(&bytes).expect("typed mp4a");
    assert_eq!(bytes_of(&parsed), bytes);
    let rate = SampleEntryInfo::new(*b"mp4a", bytes, Some(parsed))
        .bit_rate()
        .expect("mp4a btrt");
    assert_eq!(
        (
            rate.buffer_size_db(),
            rate.max_bitrate(),
            rate.avg_bitrate()
        ),
        (10, 20, 30)
    );
}
