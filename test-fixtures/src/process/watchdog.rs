//! Process groups and the parent-death watchdog (issue #4874).
//!
//! [`KillOnDrop`](super::KillOnDrop) only runs on unwind. When nextest
//! SIGKILLs a timed-out test process, or a binary aborts, `Drop` never runs
//! and the tools it started, with every shell grandchild, outlive the test
//! (101 orphans seen on one machine, some 16 days old).
//!
//! Every child a test starts through [`super::spawn_group`] therefore gets
//! two kill paths the kernel drives, so no destructor has to run:
//!
//! - **Process group.** The child is the leader of its own process group
//!   (`setpgid(0, 0)` in `pre_exec`). Killing the group (negative pid)
//!   reaches every shell grandchild, which a pid-only kill never did.
//! - **Parent death.** On Linux the child's own `pre_exec` calls
//!   `PR_SET_PDEATHSIG(SIGKILL)` and the kernel kills the leader the instant
//!   the test process dies. macOS has no such prctl, so there the test
//!   process runs one tiny **watcher process** for its whole life (a
//!   `/bin/sh` loop, [`WATCHER_SCRIPT`]): the test process keeps the write
//!   end of the watcher's stdin pipe and sends it one line per event -
//!   `A <pgid>` when a group is started, `D <pgid>` when it is retired
//!   (killed or reaped). When the test process dies, SIGKILL included, the
//!   kernel closes the write end, the watcher's `read` sees end-of-file,
//!   and it `kill -9 -<pgid>`s every group still on its list, grandchildren
//!   included, then exits. A retired group's pid is therefore never signalled
//!   after it was reaped and possibly reused.
//!
//! macOS choice: the issue proposed "record spawned pgids in a per-run file
//! under the scratch root and reap stale ones at the start of the next run,
//! OR a tiny watchdog that kills the group when its parent pipe closes".
//! The watchdog was chosen: it needs no file, no lock, no next run and no
//! ownership rule over the scratch root (many test binaries and worktrees
//! share one), and it kills in the same instant the test process dies rather
//! than at some later run - which is what stops a 16-day orphan. The watcher
//! is one process per test binary, started on the first `spawn_group`; it is
//! a separate process, so it survives the test process's SIGKILL, and it
//! exits by itself when the test process goes away.
//!
//! The one `unsafe` expression is the `pre_exec` call itself (std marks the
//! trait method unsafe). Everything else is safe `std` and `rustix`
//! (`setpgid`, `set_parent_process_death_signal`, `setrlimit`, `pipe`,
//! `fcntl`, `write`, `kill_process_group`), rustix being the workspace's one
//! OS-syscall crate: no libc, no new dependency.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::OnceLock;

use rustix::io::Errno;

/// The watcher process's script (run by `/bin/sh`, one instance per test
/// binary). It reads `A <pgid>` / `D <pgid>` lines from stdin - the pipe the
/// test process holds open - and at end-of-file (the test process is gone)
/// kills every group still listed. `kill -9 -<pgid>` is the group form: a
/// group leader's pid is its pgid (the child ran `setpgid(0, 0)`).
///
/// The loop runs in a `( ... ) <&0 &` subshell of a shell that exits at
/// once: the watcher is then re-parented to `init`, not a descendant of the
/// test binary, so a test runner's leak check (nextest LEAK: a descendant
/// still alive after the test process exits) cannot mistake the long-lived
/// watcher for a leaked tool. A background command of a non-interactive
/// shell gets `/dev/null` as its stdin, and dash (Ubuntu's `/bin/sh`) applies
/// that before an explicit `<&0`, so the pipe is first copied to fd 3 and the
/// subshell reads it from there (`<&3`). The kill is repeated because macOS
/// can miss a child that a group member is forking at that instant: the child
/// joins the group after the signal and survives as an orphan. stdout/stderr
/// are the `/dev/null` given to the outer shell, inherited by the subshell.
const WATCHER_SCRIPT: &str = r#"exec 3<&0
(live=''
while IFS=' ' read -r op pid; do
  case "$op" in
    A) live="$live $pid" ;;
    D)
      keep=''
      for p in $live; do
        [ "$p" = "$pid" ] || keep="$keep $p"
      done
      live="$keep"
      ;;
  esac
done
for pass in 1 2 3 4 5; do
  for p in $live; do
    kill -9 "-$p" 2>/dev/null
  done
  sleep 0.1
done
) <&3 3<&- &
"#;

