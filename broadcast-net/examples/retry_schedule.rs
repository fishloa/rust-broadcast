//! A reconnect policy and its jittered delays: the numbers are this program's, the crate has none.

use core::num::NonZeroU32;
use core::time::Duration;

use broadcast_net::backoff::{ReconnectPolicy, RetryLimit, mix_seed};

fn main() {
    let at_most_five = NonZeroU32::new(5).expect("five is non-zero");
    let policy = ReconnectPolicy::doubling(
        Duration::from_millis(500),
        Duration::from_secs(8),
        RetryLimit::AtMost(at_most_five),
    );
    let schedule = policy
        .backoff
        .schedule(mix_seed(0xB0AD_CA57))
        .expect("the bounds are valid");

    for attempt in 0..8 {
        if policy.exhausted(attempt) {
            println!("attempt {attempt}: give up ({})", policy.limit);
            break;
        }
        println!(
            "attempt {attempt}: wait {:?}",
            schedule.delay_for_attempt(attempt)
        );
    }

    let forever = ReconnectPolicy::doubling(
        Duration::from_millis(500),
        Duration::from_secs(8),
        RetryLimit::Forever,
    );
    println!(
        "a policy that never gives up is exhausted at attempt 1000: {}",
        forever.exhausted(1000)
    );
}
