#![no_main]

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use libfuzzer_sys::fuzz_target;
use rtsp_runtime::RtspLimits;
use rtsp_runtime::v2::{
    AcceptVersions, ClientConfig, NoAnswerReason, Probe, ProbeAction, ProbeConfig, ProbeEvent,
    ProbeOutcome,
    Router, RouterAction, RouterConfig, RouterEvent, Rtsp2Limits, Rtsp2Timings, RtspVersion,
    Security,
};
use url::Url;

const MAX_HEAD: usize = 256;
const MAX_INBOUND: usize = 1 << 10;
const MAX_REFUSALS: u32 = 5;
const SILENCE: Duration = Duration::from_secs(3);
const RESOURCE: &str = "rtsp://h/m";
const CSEQ_MARK: u8 = b'@';

// The accept router and the version probe over arbitrary bytes. Whatever arrives, cut anywhere: no
// panic, the router holds no more than its head cap, never changes the version it chose, says
// nothing after it closed, and has no deadline once it is closed or has chosen; the same transcript
// and the same outcome however the bytes are cut.

#[derive(Debug, PartialEq, Eq)]
struct Transcript {
    events: Vec<String>,
    forwarded: Vec<u8>,
    writes: Vec<Vec<u8>>,
    closed: bool,
}

fn limits() -> RtspLimits {
    RtspLimits::for_profile(Profile::Device)
        .with_max_head_bytes(MAX_HEAD)
        .with_max_message_bytes(MAX_INBOUND)
        .with_max_inbound_bytes(MAX_INBOUND)
}

fn route(accept: AcceptVersions, piece: usize, data: &[u8]) -> Transcript {
    let start = Instant::from_millis(1);
    let mut router = Router::new(
        RouterConfig::new(accept, limits()),
        SILENCE,
        MAX_REFUSALS,
        start,
    );
    let mut transcript = Transcript {
        events: Vec::new(),
        forwarded: Vec::new(),
        writes: Vec::new(),
        closed: false,
    };
    let mut chosen = None;
    for bytes in data.chunks(piece) {
        let was_closed = router.is_closed();
        let result = router.on_data(bytes, start);
        assert_eq!(result.is_err(), was_closed);
        let held = router.buffered();
        match router.version() {
            None => assert!(held <= MAX_HEAD),
            Some(RtspVersion::V1) => assert!(held <= MAX_INBOUND),
            Some(_) => assert_eq!(held, 0),
        }
        while let Some(event) = router.next_event() {
            assert!(!was_closed);
            match event {
                RouterEvent::Rtsp2Bytes(bytes) => transcript.forwarded.extend_from_slice(&bytes),
                other => transcript.events.push(format!("{other:?}")),
            }
        }
        while let Some(action) = router.poll(start) {
            match action {
                RouterAction::Send(bytes) => transcript.writes.push(bytes.into_bytes()),
                _ => transcript.closed = true,
            }
        }
        if let Some(version) = router.version() {
            assert_eq!(*chosen.get_or_insert(version), version);
            assert_eq!(router.next_deadline(), None);
        }
        if router.is_closed() {
            assert_eq!(router.next_deadline(), None);
            assert_eq!(held, 0);
        }
    }
    if let Some(due) = router.next_deadline() {
        router.on_deadline(due);
        assert!(router.is_closed());
        assert_eq!(router.next_deadline(), None);
    }
    transcript
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    V2(u16),
    V1(u16, u32, Vec<u8>),
    NoAnswer(NoAnswerReason),
    Undecided,
}

fn probe(piece: usize, data: &[u8]) -> Verdict {
    let url = Url::parse(RESOURCE).expect("a url");
    let timings = Rtsp2Timings::rfc7826();
    let client = ClientConfig::new(&url, Rtsp2Limits::for_profile(Profile::Device), timings)
        .expect("a config");
    let config = ProbeConfig::new(client, url, Security::Plain, limits());
    let start = Instant::from_millis(1);
    let mut probe = Probe::new(config, SILENCE, start).expect("a probe");
    let mut cseq = String::new();
    while let Some(action) = probe.poll(start) {
        if let ProbeAction::Send(bytes) = action {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let line = text.lines().find(|line| line.starts_with("CSeq:"));
            cseq = line
                .map(|line| line[5..].trim().to_owned())
                .unwrap_or_default();
        }
    }
    let mut wire = Vec::new();
    for &byte in data {
        if byte == CSEQ_MARK {
            wire.extend_from_slice(cseq.as_bytes());
        } else {
            wire.push(byte);
        }
    }
    let mut chunks = wire.chunks(piece);
    let mut outcome = None;
    for bytes in chunks.by_ref() {
        if probe.on_data(bytes, start).is_err() {
            break;
        }
        if let Some(ProbeEvent::Outcome(got)) = probe.next_event() {
            outcome = Some(*got);
            break;
        }
    }
    let unfed: Vec<u8> = chunks.flatten().copied().collect();
    let verdict = match outcome {
        Some(ProbeOutcome::V2 { options, .. }) => Verdict::V2(options.status().code()),
        Some(ProbeOutcome::V1 {
            status,
            next_cseq,
            mut leftover,
            ..
        }) => {
            leftover.extend_from_slice(&unfed);
            Verdict::V1(status.code(), next_cseq, leftover)
        }
        Some(ProbeOutcome::NoAnswer(reason)) => Verdict::NoAnswer(reason),
        Some(_) | None => {
            if let Some(due) = probe.next_deadline() {
                probe.on_deadline(due);
                assert!(matches!(probe.next_event(), Some(ProbeEvent::Outcome(_))));
            }
            Verdict::Undecided
        }
    };
    while probe.poll(start).is_some() {}
    assert!(probe.on_data(data, start).is_err());
    probe.on_closed(start);
    assert!(probe.next_event().is_none() && probe.poll(start).is_none());
    verdict
}

fuzz_target!(|data: &[u8]| {
    let Some((&flags, data)) = data.split_first() else {
        return;
    };
    let piece = usize::from(flags >> 3) + 1;
    if flags & 4 != 0 {
        let whole = probe(usize::MAX, data);
        let pieces = probe(piece, data);
        assert_eq!(whole, pieces);
        return;
    }
    let accept = match flags & 3 {
        1 => AcceptVersions::only(RtspVersion::V1),
        2 => AcceptVersions::only(RtspVersion::V2),
        _ => AcceptVersions::both(),
    };
    assert_eq!(route(accept, usize::MAX, data), route(accept, piece, data));
});
