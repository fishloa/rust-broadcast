//! The log of callers an SRT listener refused over encryption: the first for
//! each reason at once, then one line for each reason and interval with the
//! number since. A refused caller tries again for as long as it runs.

use std::convert::Infallible;

use srt_runtime::io::ListenerRefusals;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::defaults::REFUSED_CALLER_LOG_INTERVAL;

struct Reason {
    text: &'static str,
    count: fn(&ListenerRefusals) -> u64,
    logged: u64,
}

pub(crate) struct SrtRefusalLog {
    route: String,
    refusals: watch::Receiver<ListenerRefusals>,
    reasons: Vec<Reason>,
    next_summary: Instant,
}

impl SrtRefusalLog {
    pub(crate) fn new(
        route: String,
        encrypted: bool,
        refusals: watch::Receiver<ListenerRefusals>,
    ) -> Self {
        let reason = |text, count| Reason {
            text,
            count,
            logged: 0,
        };
        let unsecure = if encrypted {
            "the caller does not encrypt; this listener takes only callers with its passphrase"
        } else {
            "the caller encrypts; this listener has no passphrase"
        };
        Self {
            route,
            refusals,
            reasons: vec![
                reason(unsecure, |refusals| refusals.unsecure),
                reason("the caller has another passphrase", |refusals| {
                    refusals.mismatched
                }),
                reason(
                    "no answer: too many wrong passphrases from this address",
                    |refusals| refusals.unanswered,
                ),
            ],
            next_summary: Instant::now() + REFUSED_CALLER_LOG_INTERVAL,
        }
    }

    /// Log what the listener refuses, for as long as it is polled.
    pub(crate) async fn run(&mut self) -> Infallible {
        loop {
            self.report(false);
            let unsaid = {
                let seen = self.refusals.borrow();
                self.reasons.iter().any(|r| (r.count)(&seen) > r.logged)
            };
            tokio::select! {
                changed = self.refusals.changed() => if changed.is_err() {
                    std::future::pending::<()>().await;
                },
                () = tokio::time::sleep_until(self.next_summary), if unsaid => self.report(true),
            }
        }
    }

    fn report(&mut self, summary: bool) {
        let seen = *self.refusals.borrow_and_update();
        for reason in &mut self.reasons {
            let count = (reason.count)(&seen);
            if count > reason.logged && (summary || reason.logged == 0) {
                tracing::warn!(
                    route = %self.route,
                    last_peer = seen.last_peer.map(tracing::field::display),
                    reason = reason.text,
                    count = count - reason.logged,
                    "SRT listener refused callers"
                );
                reason.logged = count;
            }
        }
        if summary {
            self.next_summary = Instant::now() + REFUSED_CALLER_LOG_INTERVAL;
        }
    }
}

impl Drop for SrtRefusalLog {
    fn drop(&mut self) {
        self.report(true);
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use crate::source::damage_log_tests::capture;

    #[tokio::test(start_paused = true)]
    async fn a_flood_of_refusals_is_one_line_for_each_reason_and_interval() {
        const INTERVALS: usize = 3;
        let (log, _guard) = capture();
        let (told, refusals) = watch::channel(ListenerRefusals::default());
        let mut refused = SrtRefusalLog::new("cam".to_string(), true, refusals);
        let flood = async {
            for _ in 0..INTERVALS * 100 {
                tokio::time::sleep(REFUSED_CALLER_LOG_INTERVAL / 100).await;
                told.send_modify(|refusals| {
                    refusals.unsecure += 10;
                    refusals.mismatched += 1;
                    refusals.last_peer = "192.0.2.7:9".parse().ok();
                });
            }
        };
        tokio::select! {
            () = flood => {}
            never = refused.run() => match never {},
        }
        drop(refused);
        let lines = log.all_lines();
        assert!(
            (2 * INTERVALS..=2 * (INTERVALS + 2)).contains(&lines.len()),
            "{lines:?}"
        );
        assert!(lines.iter().all(|line| line.contains("192.0.2.7:9")));
        let count = |reason: &str| -> u64 {
            lines
                .iter()
                .filter(|line| line.contains(reason))
                .filter_map(|line| {
                    line.split("count=")
                        .nth(1)?
                        .split(' ')
                        .next()?
                        .parse::<u64>()
                        .ok()
                })
                .sum::<u64>()
        };
        assert_eq!(count("does not encrypt"), 3000);
        assert_eq!(count("another passphrase"), 300);
    }
}
