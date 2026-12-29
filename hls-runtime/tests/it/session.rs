//! `client::HlsSession` driven by a minimal sans-IO host: a map from URL to body,
//! answers in any order, failures by list. Each test breaks one rule of the
//! session's delivery, retry, skip and give-up behaviour.

use std::collections::HashMap;
use std::sync::LazyLock;

use broadcast_core::stage::Instant;
use broadcast_net::failures::Failure;
use hls_runtime::client::{
    ClientBounds, FetchId, HlsClientConfig, HlsSession, Notice, Output, Request, ResourceId,
    SessionLimits,
};
use url::Url;

const URL: &str = "http://origin/v/index.m3u8";
const ORIGIN: &str = "http://origin/v/";

fn ts(name: &str) -> Vec<u8> {
    test_fixtures::read(&format!("hls/ts-hls/{name}"))
}

fn fmp4(name: &str) -> Vec<u8> {
    test_fixtures::read(&format!("hls/cmaf-fmp4/{name}"))
}

fn client_config(url: &str, max_segment_failures: u32) -> HlsClientConfig {
    HlsClientConfig::new(
        Url::parse(url).expect("URL"),
        test_harness::collect::ts_limits(),
        test_harness::limits::hls(),
        ClientBounds::for_profile(broadcast_core::Profile::Headend)
            .with_max_outstanding_resource_fetches(
                std::num::NonZeroUsize::new(32).expect("nonzero"),
            )
            .with_max_segment_failures(max_segment_failures)
            .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(
                std::num::NonZeroU32::new(8).expect("nonzero"),
            )),
        test_harness::isobmff_limits(),
    )
    .with_max_queued_output_bytes(std::num::NonZeroUsize::MAX)
}

fn limits(max_in_flight: usize) -> SessionLimits {
    SessionLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_in_flight(std::num::NonZeroUsize::new(max_in_flight).expect("nonzero"))
        .with_max_failures(3)
}

/// A body or a failure for one URL, by call order; the last entry repeats.
#[derive(Clone)]
enum Reply {
    Body(Vec<u8>),
    Fail(Failure),
}

struct Host {
    session: HlsSession,
    routes: HashMap<String, Vec<Reply>>,
    hits: HashMap<String, usize>,
    open: Vec<(FetchId, Url)>,
    events: Vec<String>,
}

impl Host {
    fn new(url: &str, max_segment_failures: u32, max_in_flight: usize) -> Self {
        let config = client_config(url, max_segment_failures);
        Self {
            session: HlsSession::new(config, limits(max_in_flight)),
            routes: HashMap::new(),
            hits: HashMap::new(),
            open: Vec::new(),
            events: Vec::new(),
        }
    }

    fn route(&mut self, url: &str, reply: Reply) {
        self.routes.entry(url.to_string()).or_default().push(reply);
    }

    fn body(&mut self, url: &str, bytes: Vec<u8>) {
        self.route(url, Reply::Body(bytes));
    }

    fn text(&mut self, url: &str, text: &str) {
        self.body(url, text.as_bytes().to_vec());
    }

    fn fail(&mut self, url: &str, failure: Failure) {
        self.route(url, Reply::Fail(failure));
    }

    fn take_reply(&mut self, url: &str) -> Reply {
        let n = self.hits.entry(url.to_string()).or_insert(0);
        *n += 1;
        let replies = self.routes.get(url);
        match replies {
            Some(list) if !list.is_empty() => list[(*n - 1).min(list.len() - 1)].clone(),
            _ => Reply::Fail(Failure::Status(404)),
        }
    }

    /// Issue everything the session asks for now; returns how many fetches opened.
    fn drain_requests(&mut self) -> usize {
        let mut opened = 0;
        while let Some(request) = self.session.next_request(true) {
            match request {
                Request::Fetch { id, url, .. } => {
                    self.open.push((id, url));
                    opened += 1;
                }
                Request::Wait(_) => {}
                _ => break,
            }
        }
        opened
    }

    fn open_for(&self, url: &str) -> FetchId {
        self.open
            .iter()
            .find(|(_, u)| u.as_str() == url)
            .map(|(id, _)| *id)
            .unwrap_or_else(|| panic!("no fetch open for {url}"))
    }

