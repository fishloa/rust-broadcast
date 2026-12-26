//! A day of live playback holds no more than its first minutes: what the client keeps does not
//! grow with the fragments played.
//!
//! One `#[test]` in this binary: [`ProcessPeak`] is process-global, so a sibling test would
//! pollute the measurement.

use std::time::Duration;

use broadcast_core::stage::Instant;
use smooth_runtime::{Action, Output, SmoothClient, SmoothClientConfig, SmoothTuning};
use test_harness::smooth_live::{self, AUDIO, TICKS_PER_SECOND};

#[global_allocator]
static ALLOC: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

const SECOND: u64 = 1_000_000;
const CHUNK_S: u64 = 40;
const WINDOW: u64 = 4;
const FIRST_EDGE: u64 = 100;
const HOUR_S: u64 = 3_600;
const DAY_S: u64 = 24 * HOUR_S;

struct Player {
    client: SmoothClient,
    now: u64,
    fragments: u64,
}

impl Player {
    fn new() -> Self {
        let profile = broadcast_core::Profile::Server;
        let refresh = Duration::from_secs(CHUNK_S);
        let config = SmoothClientConfig::new(
            "http://origin.test/Manifest",
            isobmff::Limits::for_profile(profile),
            SmoothTuning::for_profile(profile)
                .with_refresh_min(refresh)
                .with_refresh_max(refresh),
        );
        Self {
            client: SmoothClient::new(config),
            now: 0,
            fragments: 0,
        }
    }

    fn serve(&mut self, action: Action) {
        let at = Instant::from_micros(self.now);
        match action {
            Action::FetchManifest { id, .. } => {
                let edge = FIRST_EDGE + self.now / SECOND / CHUNK_S;
                let lists = [edge - WINDOW..edge, edge - WINDOW..edge];
                let body = smooth_live::manifest(&lists, [CHUNK_S; 2], true);
                self.client.on_manifest(id, &body, at);
            }
            Action::FetchFragment {
                id, stream, start, ..
            } => {
                assert_eq!(start % (CHUNK_S * TICKS_PER_SECOND), 0);
                assert!(stream.get() <= AUDIO);
                self.fragments += 1;
                let body = smooth_live::fragment(stream.get(), start);
                self.client.on_fragment(id, &body, at);
            }
            _ => panic!("unexpected action"),
        }
    }

    fn play_until(&mut self, second: u64) {
        while self.now < second * SECOND {
            while let Some(action) = self.client.poll(Instant::from_micros(self.now)) {
                self.serve(action);
            }
            while let Some(output) = self.client.next_output() {
                assert!(
                    !matches!(
                        output,
                        Output::Damage(_) | Output::Fatal(_) | Output::Dropped(_)
                    ),
                    "{output:?} after {} fragments",
                    self.fragments
                );
            }
            let next = self.client.next_deadline().expect("live goes on");
            self.now = next.as_micros().max(self.now + 1);
        }
    }
}

#[test]
fn what_a_live_session_holds_does_not_grow_with_the_time_played() {
    let before = ALLOC.live();
    let mut player = Player::new();
    player.play_until(HOUR_S / 4);
    let early = ALLOC.live() - before;
    player.play_until(DAY_S);
    let late = ALLOC.live() - before;
    println!(
        "{early} bytes after a quarter of an hour, {late} after {} fragments",
        player.fragments
    );
    assert!(player.fragments > 2 * (DAY_S / CHUNK_S - WINDOW));
    assert!(late < early + early / 4, "{early} bytes grew to {late}");
}