/// The child writes this byte on the exec pipe from its `pre_exec` hook once
/// `setpgid` has succeeded; the parent reads it so that, on return from
/// [`super::spawn_group`], the child is already its own group leader.
const EXEC_READY: u8 = 1;
/// Marker byte the hook writes when it is about to fail before `exec`.
const EXEC_ERRNO_BASE: u8 = 2;

/// The watcher's stdin, kept open for the life of the test process. Closing
/// it (process death included) is what makes the watcher kill the live groups.
static WATCHER: OnceLock<Option<OwnedFd>> = OnceLock::new();

/// Install the `pre_exec` hook on `cmd`:
///
/// - `setpgid(0, 0)`: the child leads its own process group.
/// - `PR_SET_PDEATHSIG(SIGKILL)` on Linux (the watcher covers the platforms
///   without it).
/// - core dumps off, so a crashing tool cannot drop a core file into a
///   scratch directory a test later asserts is empty.
/// - a byte on `child_write` saying the hook got this far; the tool's `exec`
///   then closes the descriptor.
pub(crate) fn arm(cmd: &mut Command, child_write: OwnedFd) {
    // `child_write` is moved into the closure, so the parent's descriptor
    // stays open until the closure is dropped after spawn - which closes it
    // in the parent, leaving the child's duplicate. The closure runs between
    // fork and exec in a single-threaded child and calls only
    // async-signal-safe functions through rustix; it allocates nothing.
    // SAFETY: std marks `pre_exec` unsafe; the closure upholds its contract.
    #[allow(unsafe_code)]
    unsafe {
        cmd.pre_exec(move || {
            if rustix::process::setpgid(None, None).is_err() {
                let _ = rustix::io::write(child_write.as_fd(), &[EXEC_ERRNO_BASE]);
                return Err(io::Error::last_os_error());
            }
            #[cfg(target_os = "linux")]
            {
                let _ = rustix::process::set_parent_process_death_signal(Some(
                    rustix::process::Signal::KILL,
                ));
            }
            let _ = rustix::process::setrlimit(
                rustix::process::Resource::Core,
                rustix::process::Rlimit {
                    current: Some(0),
                    maximum: Some(0),
                },
            );
            let _ = rustix::io::write(child_write.as_fd(), &[EXEC_READY]);
            // Re-arm CLOEXEC in the child: the tool's own `exec` closes it,
            // so the descriptor never reaches the tool while the ready byte
            // has already reached the parent. After this the hook does not
            // touch `child_write` again (the tool's exec closes the number).
            let _ = rustix::io::fcntl_setfd(child_write.as_fd(), rustix::io::FdFlags::CLOEXEC);
            Ok(())
        });
    }
}

/// Start the watcher process once per test binary; returns its stdin.
fn watcher() -> Option<&'static OwnedFd> {
    WATCHER
        .get_or_init(|| {
            let (write, mut child) = super::serialised(|| {
                let (read, write) = rustix::pipe::pipe().ok()?;
                let _ = rustix::io::fcntl_setfd(&read, rustix::io::FdFlags::CLOEXEC);
                let _ = rustix::io::fcntl_setfd(&write, rustix::io::FdFlags::CLOEXEC);
                let mut command = Command::new("/bin/sh");
                command
                    .arg("-c")
                    .arg(WATCHER_SCRIPT)
                    // The watcher outlives the test process, so it must not hold
                    // the process's stdout/stderr - a piped stderr would make the
                    // test harness wait for the watcher to exit. Only its stdin
                    // is the pipe the test process writes events to.
                    .stdin(Stdio::from(read))
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let child = command.spawn().ok()?;
                Some((write, child))
            })?;
            // The outer shell exits as soon as it has started the background
            // subshell; waiting for it reaps it at once and leaves no zombie.
            let _ = child.wait();
            Some(write)
        })
        .as_ref()
}

/// Send one `"<op> <pgid>\n"` line to the watcher (best effort: without a
/// watcher only the macOS safety net is lost; Linux still has PDEATHSIG).
fn tell(op: char, pgid: u32) {
    if let Some(fd) = watcher() {
        let line = format!("{op} {pgid}\n");
        let _ = rustix::io::write(fd.as_fd(), line.as_bytes());
    }
}

/// Register `pgid` with the watcher (once per `spawn_group`).
pub(crate) fn register(pgid: u32) {
    tell('A', pgid);
}