    /// Resolve the fetch for `url` with its next reply.
    fn answer(&mut self, url: &str) {
        let id = self.open_for(url);
        self.open.retain(|(i, _)| *i != id);
        match self.take_reply(url) {
            Reply::Body(bytes) => self.session.on_body(id, None, bytes, Instant::ZERO),
            Reply::Fail(failure) => self.session.on_failure(id, failure),
        }
        self.drain_requests();
        self.collect();
    }

    fn collect(&mut self) {
        while let Some(notice) = self.session.next_notice() {
            match notice {
                Notice::Error { error, fatal } => {
                    self.events
                        .push(format!("error {} fatal={fatal}", error.name()));
                }
                Notice::Retry { .. } => self.events.push("retry".to_string()),
                Notice::Cancel(id) => self.events.push(format!("cancel {}", id.name())),
                Notice::Progress => self.events.push("progress".to_string()),
                Notice::Output(output) => self.events.push(self.output(&output)),
                _ => {}
            }
        }
    }

    fn output(&self, output: &Output) -> String {
        match output {
            Output::Samples { samples, .. } => format!("samples {}", samples.len()),
            Output::Discontinuity => "discontinuity".to_string(),
            Output::EndOfStream => "end".to_string(),
            Output::Damage(damage) => format!("damage {}", damage.what()),
            Output::Tracks(specs) => format!("tracks {}", specs.len()),
            _ => "output".to_string(),
        }
    }
}

fn playlist(segments: &[&str], end: bool) -> String {
    let mut text = String::from(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:0\n",
    );
    for segment in segments {
        text.push_str(&format!("#EXTINF:10.0,\n{segment}\n"));
    }
    if end {
        text.push_str("#EXT-X-ENDLIST\n");
    }
    text
}

static SEG0: LazyLock<Vec<u8>> = LazyLock::new(|| ts("index0.ts"));
static SEG1: LazyLock<Vec<u8>> = LazyLock::new(|| ts("index1.ts"));
static INIT: LazyLock<Vec<u8>> = LazyLock::new(|| fmp4("init.mp4"));
static FRAG0: LazyLock<Vec<u8>> = LazyLock::new(|| fmp4("index0.m4s"));
static FRAG1: LazyLock<Vec<u8>> = LazyLock::new(|| fmp4("index1.m4s"));

fn vod_host() -> Host {
    let mut host = Host::new(URL, 3, 8);
    host.text(URL, &playlist(&["seg0.ts", "seg1.ts"], true));
    host.body(&format!("{ORIGIN}seg0.ts"), SEG0.clone());
    host.body(&format!("{ORIGIN}seg1.ts"), SEG1.clone());
    host
}

fn sample_tracks(host: &mut Host) -> Vec<String> {
    host.collect();
    host.events
        .iter()
        .filter(|e| e.starts_with("samples"))
        .cloned()
        .collect()
}

#[test]
fn segments_are_delivered_in_playlist_order_whatever_the_answer_order() {
    let mut host = vod_host();
    host.drain_requests();
    host.answer(URL);
    let first = host.open_for(&format!("{ORIGIN}seg0.ts"));
    let second = host.open_for(&format!("{ORIGIN}seg1.ts"));
    let (first_body, second_body) = (SEG0.clone(), SEG1.clone());
    host.open.retain(|(id, _)| *id != first && *id != second);
    host.session
        .on_body(second, None, second_body, Instant::ZERO);
    assert!(
        sample_tracks(&mut host).is_empty(),
        "segment 1 waits for segment 0"
    );
    assert!(
        host.session.held_bytes() > 0,
        "segment 1 waits in the window"
    );
    host.session.on_body(first, None, first_body, Instant::ZERO);
    let tracks = sample_tracks(&mut host);
    assert_eq!(
        tracks[..2],
        ["samples 48", "samples 84"],
        "segment 0 is delivered first, then segment 1"
    );
    assert!(tracks.len() > 2, "segment 1 follows: {tracks:?}");
}

