//! `ac4_toc()` on the real AC-4 elementary stream `fixtures/ts/ac4/ac4-channel.ac4`
//! (ETSI TS 103 190-2 V1.3.1 §6.2.1; sync frames per TS 103 190-1 Annex G).

use broadcast_bitstream::ac4_syncframe::split_syncframes;
use broadcast_bitstream::ac4_toc::Ac4Toc;

#[test]
fn every_sync_frame_in_the_real_stream_has_a_parseable_toc() {
    let es = test_fixtures::read("ts/ac4/ac4-channel.ac4");
    let frames = split_syncframes(&es);
    assert_eq!(frames.len(), 88, "the committed stream's sync frames");
    for (i, frame) in frames.iter().enumerate() {
        let toc = Ac4Toc::parse(frame.raw_frame())
            .unwrap_or_else(|e| panic!("frame {i}: {e}"));
        assert_eq!(toc.header().bitstream_version(), 2, "frame {i}");
        assert_eq!(toc.header().fs_index(), 0, "frame {i}");
        assert_eq!(toc.header().frame_rate_index(), 13, "frame {i}");
        assert_eq!(toc.header().sequence_counter(), i as u16, "frame {i}");
        assert_eq!(toc.presentations().len(), 1, "frame {i}");
    }
}
