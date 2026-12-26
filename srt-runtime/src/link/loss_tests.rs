//! Delivery over a lossy path in virtual time, both directions through the same loss.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use core::time::Duration;

use super::retransmit_tests::{
    LATENCY, RECEIVER_ID, SENDER_ID, TLPKTDROP, WINDOW, flushed, link_with,
};
use super::*;
use crate::test_support::at;

const STEP_US: u64 = 1_000;
const PAYLOAD_LEN: usize = 1_316;
const PER_MILLE: u64 = 1_000;
/// The packet type bit of the first header octet (§3).
const CONTROL_BIT: u8 = 0x80;
const ON_TIME_SLACK_US: u64 = 5_000;

struct Path {
    loss_per_mille: u64,
    /// Nothing arrives, in either direction, from the first instant to the second.
    outage_us: Option<(u64, u64)>,
    one_way_us: u64,
    latency: Duration,
    packets_per_step: u32,
    steps: u64,
    max_bw: MaxBwConfig,
}

const PATH: Path = Path {
    loss_per_mille: 0,
    outage_us: None,
    one_way_us: 10_000,
    latency: LATENCY,
    packets_per_step: 1,
    steps: 3_000,
    max_bw: MaxBwConfig::Set(125_000_000),
};

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    delivered: u32,
    /// Those delivered one latency after they were submitted, plus the way.
    on_time: u32,
    data_datagrams: u32,
    most_buffered: usize,
    /// The first packet submitted after the outage that was delivered.
    resumed_at: Option<u32>,
    send_dropped: u64,
}

fn run(path: &Path) -> Outcome {
    let mut sender = link_with(SENDER_ID, RECEIVER_ID, TLPKTDROP, path.latency, WINDOW);
    let mut receiver = link_with(RECEIVER_ID, SENDER_ID, TLPKTDROP, path.latency, WINDOW);
    sender.set_max_bw(path.max_bw);
    let mut random = 0x9E37_79B9_7F4A_7C15u64;
    let mut wire: BTreeMap<u64, Vec<(bool, Vec<u8>)>> = BTreeMap::new();
    let mut outcome = Outcome {
        delivered: 0,
        on_time: 0,
        data_datagrams: 0,
        most_buffered: 0,
        resumed_at: None,
        send_dropped: 0,
    };
    let seen = |payload: &[u8], t: u64, outcome: &mut Outcome| {
        let index = u32::from_be_bytes(payload[..4].try_into().unwrap());
        outcome.delivered += 1;
        let due = u64::from(index / path.packets_per_step) * STEP_US
            + path.one_way_us
            + micros(path.latency);
        outcome.on_time += u32::from(t <= due + ON_TIME_SLACK_US);
        if let Some((_, to)) = path.outage_us
            && u64::from(index / path.packets_per_step) * STEP_US >= to
        {
            outcome.resumed_at.get_or_insert(index);
        }
    };
    let drain_steps = 2 * (micros(path.latency) + path.one_way_us) / STEP_US;
    for step in 0..path.steps + drain_steps {
        let t = step * STEP_US;
        let now = at(t);
        if step < path.steps {
            for nth in 0..path.packets_per_step {
                if !sender.send_window_open() {
                    break;
                }
                let mut payload = alloc::vec![0u8; PAYLOAD_LEN];
                payload[..4]
                    .copy_from_slice(&(step as u32 * path.packets_per_step + nth).to_be_bytes());
                sender.send(&payload, now);
            }
        }
        for (to_receiver, datagram) in wire.remove(&t).unwrap_or_default() {
            if to_receiver {
                for payload in receiver.on_datagram(&datagram, now).payloads() {
                    seen(payload, t, &mut outcome);
                }
            } else {
                let _ = sender.on_datagram(&datagram, now);
            }
        }
        for payload in receiver.poll(now).payloads() {
            seen(payload, t, &mut outcome);
        }
        let _ = sender.poll(now);
        outcome.most_buffered = outcome.most_buffered.max(sender.buffered_count());
        let out = flushed(&mut sender, now)
            .into_iter()
            .map(|d| (true, d))
            .chain(flushed(&mut receiver, now).into_iter().map(|d| (false, d)));
        for (to_receiver, datagram) in out {
            outcome.data_datagrams += u32::from(to_receiver && datagram[0] & CONTROL_BIT == 0);
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let dark = path
                .outage_us
                .is_some_and(|(from, to)| (from..to).contains(&t));
            if dark || random % PER_MILLE < path.loss_per_mille {
                continue;
            }
            wire.entry(t + path.one_way_us)
                .or_default()
                .push((to_receiver, datagram));
        }
    }
    outcome.send_dropped = sender.counts().send_dropped;
    outcome
}

/// 1.2 times the rate the source sends at, header included.
const TIGHT: MaxBwConfig = MaxBwConfig::Set(1_600_000);

#[test]
fn a_tenth_of_the_packets_lost_is_repaired_within_a_tight_bandwidth() {
    let outcome = run(&Path {
        loss_per_mille: 100,
        max_bw: TIGHT,
        ..PATH
    });
    assert!(outcome.delivered >= 2_985, "{outcome:?}");
    assert!(outcome.most_buffered < 300, "{outcome:?}");
}

#[test]
fn a_stream_is_live_again_right_after_an_outage() {
    const BACK_AT_US: u64 = 2_500_000;
    let outcome = run(&Path {
        outage_us: Some((500_000, BACK_AT_US)),
        max_bw: TIGHT,
        ..PATH
    });
    assert_eq!(
        outcome.resumed_at,
        Some((BACK_AT_US / STEP_US) as u32),
        "{outcome:?}"
    );
    assert!(outcome.send_dropped > 0, "{outcome:?}");
    assert!(
        outcome.most_buffered <= 1_010,
        "what is held is one second of the stream: {outcome:?}"
    );
}

/// With 600 ms every ACK comes after the initial timeout; twice the round trip is longer than the
/// latency.
#[test]
fn a_long_round_trip_near_the_latency_costs_neither_time_nor_bandwidth() {
    for (one_way_ms, latency_ms) in [(300, 720), (300, 600), (300, 300), (100, 120)] {
        let outcome = run(&Path {
            one_way_us: one_way_ms * 1_000,
            latency: Duration::from_millis(latency_ms),
            max_bw: TIGHT,
            ..PATH
        });
        let sent = PATH.steps as u32;
        assert!(
            outcome.on_time * 100 >= sent * 99,
            "{one_way_ms}/{latency_ms}: {outcome:?}"
        );
        assert!(
            outcome.data_datagrams * 100 <= sent * 125,
            "{one_way_ms}/{latency_ms}: {outcome:?}"
        );
    }
}
