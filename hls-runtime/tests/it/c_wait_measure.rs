//! C gate (issue #5294): after a changed playlist the client waits at least the
//! duration of the last segment (RFC 8216bis §6.3.4). The scripted live origin
//! counts playlist requests over ten minutes and stalls across random origins.

use hls_runtime::client::{Action, HlsClient, HlsClientConfig};
use url::Url;

const URL: &str = "http://origin/live/media.m3u8";

fn client() -> HlsClient {
    HlsClient::new(
        HlsClientConfig::new(
            Url::parse(URL).expect("URL"),
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds(),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    )
}

/// A window of `WINDOW` whole segments of `seg_ms` milliseconds each, ending at
/// the segment with sequence number `available` (0: nothing published), starting
/// at sequence number 1.
fn window(available: u64, window_len: u64, seg_ms: u64) -> String {
    let first = available.saturating_sub(window_len - 1).max(1);
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{}\n",
        seg_ms / 1000,
        first - 1
    );
    for msn in first..=available {
        text.push_str(&format!(
            "#EXTINF:{:.3},\nseg{msn}.ts\n",
            seg_ms as f64 / 1000.0
        ));
    }
    text
}

struct Script {
    /// Time to publish segment `n` (ms from start), for n = 1, 2, ...
    publish_ms: Vec<u64>,
    /// Playlist request delay (ms) for request `k`, chosen by the script.
    delays_ms: Vec<u64>,
    seg_ms: u64,
    window_len: u64,
    total_ms: u64,
}

/// Drive the client on the caller's simulated clock. Returns (playlist
/// requests, stalls): a stall is a moment when the segment due for playback has
/// not yet been delivered.
fn simulate(script: &Script) -> (u64, u64) {
    let mut client = client();
    let mut now_ms: u64 = 0;
    let mut requests: u64 = 0;
    let mut stalls: u64 = 0;
    let mut request_at: Option<u64> = None;
    let mut delivered: std::collections::BTreeSet<u64> = Default::default();
    let mut to_play: u64 = 0;
    let mut hold_until: Option<u64> = None;
    drain(
        &mut client,
        &mut requests,
        &mut delivered,
        &mut hold_until,
        now_ms,
        &mut request_at,
    );
    while now_ms <= script.total_ms {
        let available = script
            .publish_ms
            .iter()
            .take_while(|t| **t <= now_ms)
            .count() as u64;
        // Reply to the in-flight playlist request once its delay passed.
        if let Some(at) = request_at {
            let k = requests.saturating_sub(1);
            let delay = script.delays_ms.get(k as usize).copied().unwrap_or(0);
            if now_ms >= at.saturating_add(delay) {
                request_at = None;
                let body = window(available, script.window_len, script.seg_ms);
                let _ = client.on_playlist_at(
                    body.as_bytes(),
                    broadcast_core::stage::Instant::from_millis(now_ms),
                );
                drain(
                    &mut client,
                    &mut requests,
                    &mut delivered,
                    &mut hold_until,
                    now_ms,
                    &mut request_at,
                );
            }
        }
        // A held wait that expires lets the client reload.
        if hold_until.is_some_and(|until| now_ms >= until) {
            hold_until = None;
            drain(
                &mut client,
                &mut requests,
                &mut delivered,
                &mut hold_until,
                now_ms,
                &mut request_at,
            );
        }
        // Playback: the playhead starts at the client's join and moves one
        // segment per seg_ms; a stall is a segment boundary the playhead
        // reaches before the client has delivered that segment.
        let origin_due = now_ms / script.seg_ms + 1;
        if to_play == 0 && !delivered.is_empty() {
            to_play = *delivered.iter().next().unwrap_or(&1);
        }
        while to_play > 0 && to_play < origin_due.saturating_sub(0) {
            if !delivered.contains(&to_play) {
                stalls += 1;
            }
            to_play += 1;
        }
        // Jump to the next event: a publish, a reply, a hold's end or the next
        // playback boundary. Nothing happens between them.
        let mut next = u64::MAX;
        if let Some(&t) = script.publish_ms.iter().find(|t| **t > now_ms) {
            next = next.min(t);
        }
        if let Some(at) = request_at {
            let k = requests.saturating_sub(1);
            let delay = script.delays_ms.get(k as usize).copied().unwrap_or(0);
            next = next.min(at.saturating_add(delay));
        }
        if let Some(h) = hold_until {
            next = next.min(h);
        }
        if origin_due * script.seg_ms > now_ms {
            next = next.min(origin_due * script.seg_ms);
        }
        now_ms = next.max(now_ms + 1);
    }
    (requests, stalls)
}

