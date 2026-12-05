//! A throw-away `mediamtx` (MIT, an independent RTSP and WebRTC implementation) on ephemeral
//! loopback ports, killed on drop. Every protocol except the ones a test asks for is off.

use std::process::{Command, Stdio};
use std::time::Duration;

use test_fixtures::process::{
    KillOnDrop, free_tcp_port, free_udp_port, scratch_dir,
};

const READY_WAIT: Duration = Duration::from_secs(60);
const READY_POLL: Duration = Duration::from_millis(50);

pub fn available() -> bool {
    test_fixtures::process::tool_available("mediamtx", "--version")
}

pub struct Mediamtx {
    child: KillOnDrop,
    pub rtsp_port: u16,
    pub webrtc_port: u16,
    dir: test_fixtures::process::Scratch,
}

impl Mediamtx {
    /// `paths` is the YAML body under `paths:` (two-space indented entries), `webrtc` turns on the
    /// WHIP/WHEP server.
    pub fn start(tag: &str, webrtc: bool, paths: &str) -> Self {
        let rtsp_port = free_tcp_port();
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
             rtmp: no\n\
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
        let child = KillOnDrop(
            Command::new(test_fixtures::process::tool("mediamtx"))
                .arg(&config_path)
                .stdin(Stdio::null())
                .stdout(Stdio::from(log))
                .stderr(Stdio::from(log_err))
                .spawn()
                .expect("spawn mediamtx"),
        );
        let me = Self {
            child,
            rtsp_port,
            webrtc_port,
            dir,
        };
        me.wait_for_port(rtsp_port);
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

    pub fn pid(&self) -> u32 {
        self.child.0.id()
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("mediamtx.log")).unwrap_or_default()
    }

    pub fn rtsp_url(&self, path: &str) -> String {
        format!("rtsp://127.0.0.1:{}/{path}", self.rtsp_port)
    }

    #[cfg(all(feature = "whip", feature = "test-hooks"))]
    pub fn whip_url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{path}/whip", self.webrtc_port)
    }

    #[cfg(all(feature = "whip", feature = "test-hooks"))]
    pub fn whep_url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{path}/whep", self.webrtc_port)
    }
}
