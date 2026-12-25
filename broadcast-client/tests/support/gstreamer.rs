//! GStreamer's RTSP server as the one independent peer of both RTSP versions, run by the Python that
//! `RUST_BROADCAST_GST_PYTHON` names, else `python3`, which needs GStreamer's bindings. Without them a
//! test skips, and fails under `REQUIRE_GSTREAMER` or `REQUIRE_EXTERNAL_TOOLS`. The server is LGPL and is
//! only run, never read or linked.

use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use test_fixtures::process::{
    KillOnDrop, Scratch, output_bounded, require_capability, scratch_dir, spawn_group, tool,
};

const REQUIRE: &str = "REQUIRE_GSTREAMER";
const PYTHON_ENV: &str = "RUST_BROADCAST_GST_PYTHON";
const HANG_GUARD: Duration = Duration::from_secs(30);
const SCRIPT: &str = "server.py";

fn command(python: &OsString, scratch: &Scratch) -> Command {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/oracle/gstreamer")
        .join(SCRIPT);
    let mut command = Command::new(python);
    command
        .arg("-I")
        .arg(script)
        .env("GST_REGISTRY", scratch.join("registry.bin"));
    command
}

pub fn python() -> Option<OsString> {
    let python = match std::env::var_os(PYTHON_ENV) {
        Some(_) => tool("gst-python"),
        None => tool("python3"),
    };
    let scratch = scratch_dir("gstreamer-probe");
    let probe = output_bounded(command(&python, &scratch).arg("--probe"), HANG_GUARD);
    let found = match probe {
        Ok(output) if output.status.success() && output.stdout.starts_with(b"GStreamer") => {
            Ok(python)
        }
        Ok(output) => Err(format!(
            "{python:?} cannot run GStreamer ({PYTHON_ENV} names another Python): {}",
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .last()
                .unwrap_or_default()
        )),
        Err(error) => Err(format!("{python:?} does not run: {error}")),
    };
    require_capability(found, REQUIRE)
}

pub struct Server {
    pub port: u16,
    pub version: String,
    _process: KillOnDrop,
    _scratch: Scratch,
}

fn field(line: &str, name: &str) -> Option<String> {
    let (_, value) = line.split_once(&format!("\"{name}\": "))?;
    let value = value.split([',', '}']).next()?;
    Some(value.trim_matches('"').to_owned())
}

impl Server {
    /// Serves `/h264` and `/hevc`, behind Digest credentials when `credentials` is given.
    pub fn start(python: &OsString, credentials: Option<(&str, &str)>) -> Self {
        let scratch = scratch_dir("gstreamer-server");
        let mut server = command(python, &scratch);
        server
            .arg("--h264")
            .arg(test_fixtures::path("mkv/h264-aac.mkv"))
            .arg("--hevc")
            .arg(test_fixtures::path("mkv/hevc-aac.mkv"));
        if let Some((user, password)) = credentials {
            server.args(["--user", user, "--password", password]);
        }
        let mut process = spawn_group(
            server
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )
        .expect("the server starts");
        let stdout = process.0.stdout.take().expect("a pipe");
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    return;
                }
            }
        });
        let first = lines.recv_timeout(HANG_GUARD).expect("the server listens");
        Self {
            port: field(&first, "port")
                .expect("a port")
                .parse()
                .expect("a number"),
            version: field(&first, "version").expect("a version"),
            _process: process,
            _scratch: scratch,
        }
    }

    pub fn url(&self, mount: &str) -> String {
        format!("rtsp://127.0.0.1:{}{mount}", self.port)
    }
}
