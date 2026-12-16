#![cfg(feature = "link")]

use broadcast_core::stage::Instant;
use srt_runtime::arq::Receiver;
use srt_runtime::link::DeliveredItem;

#[path = "support/link.rs"]
mod link_support;

#[global_allocator]
static CAP: test_alloc::ThreadCapped<CAP_BYTES> = test_alloc::ThreadCapped::new();

const CAP_BYTES: usize = 64 * 1024 * 1024;
const WINDOW: u32 = 8192;

#[test]
fn a_half_space_sequence_gap_is_ignored_not_enumerated() {
    let mut receiver = Receiver::new(
        0xBBBB,
        0,
        WINDOW,
        1500,
        srt_runtime::arq::ArqBounds::for_profile(broadcast_core::Profile::Headend).receiver,
    );
    let _ = receiver.feed_data(4, Instant::ZERO);
    assert_eq!(receiver.loss_list_len(), 4);

    let out = receiver.feed_data(1 << 30, Instant::ZERO);
    assert!(out.out_of_window);
    assert!(out.delivered.is_empty() && out.nak.is_none());
    assert_eq!(receiver.loss_list_len(), 4);
    assert_eq!(receiver.ack_point(), 0);
    assert!(test_alloc::ThreadCapped::<CAP_BYTES>::peak() < CAP_BYTES / 2);
}

#[test]
fn wrapped_sequence_gap_is_bounded_through_the_link() {
    let mut link = link_support::link(link_support::connect());
    for seq_number in [1 << 30, 4, 1 << 30, 4, 0] {
        let packet = link_support::datagram(seq_number);
        let delivered = link.on_datagram(&packet, Instant::from_micros(1000));
        assert!(
            !delivered
                .items()
                .iter()
                .any(|item| matches!(item, DeliveredItem::Refused(_))),
            "hostile sequence must not force an unbounded loss list"
        );
    }
    assert!(
        link.counts().lost <= u64::from(link_support::FLOW_WINDOW),
        "loss list must stay inside the flow window"
    );
    assert!(test_alloc::ThreadCapped::<CAP_BYTES>::peak() < CAP_BYTES / 2);
}
