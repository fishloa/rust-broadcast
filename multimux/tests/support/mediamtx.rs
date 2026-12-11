//! A throw-away `mediamtx` (MIT, an independent RTSP and WebRTC implementation) on ephemeral
//! loopback ports, killed on drop. Every protocol except the ones a test asks for is off.

use std::process::{Command, Stdio};
use std::time::Duration;

use test_fixtures::process::{
    ParentTied, free_tcp_port, free_udp_port, scratch_dir, spawn_tied_to_parent,
};

const READY_WAIT: Duration = Duration::from_secs(60);
const READY_POLL: Duration = Duration::from_millis(50);

#[doc = "Test-only item."]
pub fn available() -> bool {
    test_fixtures::process::tool_available("mediamtx", "--version")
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
        Self::launch(tag, webrtc, false, paths)
    }

    /// [`Self::start`] with the RTMP server on as well.
    pub fn start_rtmp(tag: &str, paths: &str) -> Self {
        Self::launch(tag, false, true, paths)
    }

    fn launch(tag: &str, webrtc: bool, rtmp: bool, paths: &str) -> Self {
        let rtsp_port = free_tcp_port();
        let rtmp_port = free_tcp_port();
        let rtmp_flag = if rtmp { "yes" } else { "no" };
        let webrtc_port = free_tcp_port();
        let webrtc_udp_port = free_udp_port();
        let dir = scratch_dir(&format!("mediamtx-{tag}"));
        let webrtc_flag = if webrtc { "yes" } else { "no" };
        let config = format!(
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
        me.wait_for_port(rtsp_port);
        if rtmp {
            me.wait_for_port(rtmp_port);
        }
        if webrtc {
            me.wait_for_port(me.webrtc_port);
        }
        me
    }

    fn wait_for_port(&self, port: u16) {
        let deadline = std::time::Instant::now() + READY_WAIT;
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                std::time::Instant::now() < deadline,
                "mediamtx never opened port {port}\n{}",
                self.log()
            );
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
