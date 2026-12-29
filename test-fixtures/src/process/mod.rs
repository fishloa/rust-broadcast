//! Deadline-bounded external-tool runner for tests (release audit: the full
//! workspace run hung 89 minutes in `mediastreamvalidator_oracle`).
//!
//! `Command::output()` captures through pipes and waits until EVERY holder of
//! the write end closes it. A tool that leaves a grandchild holding stdout
//! (`mediastreamvalidator` does) therefore blocks `output()` forever even
//! after the tool itself exited (defunct). This runner redirects stdout and
//! stderr to temp FILES (no pipe to hold open), waits for the child with
//! `wait_timeout` against a hard deadline (no poll loop, no sleeping), and
//! kills the child on overrun with a clear error.
//!
//! This module also holds the other process helpers the external-tool tests
//! shared as hand-copies: [`KillOnDrop`], [`tool_available`], [`free_udp_port`]
//! and [`free_tcp_port`].
//!
//! This is the ONE copy: `hls-runtime`, `multimux` and `media-doctor` used to
//! carry byte-identical copies, then a separate `test-bounded` crate held it
//! (de-hand-roll W3, spec §7 SP7.3); it now lives here, in the unpublished
//! `test-fixtures` crate, which takes no workspace-sibling deps, so a path-only
//! dev-dependency on it never appears in a published manifest.

use std::collections::hash_map::RandomState;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use wait_timeout::ChildExt;

pub mod browser;
pub mod msv;
#[cfg(unix)]
mod watchdog;
pub mod xsd;

pub use crate::scratch::{Scratch, ScratchFile, scratch_dir, scratch_file};

/// Held around every spawn this module makes, and nothing else.
///
/// On macOS std's `Command::spawn` creates its exec-status pipe and only afterwards marks it
/// close-on-exec. A child that another thread forks in between inherits the write end and keeps it
/// until it exits, and `spawn()` returns only when that pipe closes: a spawn then waits for an
/// unrelated tool, before any deadline of ours has started. The same holds for the handshake pipe of
/// [`spawn_group`]. With the lock no two spawns of this module overlap, so none can inherit the pipe
/// of another. The lock covers the descriptors and the `fork`/`exec`, which return as soon as the
/// child has run its `pre_exec` hook and `exec`ed; nothing waits for a child to run or to exit under
/// it. A spawn made outside this module, by a test or a library with its own `Command`, is not
/// serialised and can still fork in that window.
static SPAWN: Mutex<()> = Mutex::new(());

/// Runs `spawn` while no other spawn of this module runs. A panic in another spawn leaves the data
/// as it was (there is none), so a poisoned lock is taken as it is.
pub(crate) fn serialised<T>(spawn: impl FnOnce() -> T) -> T {
    let _only = SPAWN.lock().unwrap_or_else(PoisonError::into_inner);
    spawn()
}

/// `cmd.output()` with the spawn serialised.
fn output_of(cmd: &mut Command) -> io::Result<Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    serialised(|| cmd.spawn())?.wait_with_output()
}

/// `cmd.status()` with the spawn serialised.
fn status_of(cmd: &mut Command) -> io::Result<std::process::ExitStatus> {
    serialised(|| cmd.spawn())?.wait()
}

/// Run `cmd` with its standard output piped to a reader that goes away at
/// once, as `tool | head -0` does; standard error is captured.
pub fn output_with_closed_stdout(cmd: &mut Command) -> io::Result<Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = serialised(|| cmd.spawn())?;
    drop(child.stdout.take());
    child.wait_with_output()
}

/// Makes each bounded run's capture files unique within the process.
static UNIQUE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Run `cmd` to completion within `deadline`, capturing stdout/stderr via
/// temp files and killing the tool's whole process group on overrun. A tool
/// is spawned through [`spawn_group`], so a grandchild that holds the
/// capture files open cannot hang the runner either.
pub fn output_bounded(cmd: &mut Command, deadline: Duration) -> io::Result<Output> {
    let dir = scratch_dir("bounded-cmd");
    let out_path = dir.join("stdout");
    let err_path = dir.join("stderr");
    run(cmd, deadline, &out_path, &err_path)
}

