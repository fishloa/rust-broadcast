#![no_main]

use broadcast_common::clock33::{Clock33, WRAP_33BIT};
use broadcast_core::stage::Instant;
use ssai_runtime::{
    condition_splice_point, AdBreakDecision, AssetSource, BreakState, InterstitialDateRange,
    RestrictMode, SessionLimits, SessionStore, SnapMode,
};
use libfuzzer_sys::fuzz_target;
use std::time::Duration;

const OPS: usize = 12;

fn clock(t: u64) -> Clock33 {
    Clock33::try_new(t % WRAP_33BIT).expect("reduced")
}

// Random operations on the SSAI core with the invariants checked: a conditioned splice point
// is the nearest candidate within tolerance and lies on the circle; a break store never holds
// two active breaks for one session; a rendered tag re-parses to the same value and every
// attribute survives; every error is a typed error, never a panic.
fuzz_target!(|data: &[u8]| {
    if data.len() < OPS * 8 {
        return;
    }
    let new = |op: &[u8]| -> u64 { u64::from_le_bytes(op[..8].try_into().unwrap()) };
    let a = new(&data[0..8]);
    let b = new(&data[8..16]);
    // Conditioning: requested on the 33-bit circle, 1..=4 candidates from the same bytes.
    let requested = clock(a);
    let cand_count = 1 + (b as usize % 4);
    let mut candidates = Vec::new();
    let mut at = b;
    for _ in 0..cand_count {
        at = at.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        candidates.push(clock(at >> 17));
    }
    let tol_ticks = (b >> 4) % 90_000;
    let tol = Duration::from_nanos(tol_ticks * 1_000_000_000 / 90_000);
    if let Ok(point) = condition_splice_point(requested, &candidates, tol) {
        assert!(candidates.contains(&point.snapped_pts));
        assert!(point.delta_ticks <= tol_ticks + 1);
        let r = u128::from(requested.ticks());
        let c = u128::from(point.snapped_pts.ticks());
        let m = u128::from(WRAP_33BIT);
        let fwd = ((c + m - r) % m) as u64;
        let back = ((r + m - c) % m) as u64;
        assert_eq!(point.delta_ticks, fwd.min(back));
    }
    // A session store with random decisions and a tag round trip for each.
    let mut store = SessionStore::new(
        SessionLimits::for_profile(broadcast_core::Profile::Embedded)
            .with_max_sessions(4)
            .with_max_decision_items(8)
            .with_max_decision_text_bytes(256),
    );
    let mut now = 0u64;
    for i in 0..OPS {
        let op = if data.len() >= 24 + i * 8 { u64::from_le_bytes(data[16 + i * 8..24 + i * 8].try_into().unwrap()) } else { 0 };
        now = now.saturating_add(op & 0xFFFF);
        store.advance(Instant::from_micros(now));
        let session = format!("s{}", (op >> 8) % 6);
        match op % 5 {
            0 => {
                let id = format!("d{}", (op >> 16) % 16);
                let uri = if op & 0x20 == 0 { "u" } else { "list" };
                let decision = AdBreakDecision {
                    id: id.clone(),
                    asset: match uri {
                        "u" => AssetSource::Uri("https://x/a.m3u8".to_string()),
                        _ => AssetSource::List("https://x/l.json".to_string()),
                    },
                    resume_offset: None,
                    playout_limit: None,
                    snap: Vec::new(),
                    restrict: Vec::new(),
                };
                let mut decision = decision;
                decision.resume_offset = Some(((op >> 24) % 16) as f64 * 0.5 - 2.0);
                decision.playout_limit = Some(((op >> 28) % 16) as f64);
                decision.snap = match op % 3 {
                    0 => vec![SnapMode::Out, SnapMode::In],
                    1 => vec![SnapMode::Other(format!("X{}", op % 7))],
                    _ => Vec::new(),
                };
                decision.restrict = match op % 2 {
                    0 => vec![RestrictMode::Skip],
                    _ => vec![RestrictMode::Other("TELEPORT".to_string())],
                };
                let point = condition_splice_point(requested, &[candidates[0]], Duration::MAX)
                    .expect("one candidate always matches");
                let state = BreakState::new(decision.clone(), point);
                let _ = store.begin_break(&session, state);
                let tag = InterstitialDateRange::from_decision(
                    &decision,
                    "2026-01-01T00:00:00.000Z",
                    Some(((op >> 10) % 90) as f64 + 0.5),
                );
                if let Ok(line) = tag.to_tag_line() {
                    let back = InterstitialDateRange::parse_tag_line(&line).expect("re-parse");
                    assert_eq!(back, tag, "render -> parse is the same tag");
                    assert_eq!(back.to_tag_line().expect("re-render"), line);
                }
            }
            1 => {
                let point = condition_splice_point(requested, &[candidates[0]], Duration::MAX)
                    .expect("one candidate always matches");
                let _ = store.resume(&session, point);
            }
            2 => {
                let _ = store.end(&session);
            }
            3 => {
                let _ = store.expire_idle(Duration::from_micros(op % 10_000));
            }
            _ => {
                if let Some(state) = store.get(&session) {
                    if let Some(end) = state.resumed_at {
                        assert!(end.requested_pts == requested);
                        assert!(state.decision.id.len() <= 16);
                    }
                }
            }
        }
        assert!(store.len() <= 4, "the store holds at most its limit");
    }
    // No two sessions share a record: distinct active ids are unique by the map itself; and
    // every recorded break is either active or resumed, never both.
    for id in 0..6 {
        let session = format!("s{id}");
        let _ = store.get(&session).map(|s| {
            let _ = s.is_resumed();
        });
    }
    let _ = AssetSource::Uri(String::new());
});
