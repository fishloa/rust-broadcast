//! A hostile RTSP 2.0 server cannot make the session hold more than it was sent in one read, whatever
//! it sends: the process-wide peak allocator watches a pull that is flooded while its host reads every
//! event. RTSP 1.0 is flooded with the same for comparison.

#![cfg(target_pointer_width = "64")]

use std::sync::Mutex;

use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
use broadcast_client::{Action, Config, ConnId, Event, Session};
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use url::Url;

#[global_allocator]
static ALLOCATOR: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();
static WINDOW: Mutex<()> = Mutex::new(());

const URL: &str = "rtsp://a.test/live";
const READ: usize = 64 * 1024;
const FLOOD: usize = 8 << 20;
/// Half the flood: what a message that is not complete may hold (`max_inbound_bytes`) and the events of
/// one read.
const BUDGET: usize = 4 << 20;
const STEP_US: u64 = 1_000;
const SDP: &str = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=x\r\nt=0 0\r\nm=audio 0 RTP/AVP 97\r\n\
                   a=rtpmap:97 mpeg4-generic/44100/1\r\n\
                   a=fmtp:97 streamtype=5; profile-level-id=1; mode=AAC-hbr; config=1208; sizeLength=13; \
                   indexLength=3; indexDeltaLength=3\r\na=control:trackID=1\r\n";

struct Pull {
    session: Session,
    version: &'static str,
    now: u64,
    conn: Option<ConnId>,
    connects: usize,
    played: usize,
    events: usize,
}

impl Pull {
    fn new(version: &'static str) -> Self {
        let mut config: Config = test_harness::client::config();
        if version == "RTSP/2.0" {
            let settings = Rtsp2Settings::preset(Profile::Device);
            config = config.with_rtsp_version(RtspVersionPolicy::Rtsp2Only(settings));
        }
        let url = Url::parse(URL).expect("a URL");
        Self {
            session: Session::open(url, config, Instant::ZERO).expect("opens"),
            version,
            now: 0,
            conn: None,
            connects: 0,
            played: 0,
            events: 0,
        }
    }

    fn give(&mut self, bytes: &[u8]) {
        if let Some(conn) = self.conn {
            self.session
                .on_data(conn, bytes, Instant::from_micros(self.now));
        }
    }

    fn answer(&mut self, request: &str) {
        let cseq = request
            .lines()
            .find_map(|line| line.strip_prefix("CSeq: "))
            .expect("a CSeq");
        let session = "Session: abcdefgh12;timeout=60\r\n";
        let (headers, body) = match request.split(' ').next().unwrap_or_default() {
            "DESCRIBE" => (
                format!(
                    "Content-Type: application/sdp\r\nContent-Length: {}\r\n",
                    SDP.len()
                ),
                SDP,
            ),
            "SETUP" => (
                format!("{session}Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n"),
                "",
            ),
            "PLAY" => {
                self.played += 1;
                (session.to_owned(), "")
            }
            _ => (String::new(), ""),
        };
        let version = self.version;
        self.give(format!("{version} 200 OK\r\nCSeq: {cseq}\r\n{headers}\r\n{body}").as_bytes());
    }

    fn drain(&mut self) {
        while let Some(action) = self.session.poll(Instant::from_micros(self.now)) {
            match action {
                Action::TcpConnect { conn, .. } => {
                    self.conn = Some(conn);
                    self.connects += 1;
                    self.session
                        .on_connected(conn, Instant::from_micros(self.now));
                }
                Action::Send { bytes, .. } if !bytes.starts_with(b"RTSP/") => {
                    self.answer(&String::from_utf8_lossy(&bytes));
                }
                Action::Close { .. } => self.conn = None,
                _ => {}
            }
        }
        while let Some(event) = self.session.next_event() {
            self.events += usize::from(!matches!(event, Event::Sample { .. }));
        }
    }
}

fn floods(version: &str) -> Vec<(&'static str, Vec<u8>)> {
    let request = |method: &str, headers: &str| {
        format!("{method} {URL} {version}\r\nCSeq: 5\r\nSession: abcdefgh12\r\n{headers}\r\n")
            .into_bytes()
    };
    vec![
        ("empty frames nobody asked for", b"$\x09\x00\x00".to_vec()),
        ("empty frames of the track", b"$\x00\x00\x00".to_vec()),
        ("RTP that is none", b"$\x00\x00\x03abc".to_vec()),
        ("RTCP that is none", b"$\x01\x00\x03abc".to_vec()),
        (
            "answers to nothing",
            format!("{version} 200 OK\r\nCSeq: 9999\r\n\r\n").into_bytes(),
        ),
        ("OPTIONS", request("OPTIONS", "")),
        ("unknown requests", request("BREW", "")),
        (
            "PLAY_NOTIFY",
            request("PLAY_NOTIFY", "Notify-Reason: scale-change\r\nScale: 2\r\n"),
        ),
        (
            "REDIRECT for much later",
            request(
                "REDIRECT",
                "Date: Fri, 25 Dec 2026 12:00:00 GMT\r\nLocation: rtsp://b.test/x\r\n\
                 Terminate-Reason: Server-Admin;time=20270101T000000Z\r\n",
            ),
        ),
        ("junk", b"x".to_vec()),
        (
            "one header line without end",
            b"X-Pad: qqqqqqqqqqqqqq".to_vec(),
        ),
        (
            "broken headers",
            format!("{version} 200 OK\r\nCSeq: 1\r\nSession: ;;;\r\nRTP-Info: ,,,\r\n\r\n")
                .into_bytes(),
        ),
    ]
}

#[test]
fn a_flood_is_held_one_read_at_a_time() {
    let _window = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    for version in ["RTSP/1.0", "RTSP/2.0"] {
        for (name, unit) in floods(version) {
            let mut pull = Pull::new(version);
            pull.drain();
            assert_eq!(pull.played, 1, "{version} {name}: it plays first");
            let read: Vec<u8> = unit.iter().copied().cycle().take(READ).collect();
            let (peak, ()) = ALLOCATOR.peak_during(|| {
                for _ in 0..FLOOD / READ {
                    pull.now += STEP_US;
                    pull.give(&read);
                    pull.drain();
                }
            });
            println!(
                "{version} {name}: peak {} KiB, {} events, {} connections",
                peak >> 10,
                pull.events,
                pull.connects
            );
            assert!(peak < BUDGET, "{version} {name}: {peak} bytes live");
            // The whole flood takes less than a second: no connection but those the backoff allows.
            assert!(pull.connects <= 3, "{version} {name}: {}", pull.connects);
        }
    }
}
