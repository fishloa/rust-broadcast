//! The log of an input's damage reports (#5173): the first report of each kind is logged at
//! once, the rest of an interval as one line with the number of each kind, and what is left when
//! the pull ends as a last line. Counting is the caller's and unchanged.

use std::collections::BTreeMap;
use std::time::Duration;

use broadcast_core::damage::{Damage, Severity};
use broadcast_core::stage::Instant;

type Kind = (&'static str, &'static str);

#[derive(Default)]
pub(crate) struct DamageLog {
    pending: BTreeMap<Kind, u64>,
    window_start: Option<Instant>,
    route: String,
    source: &'static str,
}

impl DamageLog {
    pub(crate) fn note(
        &mut self,
        route: &str,
        source: &'static str,
        program: impl std::fmt::Debug,
        damage: &Damage,
        now: Instant,
    ) {
        if self.route.is_empty() {
            self.route = route.to_string();
            self.source = source;
        }
        self.window_start.get_or_insert(now);
        let kind = (damage.kind().name(), damage.severity().name());
        if let Some(count) = self.pending.get_mut(&kind) {
            *count = count.saturating_add(1);
            return;
        }
        self.pending.insert(kind, 0);
        if damage.severity() == Severity::Degraded {
            tracing::warn!(
                route = %route,
                program = ?program,
                kind = damage.kind().name(),
                what = damage.what(),
                %damage,
                "input damage",
            );
        } else {
            tracing::info!(
                route = %route,
                program = ?program,
                kind = damage.kind().name(),
                what = damage.what(),
                %damage,
                "input damage",
            );
        }
    }

    pub(crate) fn tick(&mut self, now: Instant, interval: Duration) {
        let Some(start) = self.window_start else {
            return;
        };
        if now.saturating_duration_since(start) >= interval {
            self.summarise("interval");
            self.window_start = None;
        }
    }

    fn summarise(&mut self, when: &'static str) {
        let total: u64 = self.pending.values().sum();
        if total == 0 {
            return;
        }
        let mut kinds = String::new();
        let mut degraded = false;
        for (&(kind, severity), count) in &mut self.pending {
            if *count == 0 {
                continue;
            }
            degraded |= severity == Severity::Degraded.name();
            if !kinds.is_empty() {
                kinds.push_str(", ");
            }
            kinds.push_str(&format!("{kind} ({severity}) x{count}"));
            *count = 0;
        }
        if degraded {
            tracing::warn!(route = %self.route, source = self.source, when, total, %kinds, "input damage, more reports of kinds already logged");
        } else {
            tracing::info!(route = %self.route, source = self.source, when, total, %kinds, "input damage, more reports of kinds already logged");
        }
    }
}

impl Drop for DamageLog {
    fn drop(&mut self) {
        self.summarise("end of the pull");
    }
}
