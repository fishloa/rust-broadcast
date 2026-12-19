//! Issue #4874: a tool spawned through `test_fixtures::process` must not
//! outlive the test process when that process is SIGKILLed (nextest timeout)
//! or dies without unwinding. `KillOnDrop::drop` never runs then, so the
//! kill has to come from the process group and the parent-death watchdog
//! (`test-fixtures/src/process/watchdog.rs`).
//!
//! The test re-execs this very test binary with `--exact` of the child test
//! and [`CHILD_ENV`] set. The child test spawns
//! `sh -c "sleep 600 & echo $! > file; wait"` (a real shell grandchild)
//! through `spawn_group`, writes both pids to a file, and parks forever. The
//! parent SIGKILLs that child test process - libtest's harness never gets to
//! unwind - and asserts, within a bounded time, that the shell AND the
//! `sleep` grandchild are gone (`kill(pid, 0)`).
//!
//! Unix only: process groups and the watchdog are Unix primitives.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use test_fixtures::process::{scratch_file, spawn_group};

/// Set (to a file path) in the re-exec'd child test process.
const CHILD_ENV: &str = "TF_WATCHDOG_CHILD_PID_FILE";
/// The child test's exact name.
const CHILD_TEST: &str = "watchdog_child_spawns_tool_and_grandchild";
/// How long the grandchild sleeps; long enough that it can never finish on
/// its own during the test.
const GRANDCHILD_SLEEP_SECS: u32 = 600;
/// Bound for the child to report both pids.
const REPORT_DEADLINE: Duration = Duration::from_secs(30);
/// Bound for a pid to be gone after the SIGKILL.
const GONE_DEADLINE: Duration = Duration::from_secs(10);
/// Poll step while waiting on another process.
const POLL: Duration = Duration::from_millis(20);

/// Whether `pid` exists (`kill(pid, 0)` succeeds or is EPERM).
fn alive(pid: u32) -> bool {
    rustix::process::Pid::from_raw(pid as i32).is_some_and(|pid| {
        rustix::process::test_kill_process(pid).is_ok()
            || rustix::process::test_kill_process(pid).err() == Some(rustix::io::Errno::PERM)
    })
}

fn wait_gone(pid: u32, what: &str) {
    let deadline = Instant::now() + GONE_DEADLINE;
    while alive(pid) {
        assert!(
            Instant::now() < deadline,
            "{what} (pid {pid}) survived the SIGKILL of its test process"
        );
        std::thread::sleep(POLL);
    }
}

/// The child test: only does anything when [`CHILD_ENV`] is set (a normal
/// run of the suite returns at once).
#[test]
fn watchdog_child_spawns_tool_and_grandchild() {
    let Some(report) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    let report = PathBuf::from(report);
    let gc_file = report.with_extension("gc");
    let script = format!(
        "sleep {GRANDCHILD_SLEEP_SECS} & echo $! > '{}'; wait",
        gc_file.display()
    );
    let mut shell = Command::new("/bin/sh");
    shell.arg("-c").arg(&script);
    let guard = spawn_group(&mut shell).expect("spawn the watched shell");
    let shell_pid = guard.pid();
    let deadline = Instant::now() + REPORT_DEADLINE;
    let grandchild = loop {
        if let Ok(text) = std::fs::read_to_string(&gc_file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(
            Instant::now() < deadline,
            "the shell never wrote its grandchild's pid to {}",
            gc_file.display()
        );
        std::thread::sleep(POLL);
    };
    std::fs::write(&report, format!("{shell_pid} {grandchild}\n")).expect("write the pid report");
    // Wait forever: the parent SIGKILLs this process, so `guard` (KillOnDrop)
    // is NEVER dropped - only the process group and the watchdog can kill
    // the shell and the sleep.
    loop {
        std::thread::park();
    }
}

#[test]
fn sigkill_of_a_test_process_kills_its_tool_and_grandchild() {
    if std::env::var_os(CHILD_ENV).is_some() {
        return;
    }
    let report = scratch_file("watchdog-parent", "pids");
    let mut child = Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", CHILD_TEST, "--nocapture"])
        .env(CHILD_ENV, &*report)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the child test process");
    let deadline = Instant::now() + REPORT_DEADLINE;
    let text = loop {
        if let Ok(text) = std::fs::read_to_string(&*report)
            && text.split_whitespace().count() == 2
        {
            break text;
        }
        assert!(
            Instant::now() < deadline,
            "the child test process never reported pids; waiting on pid {}",
            child.id()
        );
        std::thread::sleep(POLL);
    };
    let mut pids = text
        .split_whitespace()
        .map(|p| p.parse::<u32>().expect("pid"));
    let shell_pid = pids.next().expect("shell pid");
    let grandchild_pid = pids.next().expect("grandchild pid");
    assert!(
        alive(shell_pid),
        "shell {shell_pid} is not running before the kill"
    );
    assert!(
        alive(grandchild_pid),
        "grandchild {grandchild_pid} is not running before the kill"
    );
    assert_ne!(shell_pid, grandchild_pid);
    // SIGKILL: no unwinding, no Drop, no atexit. This is exactly what nextest
    // does to a test on timeout.
    child.kill().expect("SIGKILL the child test process");
    let _ = child.wait();
    wait_gone(grandchild_pid, "grandchild sleep");
    wait_gone(shell_pid, "watchdog shell");
}
