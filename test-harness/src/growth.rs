use std::hint::black_box;
use std::time::Duration;

pub const SIZE_RATIO: usize = 16;
pub const RATIO_LIMIT: u32 = 40;
pub const ATTEMPTS: usize = 3;
pub const SMALL_SAMPLES: usize = 3;
pub const LARGE_SAMPLES: usize = 2;
pub const MIN_SMALL_TIME: Duration = Duration::from_millis(1);
pub const MAX_DOUBLINGS: u32 = 12;

/// CPU time of the calling thread: a preempted thread on a busy machine does not count the time
/// it waited, which would inflate the long run more than the short one.
fn thread_cpu_time() -> Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(now.tv_sec.unsigned_abs(), now.tv_nsec.unsigned_abs() as u32)
}

fn timed<S>(size: usize, setup: &mut impl FnMut(usize) -> S, work: &mut impl FnMut(S)) -> Duration {
    let input = setup(size);
    let started = thread_cpu_time();
    work(black_box(input));
    thread_cpu_time().saturating_sub(started)
}

fn best<S>(
    size: usize,
    samples: usize,
    good_enough: Duration,
    setup: &mut impl FnMut(usize) -> S,
    work: &mut impl FnMut(S),
) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..samples {
        best = best.min(timed(size, setup, work));
        if best < good_enough {
            break;
        }
    }
    best
}

/// Passes once one measurement pair at sizes `SIZE_RATIO` apart grows by less than
/// `RATIO_LIMIT`; linear work gives about 16 and quadratic about 256. Only `work` is timed, in CPU
/// time of the calling thread, so the work must run on that thread. Work that stays under
/// `MIN_SMALL_TIME` at the largest small size is taken as that long: a ratio of two times too
/// short to measure says nothing about growth.
pub fn assert_linear<S>(
    what: &str,
    small: usize,
    mut setup: impl FnMut(usize) -> S,
    mut work: impl FnMut(S),
) {
    let mut small = small.max(1);
    for _ in 0..MAX_DOUBLINGS {
        if timed(small, &mut setup, &mut work) >= MIN_SMALL_TIME {
            break;
        }
        small = small.saturating_mul(2);
    }
    let large = small.saturating_mul(SIZE_RATIO);
    let mut ratios = Vec::new();
    for _ in 0..ATTEMPTS {
        let t_small =
            best(small, SMALL_SAMPLES, Duration::ZERO, &mut setup, &mut work).max(MIN_SMALL_TIME);
        let t_large = best(
            large,
            LARGE_SAMPLES,
            t_small * RATIO_LIMIT,
            &mut setup,
            &mut work,
        );
        let ratio = t_large.as_secs_f64() / t_small.as_secs_f64();
        if t_large < t_small * RATIO_LIMIT {
            return;
        }
        ratios.push(ratio);
    }
    panic!(
        "{what}: work is not linear: size {small} -> {large} ({SIZE_RATIO}x) grew by {ratios:.1?} \
         (limit {RATIO_LIMIT}x) in {ATTEMPTS} attempts"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(n: usize) -> Vec<u64> {
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x
            })
            .collect()
    }

    #[test]
    fn linear_work_passes() {
        assert_linear("sum", 1000, data, |v| {
            black_box(v.iter().fold(0u64, |a, b| a.wrapping_add(*b)));
        });
    }

    #[test]
    fn n_log_n_work_passes() {
        assert_linear("sort", 1000, data, |mut v| {
            v.sort_unstable();
            black_box(v);
        });
    }

    /// Work that does not depend on its size, over an input that is freed inside the measurement:
    /// freeing 16 times the memory took 56 times as long on a CI machine.
    #[test]
    fn work_too_short_to_measure_passes() {
        let calls = core::cell::Cell::new(0u32);
        assert_linear(
            "refused at once",
            1250,
            |n| n,
            |n| {
                calls.set(calls.get() + 1);
                let started = thread_cpu_time();
                let spin = Duration::from_nanos(if n > 1250 << MAX_DOUBLINGS {
                    900_000
                } else {
                    10_000
                });
                while thread_cpu_time().saturating_sub(started) < spin {}
            },
        );
        assert!(calls.get() > MAX_DOUBLINGS);
    }

    #[test]
    #[should_panic(expected = "not linear")]
    fn quadratic_work_fails() {
        assert_linear("pairs", 100, data, |v| {
            let mut c = 0u64;
            for a in &v {
                for b in &v {
                    c = c.wrapping_add(a ^ b);
                }
            }
            black_box(c);
        });
    }

    #[test]
    #[should_panic(expected = "not linear")]
    fn fast_quadratic_work_fails() {
        assert_linear(
            "tiny pairs",
            2,
            |n| n,
            |n| {
                let mut c = 0usize;
                for a in 0..n {
                    for b in 0..n {
                        c = c.wrapping_add(black_box(a ^ b));
                    }
                }
                black_box(c);
            },
        );
    }

    #[test]
    fn setup_time_is_not_measured() {
        assert_linear(
            "slow setup",
            1000,
            |n| {
                let v = data(n);
                let mut s = 0u64;
                for a in &v {
                    for b in v.iter().take(200) {
                        s = s.wrapping_add(a ^ b);
                    }
                }
                black_box(s);
                v
            },
            |v| {
                black_box(v.iter().fold(0u64, |a, b| a.wrapping_add(*b)));
            },
        );
    }
}
