//! `ac4_toc()` on the real AC-4 elementary stream `fixtures/ts/ac4/ac4-channel.ac4`
//! (ETSI TS 103 190-2 V1.3.1 §6.2.1; sync frames per TS 103 190-1 Annex G).

use broadcast_bitstream::ac4_syncframe::split_syncframes;
use broadcast_bitstream::ac4_toc::Ac4Toc;
use broadcast_core::Serialize;

#[test]
fn every_sync_frame_in_the_real_stream_has_a_parseable_toc() {
    let es = test_fixtures::read("ts/ac4/ac4-channel.ac4");
    let frames = split_syncframes(&es);
    assert_eq!(frames.len(), 88, "the committed stream's sync frames");
    for (i, frame) in frames.iter().enumerate() {
        let toc = Ac4Toc::parse(frame.raw_frame()).unwrap_or_else(|e| panic!("frame {i}: {e}"));
        assert_eq!(toc.header().bitstream_version(), 2, "frame {i}");
        assert_eq!(toc.header().fs_index(), 0, "frame {i}");
        assert_eq!(toc.header().frame_rate_index(), 13, "frame {i}");
        assert_eq!(toc.header().sequence_counter(), i as u16, "frame {i}");
        assert_eq!(toc.presentations().len(), 1, "frame {i}");
    }
}

#[test]
fn every_toc_of_the_real_stream_is_written_back_byte_for_byte() {
    let es = test_fixtures::read("ts/ac4/ac4-channel.ac4");
    let frames = split_syncframes(&es);
    assert_eq!(frames.len(), 88, "the committed stream's sync frames");
    for (i, frame) in frames.iter().enumerate() {
        let raw = frame.raw_frame();
        let toc = Ac4Toc::parse(raw).unwrap_or_else(|e| panic!("frame {i}: {e}"));
        let end = toc.toc_bits() / 8;
        assert_eq!(toc.toc_bits() % 8, 0, "frame {i}: the TOC ends on a byte");
        assert_eq!(
            toc.try_to_bytes().expect("a parsed TOC is writable"),
            raw[..end],
            "frame {i}"
        );
        assert_eq!(toc.serialized_len(), end, "frame {i}");
        let sizes: u64 = toc.substream_sizes().iter().sum();
        assert!(
            end as u64 + toc.header().payload_base() + sizes <= raw.len() as u64,
            "frame {i}: the substreams the TOC lists fit in the frame"
        );
    }
}

/// The bytes the `broadcast_bitstream_ac4_toc` fuzz target crashed on: a
/// `key_id` extension near 2^64, to which the parser added the base value.
#[test]
fn an_extension_near_the_end_of_64_bits_is_an_error_not_an_overflow() {
    let input = [
        0xAC, 0x40, 0xFF, 0xF3, 0xFF, 0x00, 0xF6, 0xFA, 0xC4, 0x02, 0x21, 0xFF, 0x22, 0xEB, 0xEE,
        0xEE, 0xEE, 0xEE, 0xEE, 0xEE, 0xEE, 0xEE, 0xEE, 0xEE, 0xEE, 0x01, 0x10, 0xEE, 0xEE, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xCC, 0xEE, 0xEE, 0x29, 0xEE, 0xEE, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x75, 0xEE, 0xEE,
    ];
    assert!(Ac4Toc::parse(&input).is_err());
}