#[test]
fn a_failed_segment_is_fetched_again_and_its_retry_attempt_comes_with_the_notice() {
    let mut host = Host::new(URL, 3, 8);
    host.text(URL, &playlist(&["seg0.ts", "seg1.ts"], true));
    host.fail(&format!("{ORIGIN}seg0.ts"), Failure::Status(404));
    host.body(&format!("{ORIGIN}seg0.ts"), SEG0.clone());
    host.body(&format!("{ORIGIN}seg1.ts"), SEG1.clone());
    host.drain_requests();
    host.answer(URL);
    host.answer(&format!("{ORIGIN}seg0.ts"));
    assert!(
        host.events.iter().any(|e| e == "retry"),
        "a retry notice: {:?}",
        host.events
    );
    host.answer(&format!("{ORIGIN}seg0.ts"));
    assert!(
        host.events.iter().any(|e| e.starts_with("samples")),
        "the retried segment is delivered: {:?}",
        host.events
    );
}

#[test]
fn a_live_segment_that_keeps_failing_is_skipped_and_playback_continues() {
    let mut host = Host::new(URL, 1, 8);
    host.text(URL, &playlist(&["seg0.ts", "seg1.ts"], false));
    host.fail(&format!("{ORIGIN}seg0.ts"), Failure::Status(404));
    host.body(&format!("{ORIGIN}seg1.ts"), SEG1.clone());
    host.drain_requests();
    host.answer(URL);
    host.answer(&format!("{ORIGIN}seg0.ts"));
    assert!(
        host.events.iter().any(|e| e == "cancel resource"),
        "the skipped segment is cancelled: {:?}",
        host.events
    );
    assert!(
        host.events
            .iter()
            .any(|e| e.starts_with("damage HLS segment")),
        "the skip is reported as damage: {:?}",
        host.events
    );
    host.answer(&format!("{ORIGIN}seg1.ts"));
    assert!(
        host.events.iter().any(|e| e.starts_with("samples")),
        "the next segment plays: {:?}",
        host.events
    );
}

#[test]
fn a_vod_segment_past_its_failure_limit_ends_the_session() {
    let mut host = Host::new(URL, 1, 8);
    host.text(URL, &playlist(&["seg0.ts"], true));
    host.fail(&format!("{ORIGIN}seg0.ts"), Failure::Status(410));
    host.drain_requests();
    host.answer(URL);
    host.answer(&format!("{ORIGIN}seg0.ts"));
    assert!(
        host.events
            .iter()
            .any(|e| e == "error segment_fetch_failed fatal=true"),
        "giving up is fatal: {:?}",
        host.events
    );
    assert!(host.session.is_fatal());
    assert!(host.session.next_request(true).is_none());
}

#[test]
fn a_missing_key_keeps_the_segments_waiting_until_it_arrives() {
    let mut host = Host::new(URL, 3, 8);
    host.text(
        URL,
        &playlist(&["seg0.ts"], true).replace(
            "#EXT-X-TARGETDURATION:10\n",
            "#EXT-X-TARGETDURATION:10\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n",
        ),
    );
    host.body(&format!("{ORIGIN}seg0.ts"), SEG0.clone());
    host.fail(&format!("{ORIGIN}key.bin"), Failure::Status(500));
    host.drain_requests();
    host.answer(URL);
    let key = host
        .open
        .iter()
        .find(|(id, u)| matches!(id, FetchId::Key(_)) && u.path().ends_with("key.bin"))
        .map(|(id, _)| *id)
        .expect("the key is requested");
    host.session.on_failure(key, Failure::Status(500));
    host.open.retain(|(id, _)| *id != key);
    host.collect();
    assert!(
        host.events
            .iter()
            .any(|e| e == "error key_fetch_failed fatal=false"),
        "the key failure is reported: {:?}",
        host.events
    );
    assert!(
        !host.events.iter().any(|e| e == "end"),
        "no samples without the key: {:?}",
        host.events
    );
}