fn drain(
    client: &mut HlsClient,
    requests: &mut u64,
    delivered: &mut std::collections::BTreeSet<u64>,
    hold_until: &mut Option<u64>,
    now_ms: u64,
    in_flight: &mut Option<u64>,
) {
    if hold_until.is_some_and(|until| now_ms < until) {
        return;
    }
    *hold_until = None;
    while let Some(action) = client.poll() {
        match action {
            Action::FetchPlaylist(_) if in_flight.is_none() => {
                *requests += 1;
                *in_flight = Some(now_ms);
            }
            Action::FetchPlaylist(_) => {}
            Action::Wait(wait) => {
                *hold_until = Some(now_ms + wait.as_millis() as u64);
                return;
            }
            Action::FetchResource {
                id: hls_runtime::client::ResourceId::Segment { msn },
                ..
            } => {
                delivered.insert(msn.value());
            }
            _ => {}
        }
    }
}

fn fixed_script(total_ms: u64) -> Script {
    let seg_ms = 2000u64;
    let mut publish_ms = Vec::new();
    let mut t = seg_ms;
    while t <= total_ms {
        publish_ms.push(t);
        t += seg_ms;
    }
    Script {
        publish_ms,
        delays_ms: vec![50; 100_000],
        seg_ms,
        window_len: 6,
        total_ms,
    }
}

#[test]
fn c_ten_minute_requests_and_no_stalls() {
    let (requests, stalls) = simulate(&fixed_script(600_000));
    assert_eq!(stalls, 0, "no stall in ten minutes of 2 s segments");
    assert!(
        requests <= 310,
        "after a changed playlist the client waits at least the last segment (was ~600 requests), got {requests}"
    );
}

/// A tiny deterministic PRNG (xorshift64*) so the 1000 origins are reproducible.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }
}

/// One of 1000 random live origins: segment duration 1..=6 s, playlist
/// response delay 0..=1500 ms, publish jitter -300..=300 ms, a late (delayed)
/// playlist now and then.
fn random_script(seed: u64) -> Script {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let seg_ms = rng.range(1000, 6000);
    let total_ms = rng.range(10_000, 30_000);
    let jitter = rng.range(0, 600) as i64 - 300;
    let mut publish_ms = Vec::new();
    let mut t: i64 = seg_ms as i64 + jitter;
    while t <= total_ms as i64 {
        publish_ms.push(t.max(1) as u64);
        t += seg_ms as i64 + jitter;
    }
    let count = publish_ms.len() as u64 + 4;
    let mut delays_ms = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let roll = rng.range(0, 99);
        let d = if roll < 3 {
            rng.range(2000, 4000) // late playlist
        } else {
            rng.range(0, 1500)
        };
        delays_ms.push(d);
    }
    Script {
        publish_ms,
        delays_ms,
        seg_ms,
        window_len: rng.range(4, 12),
        total_ms,
    }
}

#[test]
fn c_random_origins_do_not_stall() {
    let mut stalls = 0u64;
    for seed in 1..=1000 {
        let (_, s) = simulate(&random_script(seed));
        stalls += s;
    }
    assert_eq!(stalls, 0, "stalls across 1000 random live origins");
}

#[test]
fn c_slow_origin_is_counted_as_stalling() {
    let mut script = fixed_script(120_000);
    script.delays_ms = vec![9000; 100_000];
    let (_, stalls) = simulate(&script);
    assert!(stalls > 0, "a slow origin stalls in this model");
}
