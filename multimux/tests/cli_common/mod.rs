use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use test_fixtures::process::{free_tcp_port, output_bounded};

const RUN_DEADLINE: Duration = Duration::from_secs(20);

pub fn loopback() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], free_tcp_port()))
}

pub fn run_config(path: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_multimux"));
    command.arg("--config").arg(path).stdin(Stdio::null());
    output_bounded(&mut command, RUN_DEADLINE).expect("run the program")
}

pub fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}
