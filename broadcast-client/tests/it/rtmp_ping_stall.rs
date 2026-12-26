//! An RTMP play connection stalls when media stops, whatever else the server keeps sending:
//! pings, acknowledgements and commands are not progress; media bytes are, also those of a
//! message still being reassembled (#5213). Real RTMP bytes from the play peer, virtual clock.

use broadcast_client::{Event, StarveKind, Status};
use rtmp_runtime::chunk::Message;
use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use rtmp_runtime::message::ChunkSize;
use rtmp_runtime::message::{MessageTypeId, UserControl};
use test_harness::rtmp_play_peer::{PeerConfig, Seen};

use crate::support::rtmp_host::{
    RtmpHost, SEC, URL, connect_and_play, fixture_tags, peer_config, rtmp_config,
};

const FLV_VIDEO: u8 = 9;
const PEER_CHUNK: u32 = 128;
const FIRST_CHUNK_HEADER: usize = 12;
const CONTINUATION_HEADER: usize = 1;
const WARM_TAGS: usize = 20;
const SLOW_PIECES: usize = 10;
const PIECE_PERIOD: u64 = 4 * SEC;
const STALL_NOTICE: u64 = 5 * SEC;
const STALL_RECONNECT: u64 = 30 * SEC;
const START_TIMEOUT: u64 = 15 * SEC;

fn host() -> RtmpHost {
    let peer = PeerConfig {
        chunk_size_after_connect: Some(ChunkSize::new(PEER_CHUNK).unwrap()),
        ..peer_config()
    };
    RtmpHost::new(URL, rtmp_config(), peer)
}

