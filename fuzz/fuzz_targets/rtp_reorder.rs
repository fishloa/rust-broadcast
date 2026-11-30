#![no_main]

use libfuzzer_sys::fuzz_target;
use rtp_packet::ReorderBuffer;

const MAX_HELD: usize = 16;

fuzz_target!(|data: &[u8]| {
    let mut chunks = data.chunks_exact(2);
    let Some(start) = chunks.next() else {
        return;
    };
    let mut buffer: ReorderBuffer<u16> = ReorderBuffer::new();
    buffer.restart(u16::from_be_bytes([start[0], start[1]]));
    let mut previous_ext = buffer.expected_ext();
    for chunk in chunks {
        let seq = u16::from_be_bytes([chunk[0], chunk[1]]);
        let distance = buffer.distance(seq);
        if distance == 0 {
            buffer.advance();
            buffer.drain(|_| {});
        } else if distance > 0 && !buffer.holds(distance) {
            buffer.hold(distance, seq);
            if buffer.held_len() > MAX_HELD
                && let Some((first, _)) = buffer.first_held()
            {
                let skipped = buffer.skip_to(first);
                assert_eq!(skipped.lost(), skipped.to_ext - skipped.from_ext);
                buffer.drain(|_| {});
            }
        }
        assert!(buffer.expected_ext() >= previous_ext);
        previous_ext = buffer.expected_ext();
        assert!(buffer.held_len() <= MAX_HELD + 1);
    }
});
