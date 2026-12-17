//! A throw-away `mediamtx` (MIT, an independent RTSP and WebRTC implementation) on ephemeral
//! loopback ports, killed on drop. Every protocol except the ones a test asks for is off.

use std::process::{Command, Stdio};
use std::time::Duration;

use test_fixtures::process::{
    ParentTied, free_tcp_port, free_udp_port, scratch_dir, spawn_tied_to_parent,
};

const READY_WAIT: Duration = Duration::from_secs(60);
const READY_POLL: Duration = Duration::from_millis(50);
const START_ATTEMPTS: usize = 4;

#[doc = "Test-only item."]
pub fn process_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[doc = "Test-only item."]
pub fn kill_pid(pid: u32) {
    let _ = Command::new("kill")
        .args(["-9", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[doc = "Test-only item."]
pub fn available() -> bool {
    test_fixtures::process::tool_available("mediamtx", "--version")
}

#[doc = "Test-only item."]
#[derive(Clone, Copy, Debug)]
pub struct Ports {
    #[doc = "Test-only item."]
    pub rtsp: u16,
    #[doc = "Test-only item."]
    pub rtmp: u16,
    #[doc = "Test-only item."]
    pub webrtc: u16,
    #[doc = "Test-only item."]
    pub webrtc_udp: u16,
}

#[doc = "Test-only item."]
pub fn fresh_ports(rtmp: bool) -> Ports {
    Ports {
        rtsp: free_tcp_port(),
        rtmp: if rtmp { free_tcp_port() } else { 0 },
        webrtc: free_tcp_port(),
        webrtc_udp: free_udp_port(),
    }
}

#[doc = "Test-only item."]
pub struct Mediamtx {
    server: ParentTied,
    #[doc = "Test-only item."]
    pub rtsp_port: u16,
    #[doc = "Test-only item."]
    pub webrtc_port: u16,
    #[doc = "Test-only item."]
    pub rtmp_port: u16,
    dir: test_fixtures::process::Scratch,
}

impl Mediamtx {
    /// `paths` is the YAML body under `paths:` (two-space indented entries), `webrtc` turns on the
    /// WHIP/WHEP server.
    pub fn start(tag: &str, webrtc: bool, paths: &str) -> Self {
        Self::start_with_ports(tag, webrtc, false, paths, READY_WAIT, fresh_ports)
    }

    /// [`Self::start`] with the RTMP server on as well.
    pub fn start_rtmp(tag: &str, paths: &str) -> Self {
        Self::start_with_ports(tag, false, true, paths, READY_WAIT, fresh_ports)
    }

    /// Starts a server on the caller's ports, with the caller's readiness deadline. A start whose
    /// log never names its listener (process exited, port taken, slow bind) is killed and retried
    /// on a fresh set of ports.
    pub fn start_with_ports(
        tag: &str,
        webrtc: bool,
        rtmp: bool,
        paths: &str,
        ready: Duration,
        port: impl FnMut(bool) -> Ports,
    ) -> Self {
        Self::start_with_ports_and_config(tag, webrtc, rtmp, paths, ready, port, |_| {})
    }

    /// [`Self::start_with_ports`] with a hook that may corrupt one attempt's config.
    pub fn start_with_ports_and_config(
        tag: &str,
        webrtc: bool,
        rtmp: bool,
        paths: &str,
        ready: Duration,
        mut port: impl FnMut(bool) -> Ports,
        mut patch: impl FnMut(&mut String),
    ) -> Self {
        let mut last = String::new();
        for _ in 0..START_ATTEMPTS {
            match Self::launch(tag, webrtc, rtmp, paths, ready, port(rtmp), &mut patch) {
                Ok(server) => return server,
                Err((server, error)) => {
                    kill_pid(server.pid());
                    last = format!("{error}\n{}", server.log());
                }
            }
        }
        panic!("mediamtx never started after {START_ATTEMPTS} attempts\n{last}");
    }

    fn launch(
        tag: &str,
        webrtc: bool,
        rtmp: bool,
        paths: &str,
        ready: Duration,
        ports: Ports,
        patch: &mut impl FnMut(&mut String),
    ) -> Result<Self, (Box<Self>, String)> {
        let Ports {
            rtsp: rtsp_port,
            rtmp: rtmp_port,
            webrtc: webrtc_port,
            webrtc_udp: webrtc_udp_port,
        } = ports;
        let rtmp_flag = if rtmp { "yes" } else { "no" };
        let dir = scratch_dir(&format!("mediamtx-{tag}"));
        let webrtc_flag = if webrtc { "yes" } else { "no" };
        let mut config = format!(
            "logLevel: debug\n\
             logDestinations: [stdout]\n\
             api: no\n\
             metrics: no\n\
             pprof: no\n\
             playback: no\n\
             rtsp: yes\n\
             rtspAddress: :{rtsp_port}\n\
             rtspTransports: [tcp]\n\
             rtspEncryption: \"no\"\n\
             rtmp: {rtmp_flag}\n\
             rtmpAddress: :{rtmp_port}\n\
             rtmpEncryption: \"no\"\n\
             moq: no\n\
             hls: no\n\
             srt: no\n\
             webrtc: {webrtc_flag}\n\
             webrtcAddress: 127.0.0.1:{webrtc_port}\n\
             webrtcLocalUDPAddress: 127.0.0.1:{webrtc_udp_port}\n\
             webrtcLocalTCPAddress: \"\"\n\
             webrtcAdditionalHosts: [127.0.0.1]\n\
             authMethod: internal\n\
             authInternalUsers:\n\
             \x20\x20- user: any\n\
             \x20\x20\x20\x20pass:\n\
             \x20\x20\x20\x20ips: []\n\
             \x20\x20\x20\x20permissions:\n\
             \x20\x20\x20\x20\x20\x20- action: publish\n\
             \x20\x20\x20\x20\x20\x20- action: read\n\
             paths:\n{paths}"
        );
        patch(&mut config);
        let config_path = dir.join("mediamtx.yml");
        std::fs::write(&config_path, config).expect("write mediamtx config");
        let log = std::fs::File::create(dir.join("mediamtx.log")).expect("mediamtx log");
        let log_err = log.try_clone().expect("clone log handle");
        let mut command = Command::new(test_fixtures::process::tool("mediamtx"));
        command.arg(&config_path).current_dir(&dir);
        let server = spawn_tied_to_parent(&command, Stdio::from(log), Stdio::from(log_err))
            .expect("spawn mediamtx");
        let me = Self {
            server,
            rtsp_port,
            webrtc_port,
            rtmp_port,
            dir,
        };
        if let Err(error) = me.wait_for_start("RTSP", rtsp_port, ready) {
            return Err((Box::new(me), error));
        }
        if rtmp && let Err(error) = me.wait_for_start("RTMP", rtmp_port, ready) {
            return Err((Box::new(me), error));
        }
        if webrtc && let Err(error) = me.wait_for_start("WebRTC", webrtc_port, ready) {
            return Err((Box::new(me), error));
        }
        Ok(me)
    }

    fn wait_for_start(&self, protocol: &str, port: u16, ready: Duration) -> Result<(), String> {
        let needle = format!("[{protocol}] started with listener");
        let port_token = format!(":{port}");
        let deadline = std::time::Instant::now() + ready;
        loop {
            let log = self.log();
            let started = log
                .lines()
                .any(|line| line.contains(&needle) && line.contains(&port_token));
            if started && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return Ok(());
            }
            if !process_alive(self.pid()) {
                return Err(format!("mediamtx exited before opening port {port}"));
            }
            if std::time::Instant::now() >= deadline {
                return Err(format!("mediamtx never opened port {port}"));
            }
            std::thread::sleep(READY_POLL);
        }
    }

    /// Wait until the log holds `needle`; panics with the log after `limit`.
    pub fn wait_for_log(&self, needle: &str, limit: Duration) {
        let deadline = std::time::Instant::now() + limit;
        while !self.log().contains(needle) {
            assert!(
                std::time::Instant::now() < deadline,
                "mediamtx never logged {needle:?}\n{}",
                self.log()
            );
            std::thread::sleep(READY_POLL);
        }
    }

    #[doc = "Test-only item."]
    pub fn pid(&self) -> u32 {
        self.server.pid
    }

    #[doc = "Test-only item."]
    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("mediamtx.log")).unwrap_or_default()
    }

    #[doc = "Test-only item."]
    pub fn rtmp_url(&self, path: &str) -> String {
        format!("rtmp://127.0.0.1:{}/{path}", self.rtmp_port)
    }

    #[doc = "Test-only item."]
    pub fn rtsp_url(&self, path: &str) -> String {
        format!("rtsp://127.0.0.1:{}/{path}", self.rtsp_port)
    }
}