fn statuses(h: &RtmpHost) -> Vec<Status> {
    h.events
        .iter()
        .filter_map(|e| match e {
            Event::Status(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

fn stalled(h: &RtmpHost) -> bool {
    statuses(h)
        .iter()
        .any(|s| matches!(s, Status::Stalled { .. }))
        || h.events
            .iter()
            .any(|e| matches!(e, Event::Starved(StarveKind::NoData)))
}

fn ping(h: &mut RtmpHost, at: u64) {
    h.now = at;
    let bytes = h.peer.as_mut().unwrap().ping(at as u32).unwrap();
    h.send_to_session(&bytes);
}

fn pings_answered(h: &RtmpHost) -> usize {
    h.peer
        .as_ref()
        .unwrap()
        .seen
        .iter()
        .filter(|s| matches!(s, Seen::UserControl(UserControl::PingResponse(_))))
        .count()
}

fn play_warm_up(h: &mut RtmpHost) -> (u32, Vec<u8>) {
    play_warm_up_taking(h, 2 * SLOW_PIECES * 50, usize::MAX)
}

fn play_warm_up_taking(h: &mut RtmpHost, at_least: usize, at_most: usize) -> (u32, Vec<u8>) {
    let tags = fixture_tags();
    h.now = 0;
    for (kind, ts, body) in &tags[..WARM_TAGS] {
        let bytes = h
            .peer
            .as_mut()
            .unwrap()
            .media((*kind).into(), *ts, body)
            .unwrap();
        h.send_to_session(&bytes);
    }
    assert!(!h.samples().is_empty(), "the warm-up reached Playing");
    let (_, ts, body) = tags[WARM_TAGS..]
        .iter()
        .filter(|(kind, _, body)| *kind == FLV_VIDEO && body.len() <= at_most)
        .max_by_key(|(_, _, body)| body.len())
        .unwrap();
    assert!(body.len() > at_least, "{}", body.len());
    let wire = h
        .peer
        .as_mut()
        .unwrap()
        .media(MessageTypeId::Video, *ts, body)
        .unwrap();
    (*ts, wire)
}

fn pieces(wire: &[u8]) -> Vec<&[u8]> {
    let first = FIRST_CHUNK_HEADER + PEER_CHUNK as usize;
    let later = CONTINUATION_HEADER + PEER_CHUNK as usize;
    let mut chunks = vec![&wire[..first]];
    chunks.extend(wire[first..].chunks(later));
    chunks
        .chunks(chunks.len().div_ceil(SLOW_PIECES))
        .map(|group| {
            let start = group[0].as_ptr() as usize - wire.as_ptr() as usize;
            let len = group.iter().map(|c| c.len()).sum::<usize>();
            &wire[start..start + len]
        })
        .collect()
}

#[test]
fn pings_alone_stall_a_connection_that_played() {
    let mut h = host();
    connect_and_play(&mut h);
    h.play_all();
    h.now = 0;
    for s in 1..=29 {
        ping(&mut h, s * SEC);
        if s * SEC < STALL_NOTICE {
            assert!(!stalled(&h), "{s}");
        }
        assert_eq!(h.connects.len(), 1, "{s}: not before the reconnect time");
        assert!(h.closes.is_empty(), "{s}");
    }
    assert!(stalled(&h), "the notice came at {STALL_NOTICE} us");
    assert_eq!(pings_answered(&h), 29, "every ping is still answered");
    assert!(h.wakes.contains(&STALL_NOTICE), "{:?}", h.wakes);
    assert!(h.wakes.contains(&STALL_RECONNECT), "{:?}", h.wakes);
    ping(&mut h, STALL_RECONNECT);
    assert_eq!(h.closes.len(), 1, "stalled out: closed");
    assert_eq!(h.connects.len(), 2, "and reconnected");
    assert!(statuses(&h).contains(&Status::Reconnecting { attempt: 0 }));
}

#[test]
fn the_wake_fires_the_stall_when_only_pings_arrive() {
    let mut h = host();
    connect_and_play(&mut h);
    h.play_all();
    h.now = 0;
    ping(&mut h, 3 * SEC);
    assert!(!stalled(&h));
    h.advance_to(STALL_NOTICE - 1);
    assert!(!stalled(&h));
    h.advance_to(STALL_NOTICE);
    assert!(stalled(&h), "the media stopped at 0, not at the ping");
    ping(&mut h, 29 * SEC);
    h.advance_to(STALL_RECONNECT);
    assert_eq!(h.connects.len(), 2);
}

#[test]
fn a_message_arriving_steadily_over_longer_than_the_reconnect_time_is_not_a_stall() {
    let mut h = host();
    connect_and_play(&mut h);
    let (_, wire) = play_warm_up(&mut h);
    let samples = h.samples().len();
    let parts = pieces(&wire);
    assert_eq!(parts.len(), SLOW_PIECES);
    for (i, part) in parts.iter().enumerate() {
        h.now = (i as u64 + 1) * PIECE_PERIOD;
        let (head, tail) = part.split_at(part.len() / 2);
        h.send_to_session(head);
        h.now += SEC;
        h.send_to_session(tail);
        let at = h.now + SEC;
        ping(&mut h, at);
        assert!(!stalled(&h), "piece {i}");
        assert!(h.closes.is_empty(), "piece {i}");
    }
    assert!(SLOW_PIECES as u64 * PIECE_PERIOD > STALL_RECONNECT);
    assert_eq!(h.connects.len(), 1);
    assert!(h.samples().len() > samples, "the slow message completed");
}

#[test]
fn a_partly_received_message_followed_only_by_pings_is_a_stall() {
    let mut h = host();
    connect_and_play(&mut h);
    let (_, wire) = play_warm_up(&mut h);
    let parts = pieces(&wire);
    for (i, part) in parts[..3].iter().enumerate() {
        h.now = i as u64 * SEC;
        h.send_to_session(part);
    }
    let last_growth = 2 * SEC;
    for s in 3..=31 {
        ping(&mut h, s * SEC);
        if s * SEC < last_growth + STALL_NOTICE {
            assert!(!stalled(&h), "{s}");
        } else {
            assert!(stalled(&h), "{s}");
        }
        if s * SEC < last_growth + STALL_RECONNECT {
            assert_eq!(h.connects.len(), 1, "{s}");
        }
    }
    h.advance_to(last_growth + STALL_RECONNECT);
    assert_eq!(h.closes.len(), 1);
    assert_eq!(h.connects.len(), 2);
}

#[test]
fn pings_do_not_move_the_start_timeout() {
    let mut h = host();
    connect_and_play(&mut h);
    for s in 1..15 {
        ping(&mut h, s * SEC);
        assert!(h.closes.is_empty(), "{s}");
    }
    ping(&mut h, START_TIMEOUT);
    assert_eq!(h.closes.len(), 1, "given up at the start timeout");
    assert!(statuses(&h).contains(&Status::Reconnecting { attempt: 1 }));
}

#[test]
fn media_at_a_normal_pace_never_stalls_with_pings_between() {
    let mut h = host();
    connect_and_play(&mut h);
    let tags = fixture_tags();
    for (i, (kind, ts, body)) in tags.iter().enumerate() {
        h.now = i as u64 * SEC;
        let bytes = h
            .peer
            .as_mut()
            .unwrap()
            .media((*kind).into(), *ts, body)
            .unwrap();
        h.send_to_session(&bytes);
        let at = h.now + SEC / 2;
        ping(&mut h, at);
        assert!(!stalled(&h), "{i}");
    }
    assert_eq!(h.connects.len(), 1);
}

#[test]
fn one_chunk_arriving_in_fragments_over_longer_than_the_reconnect_time_is_not_a_stall() {
    let mut h = RtmpHost::new(URL, rtmp_config(), peer_config());
    connect_and_play(&mut h);
    let (_, wire) = play_warm_up_taking(&mut h, 4 * SLOW_PIECES, 3000);
    let samples = h.samples().len();
    for (i, part) in wire.chunks(wire.len().div_ceil(SLOW_PIECES)).enumerate() {
        h.now = (i as u64 + 1) * PIECE_PERIOD;
        h.send_to_session(part);
        assert!(!stalled(&h), "fragment {i}");
        assert!(h.closes.is_empty(), "fragment {i}");
    }
    assert_eq!(h.connects.len(), 1);
    assert!(h.samples().len() > samples, "the message completed");
}

fn raw(h: &mut RtmpHost, kind: MessageTypeId, stream: u32, body: &[u8]) {
    let at = h.now as u32 / 1000;
    let bytes = h
        .peer
        .as_mut()
        .unwrap()
        .raw_message(&Message {
            chunk_stream_id: ChunkStreamId::new(7),
            timestamp: Timestamp::from_millis(at),
            message_type_id: kind,
            message_stream_id: MessageStreamId::new(stream),
            payload: body.to_vec(),
        })
        .unwrap();
    h.send_to_session(&bytes);
}

#[test]
fn media_the_session_drops_is_not_progress() {
    let cases: [(&str, MessageTypeId, u32); 3] = [
        ("Data AMF3", MessageTypeId::DataAmf3, 1),
        (
            "video on a stream that is not ours",
            MessageTypeId::Video,
            77,
        ),
        ("an unknown message type", MessageTypeId::Other(19), 1),
    ];
    for (label, kind, stream) in cases {
        let mut h = host();
        connect_and_play(&mut h);
        h.play_all();
        h.now = 0;
        for s in 1..=29 {
            h.now = s * SEC;
            raw(&mut h, kind, stream, &[0x17; 8]);
            assert_eq!(h.connects.len(), 1, "{label} {s}");
        }
        assert!(stalled(&h), "{label}: stalled long before 29 s");
        h.now = STALL_RECONNECT;
        raw(&mut h, kind, stream, &[0x17; 8]);
        assert_eq!(h.connects.len(), 2, "{label}: reconnected at 30 s");
    }
}

#[test]
fn a_reconnected_session_counts_its_media_from_zero() {
    let mut h = host();
    connect_and_play(&mut h);
    h.play_all();
    h.now = 0;
    h.advance_to(STALL_RECONNECT);
    assert_eq!(h.connects.len(), 2);
    assert!(h.peer.as_ref().is_some_and(|p| p.is_playing()));
    let tags = fixture_tags();
    let from = h.events.len();
    let base = h.now;
    for (kind, ts, body) in &tags[..WARM_TAGS] {
        let bytes = h
            .peer
            .as_mut()
            .unwrap()
            .media((*kind).into(), *ts, body)
            .unwrap();
        h.now = base;
        h.send_to_session(&bytes);
    }
    for (i, (kind, ts, body)) in tags[WARM_TAGS..WARM_TAGS + 8].iter().enumerate() {
        h.now = base + (i as u64 + 1) * 4 * SEC;
        let bytes = h
            .peer
            .as_mut()
            .unwrap()
            .media((*kind).into(), *ts, body)
            .unwrap();
        h.send_to_session(&bytes);
    }
    let stalled_again = h.events[from..].iter().any(|e| {
        matches!(
            e,
            Event::Status(Status::Stalled { .. }) | Event::Starved(StarveKind::NoData)
        )
    });
    assert!(
        !stalled_again,
        "the second connection delivered less than the first, steadily"
    );
    assert_eq!(h.connects.len(), 2);
}

#[test]
fn a_connection_that_delivered_nothing_ends_without_a_demux_error() {
    let mut h = host();
    connect_and_play(&mut h);
    h.play_all();
    h.now = 0;
    h.advance_to(STALL_RECONNECT);
    assert_eq!(h.connects.len(), 2);
    let from = h.events.len();
    h.advance_to(STALL_RECONNECT + START_TIMEOUT);
    assert_eq!(h.closes.len(), 2, "the empty attempt was given up");
    let later: Vec<Status> = h.events[from..]
        .iter()
        .filter_map(|e| match e {
            Event::Status(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert!(
        !later
            .iter()
            .any(|s| matches!(s, Status::DemuxError { .. } | Status::Live)),
        "{later:?}"
    );
    assert!(
        !statuses(&h)
            .iter()
            .any(|s| matches!(s, Status::DemuxError { .. })),
        "the first connection ended cleanly too"
    );
}
