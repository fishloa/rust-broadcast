//! Per-request inactivity deadlines: a request is stalled when `limit_us` passed since its last
//! activity (the response head or a body byte). The heap holds the deadline computed when a
//! request was armed or last re-armed; an entry whose request has been active since is re-armed
//! at its true deadline instead of expiring it.

use alloc::vec::Vec;

use broadcast_core::stage::Instant;

use crate::ConnId;

use super::deadlines::Deadlines;

#[derive(Debug)]
pub(crate) struct Inactivity {
    limit: core::time::Duration,
    deadlines: Deadlines<ConnId>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Expired {
    pub(crate) stalled: Vec<ConnId>,
    pub(crate) wakes: Vec<Instant>,
}

impl Inactivity {
    pub(crate) fn new(limit: core::time::Duration) -> Self {
        Self {
            limit: super::whole_micros(limit),
            deadlines: Deadlines::new(),
        }
    }

    /// Starts watching `conn`, last active at `now`; the instant the host must poll at by.
    pub(crate) fn arm(&mut self, conn: ConnId, now: Instant) -> Option<Instant> {
        let deadline = now.checked_add(self.limit)?;
        self.deadlines.arm(conn, deadline);
        Some(deadline)
    }

    /// The connections stalled at `now`, and the new instants to poll at for the ones still
    /// active. `last_activity` is `None` for a connection that is gone.
    pub(crate) fn expire(
        &mut self,
        now: Instant,
        last_activity: impl Fn(ConnId) -> Option<Instant>,
    ) -> Expired {
        let candidates = self
            .deadlines
            .expire(now, |conn, _| last_activity(*conn).is_some());
        let mut out = Expired::default();
        for conn in candidates {
            let Some(deadline) = last_activity(conn).and_then(|a| a.checked_add(self.limit)) else {
                continue;
            };
            if deadline <= now {
                if !out.stalled.contains(&conn) {
                    out.stalled.push(conn);
                }
            } else {
                self.deadlines.arm(conn, deadline);
                out.wakes.push(deadline);
            }
        }
        out.wakes.sort_unstable();
        out.wakes.dedup();
        out
    }

    pub(crate) fn compact(&mut self, live: impl Fn() -> Vec<(ConnId, Instant)>) {
        let limit = self.limit;
        let live = live();
        self.deadlines.compact(live.len(), || {
            live.iter()
                .filter_map(|(conn, activity)| activity.checked_add(limit).map(|d| (d, *conn)))
        });
    }

    pub(crate) fn clear(&mut self) {
        self.deadlines.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: core::time::Duration = core::time::Duration::from_micros(100);

    fn at(n: u64) -> Instant {
        Instant::from_micros(n)
    }

    #[test]
    fn a_silent_connection_stalls_at_exactly_the_limit() {
        let mut watch = Inactivity::new(LIMIT);
        watch.arm(ConnId::new(1), at(10));
        assert_eq!(watch.expire(at(109), |_| Some(at(10))), Expired::default());
        assert_eq!(
            watch.expire(at(110), |_| Some(at(10))).stalled,
            vec![ConnId::new(1)]
        );
    }

    #[test]
    fn activity_moves_the_deadline_and_asks_for_a_new_wake() {
        let mut watch = Inactivity::new(LIMIT);
        watch.arm(ConnId::new(1), at(0));
        let early = watch.expire(at(100), |_| Some(at(60)));
        assert_eq!(early.stalled, Vec::<ConnId>::new());
        assert_eq!(early.wakes, vec![at(160)]);
        assert_eq!(watch.expire(at(159), |_| Some(at(60))), Expired::default());
        assert_eq!(
            watch.expire(at(160), |_| Some(at(60))).stalled,
            vec![ConnId::new(1)]
        );
    }

    #[test]
    fn a_gone_connection_never_stalls() {
        let mut watch = Inactivity::new(LIMIT);
        watch.arm(ConnId::new(1), at(0));
        assert_eq!(watch.expire(at(1_000), |_| None), Expired::default());
    }

    #[test]
    fn connections_are_independent() {
        let mut watch = Inactivity::new(LIMIT);
        watch.arm(ConnId::new(1), at(0));
        watch.arm(ConnId::new(2), at(0));
        let out = watch.expire(at(100), |conn| {
            Some(if conn == ConnId::new(1) {
                at(0)
            } else {
                at(90)
            })
        });
        assert_eq!(out.stalled, vec![ConnId::new(1)]);
        assert_eq!(out.wakes, vec![at(190)]);
    }

    #[test]
    fn an_overflowing_deadline_is_never_armed() {
        let mut watch = Inactivity::new(LIMIT);
        assert_eq!(watch.arm(ConnId::new(1), at(u64::MAX)), None);
    }

    #[test]
    fn clear_drops_every_armed_deadline() {
        let mut watch = Inactivity::new(LIMIT);
        watch.arm(ConnId::new(1), at(0));
        watch.clear();
        assert_eq!(
            watch.expire(at(10_000), |_| Some(at(0))),
            Expired::default()
        );
        assert_eq!(watch.deadlines.len(), 0);
    }

    #[test]
    fn compact_drops_stale_entries_when_no_request_is_live() {
        let mut watch = Inactivity::new(LIMIT);
        for id in 0..1_000u32 {
            watch.arm(ConnId::new(id), at(0));
        }
        watch.compact(Vec::<(ConnId, Instant)>::new);
        assert_eq!(watch.deadlines.len(), 0);
    }
}
