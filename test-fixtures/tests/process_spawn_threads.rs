//! Spawns from many threads of one process: on macOS std's `Command::spawn` creates its exec-status
//! pipe and only then marks it close-on-exec, so a child forked by another thread in between holds
//! the pipe's write end and `spawn()` returns only when that child exits.
#![cfg(target_os = "macos")]

use std::collections::VecDeque;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use test_fixtures::process::{output_bounded, spawn_group, tool_available};

const SHORT_SPAWNERS: usize = 16;
const LONG_SPAWNERS: usize = 6;
const LONG_CHILDREN: usize = 240;
const LONG_PAUSE: Duration = Duration::from_millis(50);
const LONG_LIFE_SECS: &str = "12";
const RUN: Duration = Duration::from_secs(20);
const NO_BLOCK: Duration = Duration::from_secs(8);
const DEADLINE: Duration = Duration::from_secs(30);

type Worst = Arc<Mutex<Duration>>;

fn worst_of(worst: &Worst) -> Duration {
    *worst.lock().unwrap_or_else(PoisonError::into_inner)
}

fn short_spawner(n: usize, stop: Arc<AtomicBool>, worst: Worst) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) && worst_of(&worst) <= NO_BLOCK {
            let started = Instant::now();
            match n % 3 {
                0 => drop(spawn_group(&mut Command::new("/usr/bin/true")).expect("spawn")),
                1 => {
                    output_bounded(&mut Command::new("/usr/bin/true"), DEADLINE).expect("run");
                }
                _ => {
                    let _ = tool_available("true", "--version");
                }
            }
            let took = started.elapsed();
            let mut worst = worst.lock().unwrap_or_else(PoisonError::into_inner);
            *worst = (*worst).max(took);
        }
    })
}

fn long_spawner(stop: Arc<AtomicBool>, worst: Worst) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut alive = VecDeque::new();
        let started = Instant::now();
        while started.elapsed() < RUN
            && !stop.load(Ordering::Relaxed)
            && worst_of(&worst) <= NO_BLOCK
        {
            let mut sleep = Command::new("/bin/sleep");
            sleep.arg(LONG_LIFE_SECS);
            alive.push_back(spawn_group(&mut sleep).expect("spawn a long-lived child"));
            if alive.len() > LONG_CHILDREN {
                alive.pop_front();
            }
            std::thread::sleep(LONG_PAUSE);
        }
    })
}

#[test]
fn a_spawn_is_not_held_by_children_other_threads_started() {
    if std::env::var_os("RUST_BROADCAST_SOAK").is_none() {
        eprintln!("SKIPPED: set RUST_BROADCAST_SOAK=1 for the 80 s run that catches a held spawn");
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let worst: Worst = Arc::default();
    let short: Vec<_> = (0..SHORT_SPAWNERS)
        .map(|n| short_spawner(n, stop.clone(), worst.clone()))
        .collect();
    let long: Vec<_> = (0..LONG_SPAWNERS)
        .map(|_| long_spawner(stop.clone(), worst.clone()))
        .collect();
    for thread in long {
        thread.join().expect("a long-lived spawner");
    }
    stop.store(true, Ordering::Relaxed);
    for thread in short {
        thread.join().expect("a short spawner");
    }
    let worst = worst_of(&worst);
    assert!(
        worst <= NO_BLOCK,
        "a spawn of `true` took {worst:?}: it waited for a child another thread started"
    );
}