fn run(
    cmd: &mut Command,
    deadline: Duration,
    out_path: &Path,
    err_path: &Path,
) -> io::Result<Output> {
    // Fresh per call: a scratch dir is keyed by tag, pid and a per-process
    // counter, so a reused tag would otherwise share one output file between
    // two calls in flight at once.
    let unique = UNIQUE.fetch_add(1, Ordering::Relaxed);
    let suffix = format!("{}-{unique}", std::process::id());
    let out_path = out_path.with_file_name(format!(
        "{}-{suffix}",
        out_path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let err_path = err_path.with_file_name(format!(
        "{}-{suffix}",
        err_path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let mut guard = spawn_group(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::from(
                OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&out_path)?,
            ))
            .stderr(Stdio::from(
                OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&err_path)?,
            )),
    )?;
    let Some(status) = guard.0.wait_timeout(deadline)? else {
        guard.kill_group();
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "{:?} still running after the {deadline:?} hard deadline; killed",
                cmd.get_program()
            ),
        ));
    };
    // The tool has exited; anything it left in its group (a `&` grandchild)
    // goes with it, exactly as the killed path does, and the guard is
    // retired so its pid is never signalled again.
    guard.kill_group();
    let output = Output {
        status,
        stdout: fs::read(&out_path)?,
        stderr: fs::read(&err_path)?,
    };
    Ok(output)
}

/// Spawn `cmd` through [`spawn_group`]: its own process group, watched by
/// the parent-death watchdog, wrapped in [`KillOnDrop`].
///
/// This is the one way a test starts an external tool. On Unix the child is
/// the leader of its own process group, so [`KillOnDrop::drop`] and
/// [`kill_group`] reach shell grandchildren too, and the watchdog
/// (see the `watchdog` module) kills the group when the test process dies without
/// running any destructor (nextest's SIGKILL on timeout, an abort). On
/// non-Unix targets there is no process group and no watchdog: the call is
/// a plain spawn under [`KillOnDrop`].
pub fn spawn_group(cmd: &mut Command) -> io::Result<KillOnDrop> {
    #[cfg(unix)]
    {
        let child = spawn_in_group(cmd)?;
        watchdog::register(child.id());
        Ok(KillOnDrop(child))
    }
    #[cfg(not(unix))]
    {
        serialised(|| cmd.spawn()).map(KillOnDrop)
    }
}

/// The Unix half of [`spawn_group`]: a close-on-exec handshake pipe makes the
/// parent return only after the child's `pre_exec` hook has made it a group
/// leader, so `child.id()` is always the new group's pgid.
#[cfg(unix)]
fn spawn_in_group(cmd: &mut Command) -> io::Result<Child> {
    let (read, mut child) = serialised(|| {
        let (read, write) = rustix::pipe::pipe()?;
        rustix::io::fcntl_setfd(&read, rustix::io::FdFlags::CLOEXEC)?;
        rustix::io::fcntl_setfd(&write, rustix::io::FdFlags::CLOEXEC)?;
        let child_write = rustix::io::dup(&write)?;
        watchdog::make_inheritable(&child_write);
        watchdog::arm(cmd, child_write);
        let child = cmd.spawn()?;
        drop(write);
        io::Result::Ok((read, child))
    })?;
    watchdog::await_group(&mut child, &read)?;
    Ok(child)
}

/// Spawn `cmd` without a process group or watchdog: for a one-shot helper
/// whose lifetime a test already bounds, or a child a test intends to kill
/// itself. Prefer [`spawn_group`].
pub fn spawn_raw(cmd: &mut Command) -> io::Result<Child> {
    serialised(|| cmd.spawn())
}

/// Kill the process group `pgid` (a [`spawn_group`] child's pid) with
/// SIGKILL, grandchildren included, and retire it from the watchdog. A
/// no-op when the group is gone.
pub fn kill_group(pgid: u32) {
    #[cfg(unix)]
    watchdog::kill_group(pgid);
    #[cfg(not(unix))]
    let _ = pgid;
}

/// Kills and reaps the wrapped child on drop, so a panic, an early return or a
/// timeout dropping the future never leaks a real external process.
///
/// A child spawned through [`spawn_group`] (or [`output_bounded`],
/// [`spawn_tied_to_parent`]) is the leader of its own process group, so drop
/// kills the whole group, grandchildren included, and retires it from the
/// parent-death watchdog. A child spawned any other way was spawned outside
/// `test_fixtures::process`; drop then only kills the pid.
pub struct KillOnDrop(pub Child);

impl std::fmt::Debug for KillOnDrop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("KillOnDrop").field(&self.0.id()).finish()
    }
}

