use test_fixtures::process::{free_udp_port, spawn_group};

const LIBSRT_SPAWN_ATTEMPTS: usize = 6;
const LIBSRT_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// With `-loglevel:debug -lfa:chn-mgmt`, `srt-live-transmit` 1.5.x prints
/// `D:SRT.km: CHANNEL: Bound to local address: 0.0.0.0:<port>` once its SRT
/// socket owns the port, and exits with `srt_bind` failure if it could not.
const LIBSRT_BOUND_LINE: &str = "Bound to local address";

/// With `-verbose`, `srt-live-transmit` 1.5.x opens its `udp://` source before
/// the SRT target and prints `Opening SRT target ...` only once that source is
/// bound; a taken port prints `Binding address for UDP: Address already in use`
/// and exits instead. libsrt does not set `SO_REUSEADDR` on that source.
const LIBSRT_UDP_SOURCE_BOUND_LINE: &str = "Opening SRT target";

/// The two lines `srt-live-transmit` 1.5.x prints when a port it was told to
/// bind is already taken: the `udp://` source reports the OS error itself, and
/// an SRT listener or rendezvous socket reports a failed `srt_bind`. Any other
/// early exit is a defect of the test, never retried.
const LIBSRT_BIND_FAILED_LINES: [&str; 2] = [
    "Binding address for UDP: Address already in use",
    "error: srt_bind: Connection setup failure",
];

static LIBSRT_STDERR: std::sync::Mutex<Vec<(u16, Vec<String>)>> = std::sync::Mutex::new(Vec::new());

/// Spawns `srt-live-transmit` with the arguments `args(port)` for a port picked
/// here, and returns once its stderr has shown every line of `ready`. The port
/// is released before the external process binds it, so another process can
/// take it in between and libsrt then exits printing one of
/// `LIBSRT_BIND_FAILED_LINES`; only that exit is retried, with a new port, at
/// most `LIBSRT_SPAWN_ATTEMPTS` times. Any other exit fails the test with the
/// tool's stderr.
fn spawn_libsrt_ready(
    ready: &[&str],
    args: impl Fn(u16) -> Vec<String>,
) -> (test_fixtures::process::KillOnDrop, u16) {
    let mut bind_failures = Vec::new();
    for _ in 0..LIBSRT_SPAWN_ATTEMPTS {
        let mut captured = Vec::new();
        let port = free_udp_port();
        let mut cmd = std::process::Command::new(test_fixtures::process::tool("srt-live-transmit"));
        cmd.args(["-verbose", "-loglevel:debug", "-lfa:chn-mgmt"])
            .args(args(port))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        let mut child = spawn_group(&mut cmd).expect("spawn srt-live-transmit");
        let stderr = child.0.stderr.take().expect("piped stderr");
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                let mut logs = LIBSRT_STDERR
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match logs.iter_mut().find(|(p, _)| *p == port) {
                    Some((_, lines)) => lines.push(line.clone()),
                    None => logs.push((port, vec![line.clone()])),
                }
                drop(logs);
                let _ = tx.send(line);
            }
        });
        let mut pending: Vec<&str> = ready.to_vec();
        let deadline = std::time::Instant::now() + LIBSRT_READY_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left) {
                Ok(line) => {
                    pending.retain(|marker| !line.contains(marker));
                    captured.push(line);
                    if pending.is_empty() {
                        return (child, port);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = child.0.wait();
                    assert!(
                        captured.iter().any(|line| LIBSRT_BIND_FAILED_LINES
                            .iter()
                            .any(|failed| line.contains(failed))),
                        "srt-live-transmit exited before reporting {pending:?} for a reason other than a taken port; stderr:\n{}",
                        captured.join("\n")
                    );
                    bind_failures.push(port);
                    break;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    child.kill_group();
                    panic!(
                        "srt-live-transmit never reported {pending:?}; stderr:\n{}",
                        captured.join("\n")
                    );
                }
            }
        }
    }
    panic!(
        "srt-live-transmit could not bind any of {bind_failures:?} before reporting {ready:?}"
    );
}