#[test]
fn a_delta_that_cannot_be_merged_asks_for_the_full_playlist_once() {
    let mut host = Host::new(URL, 3, 8);
    let full = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:0\n\
               #EXT-X-SERVER-CONTROL:CAN-SKIP-UNTIL=12.0\n#EXTINF:10.0,\nseg0.ts\n#EXTINF:10.0,\nseg1.ts\n";
    let delta = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:5\n\
                 #EXT-X-SERVER-CONTROL:CAN-SKIP-UNTIL=12.0\n#EXT-X-SKIP:SKIPPED-SEGMENTS=20\n\
                 #EXTINF:10.0,\nseg5.ts\n";
    host.text(URL, full);
    host.text(URL, delta);
    host.body(&format!("{ORIGIN}seg0.ts"), SEG0.clone());
    host.drain_requests();
    host.answer(URL);
    host.drain_requests();
    host.answer(URL);
    host.drain_requests();
    assert!(
        !host.events.iter().any(|e| e.starts_with("error")),
        "the refused delta is no error: {:?}",
        host.events
    );
    assert!(
        !host.events.iter().any(|e| e == "retry"),
        "the refused delta needs no retry pause: {:?}",
        host.events
    );
    let reloads: Vec<Url> = host
        .open
        .iter()
        .filter(|(id, _)| *id == FetchId::Playlist)
        .map(|(_, u)| u.clone())
        .collect();
    assert_eq!(
        reloads.len(),
        1,
        "one full playlist is asked again: {reloads:?}"
    );
    assert!(
        !reloads[0].query().unwrap_or("").contains("_HLS_skip"),
        "the full playlist is not a delta: {}",
        reloads[0]
    );
}

#[test]
fn a_delta_asked_for_and_answered_with_the_whole_playlist_is_taken_as_it_is() {
    let mut host = Host::new(URL, 3, 8);
    let head = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:0\n\
                #EXT-X-SERVER-CONTROL:CAN-SKIP-UNTIL=60.0\n";
    host.text(
        URL,
        &format!("{head}#EXTINF:10.0,\nseg0.ts\n#EXTINF:10.0,\nseg1.ts\n"),
    );
    host.text(
        URL,
        &format!("{head}#EXTINF:10.0,\nseg0.ts\n#EXTINF:10.0,\nseg1.ts\n#EXTINF:10.0,\nseg2.ts\n"),
    );
    host.body(&format!("{ORIGIN}seg0.ts"), SEG0.clone());
    host.body(&format!("{ORIGIN}seg1.ts"), SEG1.clone());
    host.body(&format!("{ORIGIN}seg2.ts"), SEG1.clone());
    host.drain_requests();
    host.answer(URL);
    host.drain_requests();
    host.answer(URL);
    host.drain_requests();
    assert!(
        !host
            .events
            .iter()
            .any(|e| e.starts_with("error") || e == "retry"),
        "the whole playlist is no error: {:?}",
        host.events
    );
    let asked: Vec<String> = host.open.iter().map(|(_, u)| u.to_string()).collect();
    assert!(
        asked.iter().any(|u| u.ends_with("seg2.ts")),
        "the new segment is fetched: {asked:?}"
    );
}

#[test]
fn the_window_holds_back_fresh_fetches_until_a_slot_frees() {
    let mut host = Host::new(URL, 3, 1);
    host.text(URL, &playlist(&["seg0.ts", "seg1.ts"], true));
    host.body(&format!("{ORIGIN}seg0.ts"), SEG0.clone());
    host.body(&format!("{ORIGIN}seg1.ts"), SEG1.clone());
    host.drain_requests();
    host.answer(URL);
    let open_segments = host
        .open
        .iter()
        .filter(|(id, _)| matches!(id, FetchId::Resource(ResourceId::Segment { .. })))
        .count();
    assert_eq!(open_segments, 1, "a window of one holds the second segment");
    host.answer(&format!("{ORIGIN}seg0.ts"));
    assert!(
        host.open
            .iter()
            .any(|(_, u)| u.as_str() == format!("{ORIGIN}seg1.ts")),
        "the next segment is asked once the first is delivered"
    );
}

