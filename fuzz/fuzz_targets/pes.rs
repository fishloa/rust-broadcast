#![no_main]

use broadcast_common::clock33::{Clock33, WRAP_33BIT};
use broadcast_core::Serialize;
use libfuzzer_sys::fuzz_target;
use mpeg_pes::{PesHeader, PesLength, PesPacket, Pts, StreamId};

fuzz_target!(|data: &[u8]| {
    let _ = mpeg_pes::PesPacket::parse(data);
    let Ok(packet) = PesPacket::parse(data) else {
        return;
    };
    let Ok(written) = packet.try_to_bytes() else {
        // Only the unbounded form on a stream the MPEG-2 systems layer does
        // not define it for is refused; a video packet always writes.
        assert_eq!(packet.length, PesLength::Unbounded);
        assert!(!packet.stream_id.is_video());
        return;
    };
    assert_eq!(written.len(), packet.serialized_len());
    let back = PesPacket::parse(&written).expect("own output parses");
    assert_eq!(back.stream_id, packet.stream_id, "stream_id");
    assert_eq!(back.length, packet.length, "length form");
    assert_eq!(back.payload, packet.payload, "payload");
    assert_eq!(
        back.try_to_bytes().expect("re-serializes"),
        written,
        "serialize -> parse -> serialize"
    );

    // A caller-built packet round-trips too, in both length forms.
    let payload = &data[data.len().min(6)..];
    let stamp = Clock33::from_ticks_wrapping(data.len() as u64 * (WRAP_33BIT / 64 + 1));
    for stream_id in [StreamId::new(0xE0), StreamId::new(0xC0)] {
        let mut built = PesPacket::new(stream_id, payload);
        let mut header = PesHeader::new();
        header.pts = Some(Pts::from(stamp));
        built.header = Some(header);
        if stream_id.is_video() {
            built.set_unbounded_length();
        }
        let bytes = match built.try_to_bytes() {
            Ok(bytes) => bytes,
            Err(mpeg_pes::Error::FieldOverflow(overflow)) => {
                assert!(!stream_id.is_video(), "a video packet always writes");
                assert_eq!(overflow.field, "PES_packet_length");
                assert!(
                    overflow.value > overflow.max,
                    "refused only when it cannot fit"
                );
                continue;
            }
            Err(other) => panic!("a built packet writes: {other}"),
        };
        assert_eq!(
            PesPacket::parse(&bytes).expect("own output parses").payload,
            payload
        );
    }
});