impl KillOnDrop {
    /// The wrapped child's process id.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.0.id()
    }

    /// Kill the whole process group (grandchildren included) and reap.
    pub fn kill_group(&mut self) {
        #[cfg(unix)]
        watchdog::kill_group(self.0.id());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        #[cfg(unix)]
        watchdog::kill_group(self.0.id());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A long-lived external process tied to its test's lifetime by stdin EOF.
/// The test process holds the shell's stdin pipe; when the test exits, panics,
/// or nextest SIGKILLs it, the pipe closes and the shell kills the server.
pub struct ParentTied {
    pub shell: KillOnDrop,
    pub pid: u32,
    stdin: Option<ChildStdin>,
    _pid_file: ScratchFile,
}

impl Drop for ParentTied {
    fn drop(&mut self) {
        let _ = status_of(
            Command::new("kill")
                .args(["-9", &self.pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        self.stdin.take();
        let deadline = std::time::Instant::now() + PROBE_DEADLINE;
        loop {
            if process_exited(self.pid) || std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn process_exited(pid: u32) -> bool {
    status_of(
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )
    .is_ok_and(|status| !status.success())
}

/// Spawn `cmd`'s program under the one stdin-EOF watchdog. `stdout` and
/// `stderr` are inherited by the server, so a caller can send its log to a
/// file. The reported `pid` is the server's, not the shell's.
///
/// The shell is spawned through [`spawn_group`], so the parent-death
/// watchdog kills its whole process group when the test process is SIGKILLed
/// even if the server ignored the closed stdin.
pub fn spawn_tied_to_parent(cmd: &Command, stdout: Stdio, stderr: Stdio) -> io::Result<ParentTied> {
    let pid_file = scratch_file("parent-tied", "pid");
    let quoted = shell_quote(&pid_file.to_string_lossy());
    let script = format!(
        "\"$@\" & child=$!; printf '%s\\n' \"$child\" > {quoted}; \
         read _ || :; kill \"$child\" 2>/dev/null || :; wait \"$child\" 2>/dev/null || :"
    );
    let mut shell = Command::new("sh");
    shell
        .arg("-c")
        .arg(script)
        .arg("sh")
        .arg(cmd.get_program())
        .args(cmd.get_args());
    if let Some(dir) = cmd.get_current_dir() {
        shell.current_dir(dir);
    }
    for (key, value) in cmd.get_envs() {
        match value {
            Some(value) => {
                shell.env(key, value);
            }
            None => {
                shell.env_remove(key);
            }
        }
    }
    let mut child = spawn_group(shell.stdin(Stdio::piped()).stdout(stdout).stderr(stderr))?;
    let stdin = child.0.stdin.take();
    let deadline = std::time::Instant::now() + PROBE_DEADLINE;
    loop {
        if let Ok(text) = fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return Ok(ParentTied {
                shell: child,
                pid,
                stdin,
                _pid_file: pid_file,
            });
        }
        if std::time::Instant::now() >= deadline {
            child.kill_group();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{:?} never reported its PID", cmd.get_program()),
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Prefix of the per-tool environment variable [`tool`] reads.
/// Prefix of the per-tool environment variable [`tool`] reads.
pub const TOOL_ENV_PREFIX: &str = "RUST_BROADCAST_";

/// The environment variable that selects `name`: `RUST_BROADCAST_` and the
/// upper-cased name with `-` as `_` (`ffprobe` -> `RUST_BROADCAST_FFPROBE`,
/// `srt-live-transmit` -> `RUST_BROADCAST_SRT_LIVE_TRANSMIT`).
#[must_use]
pub fn tool_env_name(name: &str) -> String {
    let suffix: String = name
        .chars()
        .map(|c| {
            if c == '-' {
                '_'
            } else {
                c.to_ascii_uppercase()
            }
        })
        .collect();
    format!("{TOOL_ENV_PREFIX}{suffix}")
}

/// The program to run for the outside tool `name`: the value of
/// [`tool_env_name`] when set and not empty, else `name` itself (looked up on
/// `PATH`). Every test that shells out to an oracle tool names it through
/// here (a workspace guard bans a direct `Command::new("ffmpeg")`), so one
/// machine can hold two builds of a tool and say which test gets which.
#[must_use]
pub fn tool(name: &str) -> OsString {
    match std::env::var_os(tool_env_name(name)) {
        Some(value) if !value.is_empty() => value,
        _ => OsString::from(name),
    }
}

/// The file [`tool()`] resolves `name` to: the variable's path when it names
/// one, else the first `name` found on `PATH`.
#[must_use]
pub fn tool_path(name: &str) -> Option<PathBuf> {
    let program = PathBuf::from(tool(name));
    if program.components().count() > 1 {
        return program.is_file().then_some(program);
    }
    which(&program.to_string_lossy())
}

/// Whether `tool arg` runs and exits successfully (`ffprobe -version`,
/// `mediastreamvalidator --version`). `name` is resolved through [`tool()`].
#[must_use]
pub fn tool_available(name: &str, arg: &str) -> bool {
    output_of(Command::new(self::tool(name)).arg(arg)).is_ok_and(|o| o.status.success())
}

/// Like [`tool_available`], but also accepts a tool that prints its version and
/// exits non-zero (e.g. `srt-live-transmit -version`).
#[must_use]
pub fn tool_available_lenient(name: &str, arg: &str) -> bool {
    output_of(Command::new(self::tool(name)).arg(arg))
        .is_ok_and(|o| o.status.success() || !o.stdout.is_empty() || !o.stderr.is_empty())
}

/// Hang guard for the capability probes below.
const PROBE_DEADLINE: Duration = Duration::from_secs(10);

/// Variable naming the `ffprobe` build that reads DASH (see [`ffprobe_dash`]).
pub const FFPROBE_DASH_ENV: &str = "RUST_BROADCAST_FFPROBE_DASH";
/// Variable naming the `ffmpeg` build that publishes WHIP (see [`ffmpeg_whip`]).
pub const FFMPEG_WHIP_ENV: &str = "RUST_BROADCAST_FFMPEG_WHIP";
/// Set (to any value) to make a missing [`ffmpeg_whip`] a hard failure.
pub const REQUIRE_FFMPEG_WHIP: &str = "REQUIRE_FFMPEG_WHIP";
/// Set (to any value) to make a missing [`ffprobe_dash`] a hard failure.
pub const REQUIRE_FFPROBE_DASH: &str = "REQUIRE_FFPROBE_DASH";

fn probe_stdout(program: &OsString, arg: &str) -> String {
    output_bounded(
        Command::new(program).args(["-hide_banner", arg]),
        PROBE_DEADLINE,
    )
    .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    .unwrap_or_default()
}

fn capability_candidate(capability_env: &str, name: &str) -> OsString {
    match std::env::var_os(capability_env) {
        Some(value) if !value.is_empty() => value,
        _ => tool(name),
    }
}

/// Whether an `ffprobe -demuxers` listing carries a demuxer called `name`.
#[must_use]
pub fn lists_demuxer(listing: &str, name: &str) -> bool {
    listing_has(listing, 'D', name)
}

/// Whether an `ffmpeg -muxers` listing carries a muxer called `name`.
#[must_use]
pub fn lists_muxer(listing: &str, name: &str) -> bool {
    listing_has(listing, 'E', name)
}

fn listing_has(listing: &str, flag: char, name: &str) -> bool {
    listing.lines().any(|line| {
        let mut words = line.split_whitespace();
        words.next().is_some_and(|flags| flags.contains(flag))
            && words
                .next()
                .is_some_and(|names| names.split(',').any(|n| n == name))
    })
}

/// An `ffprobe` that reads DASH (has the `dash` demuxer, which needs libxml2;
/// not every build has it): [`FFPROBE_DASH_ENV`] (and then only it: a build the
/// operator named that lacks the capability is reported, never silently
/// replaced), else `RUST_BROADCAST_FFPROBE`, else `ffprobe` on `PATH`.
///
/// # Errors
/// The candidate cannot run or has no `dash` demuxer; the text says why.
pub fn ffprobe_dash() -> Result<OsString, String> {
    let program = capability_candidate(FFPROBE_DASH_ENV, "ffprobe");
    if lists_demuxer(&probe_stdout(&program, "-demuxers"), "dash") {
        Ok(program)
    } else {
        Err(format!(
            "{program:?} has no dash demuxer (or does not run); point {FFPROBE_DASH_ENV} at an ffprobe built with libxml2"
        ))
    }
}

/// How usable an ffmpeg is as a WHIP publisher.
#[derive(Debug, PartialEq, Eq)]
pub enum WhipSupport {
    /// An OpenSSL-only build with the `whip` muxer.
    Usable,
    /// No `whip` muxer (FFmpeg before 7.1; the Ubuntu 24.04 package is 6.1).
    NoMuxer,
    /// A GnuTLS build: its DTLS certificate key is P-224, which `rtc-dtls`
    /// cannot verify (issue #4610).
    NotOpenSsl,
}

/// Classify an ffmpeg from its `-muxers` and `-buildconf` listings.
#[must_use]
pub fn classify_whip(muxers: &str, buildconf: &str) -> WhipSupport {
    if !lists_muxer(muxers, "whip") {
        WhipSupport::NoMuxer
    } else if buildconf.contains("--enable-openssl") && !buildconf.contains("--enable-gnutls") {
        WhipSupport::Usable
    } else {
        WhipSupport::NotOpenSsl
    }
}

/// An `ffmpeg` that publishes WHIP and that our DTLS stack can talk to:
/// [`FFMPEG_WHIP_ENV`], else `RUST_BROADCAST_FFMPEG`, else `ffmpeg` on `PATH`.
///
/// # Errors
/// The candidate has no `whip` muxer or is not built with OpenSSL alone.
pub fn ffmpeg_whip() -> Result<OsString, String> {
    let program = capability_candidate(FFMPEG_WHIP_ENV, "ffmpeg");
    match classify_whip(
        &probe_stdout(&program, "-muxers"),
        &probe_stdout(&program, "-buildconf"),
    ) {
        WhipSupport::Usable => Ok(program),
        WhipSupport::NoMuxer => Err(format!(
            "{program:?} has no whip muxer (added in FFmpeg 7.1); point {FFMPEG_WHIP_ENV} at an OpenSSL-built ffmpeg 7.1 or newer"
        )),
        WhipSupport::NotOpenSsl => Err(format!(
            "{program:?} is not built with OpenSSL alone: a GnuTLS build publishes a P-224 DTLS certificate that cannot be verified; point {FFMPEG_WHIP_ENV} at an OpenSSL build"
        )),
    }
}

/// Variable naming the `ffmpeg` build that publishes Enhanced RTMP (see
/// [`ffmpeg_ertmp`]).
pub const FFMPEG_ERTMP_ENV: &str = "RUST_BROADCAST_FFMPEG_ERTMP";

/// An `ffmpeg` that publishes HEVC and Opus as Enhanced RTMP: it lists the
/// `libx265` encoder and muxes `libopus` audio into FLV (FFmpeg 6.1 lists
/// both encoders but refuses Opus in FLV). [`FFMPEG_ERTMP_ENV`], else
/// `RUST_BROADCAST_FFMPEG`, else `ffmpeg` on `PATH`.
///
/// # Errors
/// The candidate does not run, lacks `libx265`, or cannot mux Opus into FLV.
pub fn ffmpeg_ertmp() -> Result<OsString, String> {
    let program = capability_candidate(FFMPEG_ERTMP_ENV, "ffmpeg");
    let encoders = probe_stdout(&program, "-encoders");
    if !encoders.split_whitespace().any(|w| w == "libx265") {
        return Err(format!(
            "{program:?} has no libx265 encoder (or does not run); point {FFMPEG_ERTMP_ENV} at an ffmpeg with libx265 and libopus"
        ));
    }
    let muxes_opus_in_flv = output_bounded(
        Command::new(&program).args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=0.1",
            "-c:a",
            "libopus",
            "-f",
            "flv",
            "-",
        ]),
        PROBE_DEADLINE,
    )
    .is_ok_and(|out| out.status.success());
    if muxes_opus_in_flv {
        Ok(program)
    } else {
        Err(format!(
            "{program:?} cannot mux libopus into FLV (Enhanced RTMP audio; FFmpeg 6.1 cannot); point {FFMPEG_ERTMP_ENV} at a newer ffmpeg"
        ))
    }
}

/// The gate for a capability lookup ([`ffprobe_dash`], [`ffmpeg_whip`],
/// [`ffmpeg_ertmp`]):
/// returns the program when found. When it was not, panics if `env_name` or
/// [`REQUIRE_EXTERNAL_TOOLS`] is set, and otherwise prints `SKIP` with the
/// reason and returns `None`, so the caller returns.
///
/// # Panics
/// The capability is missing and a require switch is set.
#[must_use]
pub fn require_capability(found: Result<OsString, String>, env_name: &str) -> Option<OsString> {
    let reason = match found {
        Ok(program) => return Some(program),
        Err(reason) => reason,
    };
    assert!(
        std::env::var_os(env_name).is_none() && std::env::var_os(REQUIRE_EXTERNAL_TOOLS).is_none(),
        "{reason}, and {env_name} or {REQUIRE_EXTERNAL_TOOLS} is set"
    );
    eprintln!("SKIP: {reason}");
    None
}

/// Set (to any value) to make every [`require_tool`] gate a hard failure on a
/// host without the oracle, instead of a loud skip. CI jobs that install the
/// tools set it, so a green run there means the oracle actually ran.
pub const REQUIRE_EXTERNAL_TOOLS: &str = "REQUIRE_EXTERNAL_TOOLS";

/// The one gate for tests whose coverage comes from an external oracle binary
/// (`ffprobe`, `MP4Box`, `mp4dump`, `ffmpeg`, …).
///
/// Returns `true` when `tool arg` runs, so the caller proceeds. When it is
/// absent the result is `false` and the caller returns, printing why — UNLESS
/// `env_name` or [`REQUIRE_EXTERNAL_TOOLS`] is set, in which case this panics:
/// an oracle test that passes without its oracle is not coverage, and these are
/// the tests meant to catch a misreading of a spec shared by our code and our
/// own checker.
///
/// # Panics
/// If the tool is absent and a require switch is set.
#[must_use]
pub fn require_tool(name: &str, arg: &str, env_name: &str) -> bool {
    let present = tool_available(name, arg);
    require_tool_probed(present, name, env_name);
    present
}

/// [`require_tool`] for a tool whose version probe exits non-zero (see
/// [`tool_available_lenient`]).
///
/// # Panics
/// If the tool is absent and a require switch is set.
#[must_use]
pub fn require_tool_lenient(name: &str, arg: &str, env_name: &str) -> bool {
    let present = tool_available_lenient(name, arg);
    require_tool_probed(present, name, env_name);
    present
}

/// The gate itself: returns when `present`, panics when the tool is absent and
/// `env_name` or [`REQUIRE_EXTERNAL_TOOLS`] is set, and otherwise prints why the
/// caller is about to skip.
///
/// Takes the caller's own presence probe so a test that probes through
/// [`output_bounded`] keeps its hang guard.
///
/// # Panics
/// If `present` is false and a require switch is set.
pub fn require_tool_probed(present: bool, tool: &str, env_name: &str) {
    gate(
        present,
        tool,
        env_name,
        std::env::var_os(env_name).is_some(),
        std::env::var_os(REQUIRE_EXTERNAL_TOOLS).is_some(),
    );
}

/// [`require_tool_probed`] with both switches passed in, so every arm is
/// testable without mutating process state.
fn gate(present: bool, tool: &str, env_name: &str, site_required: bool, globally_required: bool) {
    if present {
        return;
    }
    if site_required || globally_required {
        let switch = if site_required {
            env_name
        } else {
            REQUIRE_EXTERNAL_TOOLS
        };
        panic!("external oracle `{tool}` is not on PATH and {switch} is set");
    }
    let switch = if env_name == REQUIRE_EXTERNAL_TOOLS {
        REQUIRE_EXTERNAL_TOOLS.to_string()
    } else {
        format!("{env_name}=1 or {REQUIRE_EXTERNAL_TOOLS}=1")
    };
    eprintln!(
        "SKIP: `{tool}` is not on PATH, so this oracle did NOT run (set {switch} to fail instead)"
    );
}

/// Locate `bin` on `PATH`, returning its full path.
#[must_use]
pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(bin))
        .find(|p| p.is_file())
}

/// Wait until `addr` accepts a bare TCP connection.
pub async fn wait_for_port(addr: SocketAddr) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("nothing ever accepted a connection on {addr} within the hang guard");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// First port of the range [`free_udp_port`] hands out; below every OS
/// ephemeral range (Linux 32768.., macOS 49152..), so a test's own
/// `bind("127.0.0.1:0")` can never be given a port reserved here.
const UDP_RANGE_START: u16 = 20_000;
const UDP_RANGE_LEN: u16 = 12_000;

static UDP_NEXT: AtomicU32 = AtomicU32::new(0);
static UDP_SEED: OnceLock<u32> = OnceLock::new();

/// A UDP port that was free on loopback a moment ago, never handed out twice
/// within this process and never inside the OS ephemeral range, so neither a
/// sibling test calling this nor one binding port 0 can be given it before the
/// caller's external process binds it. Only every second port is handed out, so
/// the port after it (the RTCP port of an RTP receiver, RFC 3550 §11) is not
/// given to a sibling either.
///
/// The first port is drawn at random per process, so copies of one test binary
/// running at once do not walk the same sequence. Another process can still
/// take the port between this check and the tool's bind: a caller whose tool
/// binds the port retries that start on the tool's own bind error.
///
/// # Panics
/// If no port of the range can be bound.
#[must_use]
pub fn free_udp_port() -> u16 {
    let slots = u32::from(UDP_RANGE_LEN / 2);
    let seed = *UDP_SEED.get_or_init(|| {
        u32::try_from(RandomState::new().build_hasher().finish() % u64::from(slots))
            .expect("below slots")
    });
    for _ in 0..slots {
        let step = UDP_NEXT.fetch_add(1, Ordering::Relaxed);
        let slot = u16::try_from((seed + step) % slots).expect("below slots");
        let port = UDP_RANGE_START + slot * 2;
        if UdpSocket::bind(("127.0.0.1", port)).is_ok()
            && std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
        {
            return port;
        }
    }
    panic!("no free UDP port in {UDP_RANGE_START}..+{UDP_RANGE_LEN}");
}

/// A loopback TCP port nothing listens on, so a connect to it is refused. It is
/// [`free_udp_port`]'s: outside every OS ephemeral range and never handed out
/// twice, so no sibling's `bind(0)` can be given it and answer with an accept.
/// (A socket bound but not listening is no substitute: macOS drops the
/// connect instead of resetting it.) Another process's listener on a port
/// handed out here is skipped by connecting once to see the refusal.
///
/// # Panics
/// If no port of the range can be bound.
#[must_use]
pub fn refusing_tcp_port() -> u16 {
    loop {
        let port = free_udp_port();
        let probe = std::net::TcpStream::connect(("127.0.0.1", port));
        if probe.is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused) {
            return port;
        }
    }
}

/// The first port of the range [`free_udp_port_pair`] hands out: the even
/// ports of [`free_udp_port`]'s range, each with the odd port after it.
const UDP_PAIR_START: u16 = UDP_RANGE_START;
/// How many even/odd port pairs the range holds.
const UDP_PAIR_COUNT: u16 = UDP_RANGE_LEN / 2;

static UDP_PAIR_NEXT: AtomicU32 = AtomicU32::new(0);
static UDP_PAIR_SEED: OnceLock<u32> = OnceLock::new();

/// A loopback port pair for an RTP test: `port` (even) and `rtcp_port`
/// (`port + 1`), both bound on `127.0.0.1` and held by this guard until it is
/// dropped, so no sibling test — nor another process's bind on a port
/// [`free_udp_port`] handed out — can take either while the test lives. An
/// `rtp://` push sends its RTCP sender reports to `port + 1` (RFC 3550 §11),
/// so a receiver that binds only `port` would otherwise leave `port + 1` free
/// for another test's raw `udp://` receiver to claim and misread the reports.
///
/// # Panics
/// If no pair of the range can be bound on both ports.
#[must_use]
pub fn free_udp_port_pair() -> UdpPortPair {
    let span = u32::from(UDP_PAIR_COUNT);
    let seed = *UDP_PAIR_SEED.get_or_init(|| {
        u32::try_from(RandomState::new().build_hasher().finish() % u64::from(span))
            .expect("below span")
    });
    for _ in 0..span {
        let step = UDP_PAIR_NEXT.fetch_add(1, Ordering::Relaxed);
        let index = u16::try_from((seed + step) % span).expect("below span");
        let port = UDP_PAIR_START + index * 2;
        let Some(rtcp_port) = port.checked_add(1) else {
            continue;
        };
        let Ok(data) = UdpSocket::bind(("127.0.0.1", port)) else {
            continue;
        };
        let Ok(rtcp) = UdpSocket::bind(("127.0.0.1", rtcp_port)) else {
            continue;
        };
        // Non-blocking, as tokio's `UdpSocket::from_std` requires.
        if data.set_nonblocking(true).is_err() || rtcp.set_nonblocking(true).is_err() {
            continue;
        }
        return UdpPortPair {
            port,
            rtcp_port,
            data: Some(data),
            rtcp: Some(rtcp),
        };
    }
    panic!(
        "no free UDP port pair in {UDP_PAIR_START}..+{}",
        u32::from(UDP_PAIR_COUNT) * 2
    );
}

/// A loopback RTP/RTCP port pair: an even UDP port and the next one, both
/// bound on `127.0.0.1` and held until dropped (see [`free_udp_port_pair`]).
#[derive(Debug)]
pub struct UdpPortPair {
    port: u16,
    rtcp_port: u16,
    data: Option<UdpSocket>,
    rtcp: Option<UdpSocket>,
}

impl UdpPortPair {
    /// The even data port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The RTCP port, `port + 1`.
    #[must_use]
    pub fn rtcp_port(&self) -> u16 {
        self.rtcp_port
    }

    /// Hand the data socket over, keeping the RTCP port bound until the pair
    /// is dropped. `None` after the data socket was taken.
    #[must_use]
    pub fn take_data(&mut self) -> Option<UdpSocket> {
        self.data.take()
    }

    /// Hand the RTCP socket over, keeping the data port bound until the pair
    /// is dropped. `None` after the RTCP socket was taken.
    #[must_use]
    pub fn take_rtcp(&mut self) -> Option<UdpSocket> {
        self.rtcp.take()
    }

    /// Take both bound sockets: the data socket on `port` and the RTCP socket
    /// on `port + 1`.
    #[must_use]
    pub fn into_sockets(self) -> (UdpSocket, UdpSocket) {
        (
            self.data.expect("the data socket was already taken"),
            self.rtcp.expect("the RTCP socket was already taken"),
        )
    }

    /// Drop the data socket so another process (a tool binding `port`) can
    /// take it, keeping `port + 1` bound; returns the port.
    #[must_use]
    pub fn release_data(mut self) -> (u16, Self) {
        self.data = None;
        (self.port, self)
    }
}

/// A TCP port that was free on loopback a moment ago.
///
/// # Panics
/// If no loopback listener can be bound.
#[must_use]
pub fn free_tcp_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind a free TCP port")
        .local_addr()
        .expect("local addr")
        .port()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_refusing_port_refuses_and_is_below_every_ephemeral_range() {
        let port = super::refusing_tcp_port();
        const LOWEST_EPHEMERAL: u16 = 32_768;
        assert!(port < LOWEST_EPHEMERAL, "{port} is in an ephemeral range");
        let refused = std::net::TcpStream::connect(("127.0.0.1", port));
        assert_eq!(
            refused.expect_err("refused").kind(),
            std::io::ErrorKind::ConnectionRefused
        );
    }

    #[test]
    fn no_single_port_is_handed_out_next_to_another() {
        let ports: Vec<u16> = (0..50).map(|_| super::free_udp_port()).collect();
        for (n, a) in ports.iter().enumerate() {
            for b in &ports[n + 1..] {
                assert!(
                    a.abs_diff(*b) > 1,
                    "{a} and {b} are neighbours: a tool binding {a} and {a}+1 (RTP and RTCP) \
                     fails when a sibling holds the other"
                );
            }
        }
    }

    use super::{
        REQUIRE_EXTERNAL_TOOLS, WhipSupport, classify_whip, gate, lists_demuxer, tool_env_name,
    };

    const WHIP: &str = " E  whip            WHIP(WebRTC-HTTP ingestion protocol) muxer";

    #[test]
    fn a_normally_dropped_watchdog_kills_its_server() {
        let mut command = std::process::Command::new("sleep");
        command.arg("300");
        let child = super::spawn_tied_to_parent(
            &command,
            std::process::Stdio::null(),
            std::process::Stdio::null(),
        )
        .expect("spawn watched process");
        let pid = child.pid;
        assert!(!super::process_exited(pid), "server {pid} exited at once");
        drop(child);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !super::process_exited(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "server {pid} survived a normal drop"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let comm = super::output_of(std::process::Command::new("ps").args([
            "-p",
            &pid.to_string(),
            "-o",
            "comm=",
        ]))
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default();
        assert_ne!(comm, "sleep", "PID {pid} was reused");
    }

    #[test]
    fn a_panic_under_the_spawn_lock_does_not_poison_the_next_spawn() {
        let panicked =
            std::panic::catch_unwind(|| super::serialised(|| panic!("a spawn that panics")));
        assert!(panicked.is_err());
        assert_eq!(super::serialised(|| 7), 7);
    }

    #[test]
    fn a_tool_variable_is_the_prefix_and_the_upper_cased_name() {
        assert_eq!(tool_env_name("ffprobe"), "RUST_BROADCAST_FFPROBE");
        assert_eq!(
            tool_env_name("srt-live-transmit"),
            "RUST_BROADCAST_SRT_LIVE_TRANSMIT"
        );
        assert_eq!(tool_env_name("mediamtx"), "RUST_BROADCAST_MEDIAMTX");
    }

    #[test]
    fn a_demuxer_listing_is_read_by_flag_and_exact_name() {
        let listing = " D  dash            Dynamic Adaptive Streaming over HTTP\n D  webm_dash_manifest WebM DASH Manifest\n";
        assert!(lists_demuxer(listing, "dash"));
        assert!(!lists_demuxer(
            " D  webm_dash_manifest WebM DASH Manifest\n",
            "dash"
        ));
        assert!(!lists_demuxer(" E  dash  DASH muxer\n", "dash"));
    }

    #[test]
    fn a_gnutls_build_is_not_a_usable_publisher() {
        assert_eq!(
            classify_whip(WHIP, "    --enable-gnutls\n    --enable-libx264"),
            WhipSupport::NotOpenSsl
        );
        assert_eq!(
            classify_whip(WHIP, "--enable-openssl --enable-gnutls"),
            WhipSupport::NotOpenSsl
        );
    }

    #[test]
    fn an_openssl_build_with_the_muxer_is_usable() {
        assert_eq!(
            classify_whip(WHIP, "    --enable-openssl\n    --enable-libx264"),
            WhipSupport::Usable
        );
    }

    #[test]
    fn a_build_without_the_muxer_is_reported_first() {
        assert_eq!(
            classify_whip(" E  rtp  RTP output", "--enable-gnutls"),
            WhipSupport::NoMuxer
        );
    }

    const SITE: &str = "SOME_TOOL_REQUIRE";

    #[test]
    fn a_present_tool_is_never_a_failure() {
        gate(true, "ffprobe", SITE, false, false);
        gate(true, "ffprobe", SITE, true, false);
        gate(true, "ffprobe", SITE, false, true);
    }

    #[test]
    fn an_absent_tool_returns_an_unrequired_skip() {
        gate(false, "ffprobe", SITE, false, false);
    }

    #[test]
    #[should_panic(
        expected = "external oracle `ffprobe` is not on PATH and SOME_TOOL_REQUIRE is set"
    )]
    fn the_site_switch_turns_an_absent_tool_into_a_failure() {
        gate(false, "ffprobe", SITE, true, false);
    }

    #[test]
    #[should_panic(
        expected = "external oracle `MP4Box` is not on PATH and REQUIRE_EXTERNAL_TOOLS is set"
    )]
    fn the_global_switch_turns_an_absent_tool_into_a_failure() {
        gate(false, "MP4Box", SITE, false, true);
    }

    #[test]
    fn the_global_switch_is_named_require_external_tools() {
        assert_eq!(REQUIRE_EXTERNAL_TOOLS, "REQUIRE_EXTERNAL_TOOLS");
    }
}