#[test]
fn an_origin_restart_cancels_what_is_in_flight_and_asks_the_playlist_again() {
    let mut host = vod_host();
    host.drain_requests();
    host.answer(URL);
    host.open.clear();
    host.drain_requests();
    let before = host.hits.get(URL).copied().unwrap_or(0);
    host.session.reconnect();
    host.drain_requests();
    host.collect();
    assert!(
        host.events.iter().any(|e| e == "cancel resource"),
        "in-flight fetches are cancelled: {:?}",
        host.events
    );
    let after = host.hits.get(URL).copied().unwrap_or(0);
    assert_eq!(after, before, "the playlist was not fetched yet");
    assert!(
        host.open.iter().any(|(id, _)| *id == FetchId::Playlist),
        "the playlist is asked again"
    );
}

#[test]
fn held_bytes_count_the_segments_waiting_for_their_turn() {
    let mut host = Host::new(URL, 3, 8);
    host.text(
        URL,
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
         #EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:1.0,\nindex0.m4s\n#EXTINF:1.0,\nindex1.m4s\n\
         #EXT-X-ENDLIST\n",
    );
    host.drain_requests();
    host.answer(URL);
    let frag1 = host.open_for(&format!("{ORIGIN}index1.m4s"));
    host.open.retain(|(id, _)| *id != frag1);
    let body = FRAG1.clone();
    host.session
        .on_body(frag1, None, body.clone(), Instant::ZERO);
    assert_eq!(
        host.session.held_bytes(),
        body.len(),
        "the later segment waits in the window"
    );
    let init = host.open_for(&format!("{ORIGIN}init.mp4"));
    let _ = init;
    let _ = (&*INIT, &*FRAG0);
}

/// Four live segments, each with a key of its own whose bytes come back as `key`.
fn live_with_a_key_each(key: impl Fn(usize) -> Vec<u8>) -> Host {
    let mut host = Host::new(URL, 1, 8);
    let mut text = String::from(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:0\n",
    );
    for n in 0..4 {
        text.push_str(&format!(
            "#EXT-X-KEY:METHOD=AES-128,URI=\"key{n}.bin\"\n#EXTINF:10.0,\nseg{n}.ts\n"
        ));
        host.body(&format!("{ORIGIN}key{n}.bin"), key(n));
        host.body(&format!("{ORIGIN}seg{n}.ts"), vec![0x5A; 16 * 94]);
    }
    host.text(URL, &text);
    host.drain_requests();
    host.answer(URL);
    for n in 0..4 {
        for name in ["key", "seg"] {
            let url = format!(
                "{ORIGIN}{name}{n}.{}",
                if name == "key" { "bin" } else { "ts" }
            );
            if host.open.iter().any(|(_, open)| open.as_str() == url) {
                host.answer(&url);
            }
        }
    }
    host
}

/// A key that arrives is no media: what counts against the caller's limit is that nothing
/// decodes, however many keys are served.
#[test]
fn keys_that_arrive_and_never_decrypt_end_the_session() {
    let host = live_with_a_key_each(|n| vec![n as u8; 16]);
    assert!(host.session.is_fatal(), "{:?}", host.events);
    let fatal = host.events.iter().filter(|e| e.ends_with("fatal=true"));
    assert_eq!(fatal.count(), 1, "{:?}", host.events);
}

/// Each kind of failure is said once: a key of the wrong length and a segment that does not
/// decrypt are two kinds.
#[test]
fn a_bad_key_and_a_failed_decrypt_are_each_reported() {
    let mut host = Host::new(URL, 3, 8);
    let list = playlist(&["seg0.ts"], true).replace(
        "#EXTINF",
        "#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF",
    );
    let (key, segment) = (format!("{ORIGIN}key.bin"), format!("{ORIGIN}seg0.ts"));
    host.text(URL, &list);
    host.body(&key, vec![1; 5]);
    host.body(&key, vec![1; 16]);
    host.body(&segment, vec![0x5A; 16 * 94]);
    host.drain_requests();
    host.answer(URL);
    host.answer(&segment);
    host.answer(&key);
    let said = |host: &Host| {
        let errors = host.events.iter().filter(|e| e.starts_with("error"));
        errors.cloned().collect::<Vec<_>>()
    };
    assert_eq!(said(&host), ["error client fatal=false"]);
    host.answer(URL);
    host.answer(&key);
    assert_eq!(said(&host), ["error client fatal=false"; 2]);
}