/// Retire `pgid`: it was killed or reaped, so the watcher must not signal it
/// later (the pid could be reused).
pub(crate) fn retire(pgid: u32) {
    tell('D', pgid);
}

/// macOS can miss a child being forked when the signal lands, so a group is
/// killed again after this long.
const FORK_RACE_WAIT: std::time::Duration = std::time::Duration::from_millis(5);

/// `kill(-pgid, SIGKILL)`.
fn kill_group_raw(pgid: u32) {
    if let Some(pid) = rustix::process::Pid::from_raw(pgid as i32) {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        std::thread::sleep(FORK_RACE_WAIT);
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
}

/// Kill the process group `pgid` with SIGKILL, grandchildren included, and
/// retire it from the watcher.
pub(crate) fn kill_group(pgid: u32) {
    retire(pgid);
    kill_group_raw(pgid);
}

/// Make `fd` inheritable across the child's `exec` (clear `FD_CLOEXEC`).
pub(crate) fn make_inheritable(fd: &OwnedFd) {
    let _ = rustix::io::fcntl_setfd(fd.as_fd(), rustix::io::FdFlags::empty());
}

/// Block until the child's `pre_exec` hook has reported on the exec pipe, or
/// the pipe closes (the child died before its hook ran). Returns `Ok(())`
/// once the child leads its own group.
pub(crate) fn await_group(child: &mut std::process::Child, read: &OwnedFd) -> io::Result<()> {
    let mut byte = [0u8; 1];
    loop {
        match rustix::io::read(read.as_fd(), &mut byte) {
            Ok(1) if byte[0] == EXEC_READY => return Ok(()),
            Ok(1) => {
                let code = i32::from(byte[0].wrapping_sub(EXEC_ERRNO_BASE)) & 0x7f;
                return Err(io::Error::from_raw_os_error(if code == 0 {
                    1
                } else {
                    code
                }));
            }
            Err(Errno::INTR) => continue,
            Ok(_) | Err(_) => {
                let status = child.wait()?;
                return Err(io::Error::other(exit_text(status)));
            }
        }
    }
}

fn exit_text(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("child exited with status {code} before exec"),
        (None, Some(signal)) => format!("child killed by signal {signal} before exec"),
        _ => "child ended before exec".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Every POSIX shell a host may have as `/bin/sh`: Ubuntu's is dash, macOS's is bash.
    const SHELLS: [&str; 3] = ["/bin/sh", "/bin/dash", "/bin/bash"];

    fn group_alive(pgid: u32) -> bool {
        rustix::process::Pid::from_raw(pgid as i32)
            .is_some_and(|pid| rustix::process::test_kill_process_group(pid).is_ok())
    }

    /// The watcher must kill a registered group once its input pipe closes,
    /// under every shell. Under dash the old `( … ) <&0 &` read `/dev/null`
    /// and exited at once, so the group survived (CI, 2026-12-19).
    #[test]
    fn the_watcher_script_kills_a_registered_group_under_every_shell() {
        let mut ran = 0;
        for shell in SHELLS {
            if !std::path::Path::new(shell).exists() {
                continue;
            }
            ran += 1;
            let mut victim = Command::new("/bin/sh");
            victim.arg("-c").arg("sleep 600 & wait").process_group(0);
            let mut victim =
                crate::process::spawn_raw(&mut victim).expect("spawn the victim group");
            let pgid = victim.id();

            let (read, write) = rustix::pipe::pipe().expect("pipe");
            let _ = rustix::io::fcntl_setfd(&write, rustix::io::FdFlags::CLOEXEC);
            let mut watcher = Command::new(shell);
            watcher
                .arg("-c")
                .arg(WATCHER_SCRIPT)
                .stdin(Stdio::from(read))
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let mut watcher = crate::process::spawn_raw(&mut watcher).expect("spawn the watcher");
            watcher.wait().expect("reap the outer watcher shell");
            let line = format!("A {pgid}\n");
            let _ = rustix::io::write(&write, line.as_bytes());
            drop(write);

            let deadline = Instant::now() + Duration::from_secs(10);
            while group_alive(pgid) && Instant::now() < deadline {
                let _ = victim.try_wait();
                std::thread::sleep(Duration::from_millis(20));
            }
            let alive = group_alive(pgid);
            if alive {
                kill_group_raw(pgid);
            }
            let _ = victim.wait();
            assert!(
                !alive,
                "{shell}: the watcher left group {pgid} alive after its pipe closed"
            );
        }
        assert!(ran > 0, "no shell found");
    }
}
