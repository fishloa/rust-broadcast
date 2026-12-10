//! Real-capture oracle for the Interface-2 receiver: every request FFmpeg
//! 8.1.2 made as a DASH and as an HLS Interface-2 ingest source
//! (`private/fixtures/dash/ingest-interface2/`, see its PROVENANCE.md) is
//! replayed through [`Receiver`], which must accept each one and end up
//! holding exactly the bytes FFmpeg sent last for every path.
//!
//! The recorder kept only the last body of each path; an earlier request to
//! the same path is replayed with a body of its recorded length, which the
//! later one must overwrite (§7.1.2 item 4).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use dash_runtime::ingest::interface2::receiver::{
    Admission, Receiver, ReceiverConfig, ReceiverLimits, RequestHead, StoreFull, Stored,
};
use http::Method;
use sha2::{Digest, Sha256};

const FIXTURES: &str = "dash/ingest-interface2";

struct Recorded {
    method: Method,
    path: String,
    content_type: Option<String>,
    len: usize,
    sha256: String,
}

fn capture(name: &str, who: &str) -> Option<(PathBuf, Vec<Recorded>)> {
    let log = test_fixtures::require(&format!("{FIXTURES}/{name}/requests.jsonl"), who)?;
    let dir = log.parent().expect("capture dir").to_path_buf();
    let text = std::fs::read_to_string(&log).expect("requests.jsonl");
    let requests = text
        .lines()
        .map(|line| {
            let v: serde_json::Value = serde_json::from_str(line).expect("json line");
            let headers = v["headers"].as_object().expect("headers");
            let content_type = headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                .and_then(|(_, v)| v.as_str())
                .map(str::to_owned);
            Recorded {
                method: Method::from_bytes(v["method"].as_str().expect("method").as_bytes())
                    .expect("method token"),
                path: v["path"].as_str().expect("path").to_owned(),
                content_type,
                len: usize::try_from(v["len"].as_u64().expect("len")).expect("len fits"),
                sha256: v["sha256"].as_str().expect("sha256").to_owned(),
            }
        })
        .collect();
    Some((dir, requests))
}

fn body_file(dir: &Path, path: &str) -> PathBuf {
    dir.join(format!(
        "body-{}",
        path.trim_start_matches('/').replace('/', "__")
    ))
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Replay `requests` and return the receiver and each request's outcome.
fn replay(dir: &Path, requests: &[Recorded]) -> (Receiver, Vec<Stored>) {
    let last: HashMap<&str, usize> = requests
        .iter()
        .enumerate()
        .map(|(i, r)| (r.path.as_str(), i))
        .collect();
    let limits = ReceiverLimits::for_profile(broadcast_core::Profile::Server);
    let mut rx = Receiver::new(ReceiverConfig::new("/live", limits, StoreFull::Refuse).unwrap());
    let mut outcomes = Vec::new();
    for (i, request) in requests.iter().enumerate() {
        let body = if last[request.path.as_str()] == i {
            let bytes = std::fs::read(body_file(dir, &request.path)).expect("kept body");
            assert_eq!(bytes.len(), request.len, "{}", request.path);
            assert_eq!(
                hex(&Sha256::digest(&bytes)),
                request.sha256,
                "{}",
                request.path
            );
            bytes
        } else {
            vec![0; request.len]
        };
        let mut head = RequestHead::new(&request.method, &request.path);
        if let Some(content_type) = request.content_type.as_deref() {
            head = head.with_content_type(content_type);
        }
        let admission = rx
            .admit(&head)
            .unwrap_or_else(|e| panic!("{} {} refused: {e}", request.method, request.path));
        let Admission::Store(ticket) = admission else {
            panic!("{} {} not a store", request.method, request.path);
        };
        let stored = rx
            .store(ticket, Bytes::from(body))
            .unwrap_or_else(|e| panic!("{} refused: {e}", request.path));
        outcomes.push(stored);
    }
    (rx, outcomes)
}

fn assert_holds_every_last_body(rx: &Receiver, dir: &Path, requests: &[Recorded]) {
    let mut paths: Vec<&str> = requests.iter().map(|r| r.path.as_str()).collect();
    paths.sort_unstable();
    paths.dedup();
    assert_eq!(rx.len(), paths.len());
    for path in paths {
        let sent = std::fs::read(body_file(dir, path)).expect("kept body");
        let held = rx.fetch(path).expect("held");
        assert_eq!(held.bytes().as_ref(), sent.as_slice(), "{path}");
    }
}

#[test]
fn ffmpeg_dash_interface2_session_is_accepted_and_reconstructed_byte_for_byte() {
    let who = "ffmpeg_dash_interface2_session_is_accepted_and_reconstructed_byte_for_byte";
    let Some((dir, requests)) = capture("cap-dash", who) else {
        return;
    };
    assert_eq!(requests.len(), 21);
    assert!(requests.iter().all(|r| r.content_type.is_none()));
    let (rx, outcomes) = replay(&dir, &requests);
    assert_holds_every_last_body(&rx, &dir, &requests);
    assert_eq!(
        outcomes.iter().filter(|o| o.replaced).count(),
        requests.len() - 12,
        "every re-sent manifest overwrote the one before"
    );
    let mpd = rx.fetch("/live/manifest.mpd").unwrap();
    assert_eq!(mpd.content_type(), Some("application/dash+xml"));
    assert!(!outcomes.last().unwrap().manifest_unreadable);
}

#[test]
fn ffmpeg_hls_interface2_session_is_accepted_in_order_and_reconstructed_byte_for_byte() {
    let who = "ffmpeg_hls_interface2_session_is_accepted_in_order_and_reconstructed_byte_for_byte";
    let Some((dir, requests)) = capture("cap-hls", who) else {
        return;
    };
    assert_eq!(requests.len(), 9);
    let (rx, outcomes) = replay(&dir, &requests);
    assert_holds_every_last_body(&rx, &dir, &requests);
    let last = outcomes.last().unwrap();
    assert!(!last.manifest_unreadable);
    assert!(
        last.missing_references.is_empty(),
        "FFmpeg uploads each segment before the playlist (§7.3.4)"
    );
    assert_eq!(
        rx.fetch("/live/index.m3u8").unwrap().content_type(),
        Some("application/x-mpegURL")
    );
}

#[test]
fn the_hls_capture_reordered_reports_the_segment_its_playlist_names_too_early() {
    let who = "the_hls_capture_reordered_reports_the_segment_its_playlist_names_too_early";
    let Some((dir, mut requests)) = capture("cap-hls", who) else {
        return;
    };
    let playlist = requests.pop().expect("final playlist");
    let segment = requests.pop().expect("final segment");
    assert_eq!(segment.path, "/live/index3.m4s");
    requests.push(playlist);
    requests.push(segment);
    let (rx, outcomes) = replay(&dir, &requests);
    assert_eq!(
        outcomes[outcomes.len() - 2].missing_references,
        vec!["/live/index3.m4s".to_owned()]
    );
    assert_holds_every_last_body(&rx, &dir, &requests);
}
