//! Recorded behaviour of the RTSP (1.0 and 2.0) and RTMP sources: for a series of real sessions,
//! what the session does at every step, as the code is today. Every action and every event the
//! session surfaces is timed with the host clock it came out at (`@<microseconds> ...`), and the
//! recording lives in `golden/client/engines-sessions.txt`. A change to a source shows here, and
//! each difference that is an improvement is written down in the report with its reason.
//! `REGENERATE_CLIENT_SESSIONS=1` rewrites the file (never in CI).

use crate::support;

use core::time::Duration;
use std::fmt::Write as _;
use std::sync::OnceLock;

use broadcast_auth::Credentials;
use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
use broadcast_client::{Action, Config, ConnId, Event, Session, TransportError};
use broadcast_core::stage::Instant;
use support::rtsp_host::{BASE_URL, MediaFixture, quiet_config};
use url::Url;

const GOLDEN: &str = "golden/client/engines-sessions.txt";
const REGENERATE_ENV: &str = "REGENERATE_CLIENT_SESSIONS";

const SEC: u64 = 1_000_000;
const USER: &str = "admin";
const PASSWORD: &str = "s3cret";
const SOME_FRAMES: usize = 8;
const RUNAWAY_LIMIT: usize = 20_000;
const DIGESTED_TRACKS: u32 = 4;

fn at(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn fixture() -> &'static MediaFixture {
    static FIXTURE: OnceLock<MediaFixture> = OnceLock::new();
    FIXTURE.get_or_init(MediaFixture::load)
}

fn frames() -> Vec<Vec<u8>> {
    fixture().frames().into_iter().take(SOME_FRAMES).collect()
}
fn settings() -> Rtsp2Settings {
    Rtsp2Settings::preset(broadcast_core::Profile::Device)
}

fn v1() -> Config {
    quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp1Only)
}
fn preferred() -> Config {
    quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Preferred(settings()))
}
fn only() -> Config {
    quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Only(settings()))
}

fn mask_digest(text: &str) -> String {
    const RANDOM: [&str; 4] = [" nonce=\"", "cnonce=\"", "response=\"", "opaque=\""];
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = RANDOM
        .iter()
        .filter_map(|name| Some(rest.find(name)? + name.len()))
        .min()
    {
        out.push_str(&rest[..at]);
        out.push('*');
        rest = &rest[at..];
        if let Some(close) = rest.find('"') {
            rest = &rest[close..];
        }
    }
    out + rest
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn render_action(out: &mut String, now: u64, action: &Action) {
    match action {
        Action::Send { conn, bytes } => {
            let text = String::from_utf8_lossy(bytes)
                .replace('\r', "\\r")
                .replace('\n', "\\n");
            let _ = writeln!(out, "@{now} send {conn:?} {}", mask_digest(&text));
        }
        Action::HttpRequest {
            conn,
            method,
            url,
            headers,
            ..
        } => {
            let mut names: Vec<&str> = headers.keys().map(|k| k.as_str()).collect();
            names.sort_unstable();
            let _ = writeln!(out, "@{now} http {conn:?} {method} {url} headers={names:?}");
            for value in headers.get_all(http::header::AUTHORIZATION) {
                let text = String::from_utf8_lossy(value.as_bytes());
                let shown = if text.starts_with("Digest ") {
                    "Digest *".to_owned()
                } else {
                    text.to_string()
                };
                let _ = writeln!(out, "@{now} http-authorization {shown}");
            }
        }
        other => {
            let _ = writeln!(out, "@{now} {other:?}");
        }
    }
}

fn render_event(out: &mut String, now: u64, event: &Event) {
    match event {
        Event::Sample { track, sample, .. } => {
            let identity = if track.value() <= DIGESTED_TRACKS {
                format!("fnv={:016x}", fnv(&sample.data))
            } else {
                format!("len={}", sample.data.len())
            };
            let _ = writeln!(
                out,
                "@{now} sample track={} dts={:?} pts={:?} {identity} sync={}",
                track.value(),
                sample.timing.and_then(|t| t.dts()),
                sample.timing.and_then(|t| t.pts()),
                sample.flags.is_sync,
            );
        }
        Event::Tracks(specs) => {
            let ids: Vec<u32> = specs.iter().map(|s| s.track_id.value()).collect();
            let _ = writeln!(out, "@{now} tracks ids={ids:?}");
        }
        Event::Damage(damage) => {
            let _ = writeln!(
                out,
                "@{now} damage kind={:?} severity={:?} what={:?}",
                damage.kind(),
                damage.severity(),
                damage.what()
            );
        }
        Event::AvSync(sync) => {
            let _ = writeln!(out, "@{now} avsync {sync:?}");
        }
        Event::Error { kind, fatal } => {
            let _ = writeln!(
                out,
                "@{now} error kind={} fatal={fatal} detail={:?}",
                kind.name(),
                mask_digest(&format!("{kind:?}"))
            );
        }
        other => {
            let _ = writeln!(out, "@{now} event {}", mask_digest(&format!("{other:?}")));
        }
    }
}

/// A scripted RTSP server driven through a real [`Session`]: every action is taken by the host,
/// the server answers through `script`, and the requests the session sends are remembered for the
/// script to answer.
/// What a scripted RTSP server does with one request.
#[derive(Clone)]
struct Reply {
    bytes: Vec<u8>,
    close: bool,
    close_before_answer: bool,
    one_byte: bool,
    /// The same close as `close`, reported after the next poll, as a separate host call.
    close_later: bool,
}

impl From<Vec<u8>> for Reply {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            close: false,
            close_before_answer: false,
            one_byte: false,
            close_later: false,
        }
    }
}

impl Reply {
    fn then_close(mut self) -> Self {
        self.close = true;
        self
    }

    fn then_close_later(mut self) -> Self {
        self.close_later = true;
        self
    }
}

impl Reply {
    fn closing_unanswered() -> Self {
        Self {
            bytes: Vec::new(),
            close: true,
            close_before_answer: true,
            one_byte: false,
            close_later: false,
        }
    }

    fn one_byte(mut self) -> Self {
        self.one_byte = true;
        self
    }

    fn silent() -> Self {
        Self {
            bytes: Vec::new(),
            close: false,
            close_before_answer: false,
            one_byte: false,
            close_later: false,
        }
    }

    fn garbage() -> Self {
        b"\x00\x01 not rtsp at all\r\n\r\n".to_vec().into()
    }
}

type Script = Box<dyn FnMut(usize, &str, u32) -> Reply>;

struct Runner {
    session: Session,
    now: u64,
    out: String,
    conn: Option<ConnId>,
    connects: usize,
    log: Vec<(u64, String)>,
    inbound: Vec<u8>,
    script: Script,
    close_connects: bool,
    silent: bool,
    paused: bool,
    held: Vec<u8>,
    fail_next_connect: bool,
    close_after_turn: bool,
}

impl Runner {
    fn new(
        url: &str,
        config: Config,
        script: impl FnMut(usize, &str, u32) -> Reply + 'static,
    ) -> Self {
        let session = Session::open(Url::parse(url).expect("url"), config, at(0)).expect("open");
        Self {
            session,
            now: 0,
            out: String::new(),
            conn: None,
            connects: 0,
            log: Vec::new(),
            inbound: Vec::new(),
            script: Box::new(script),
            close_connects: false,
            silent: false,
            paused: false,
            held: Vec::new(),
            fail_next_connect: false,
            close_after_turn: false,
        }
    }

    fn advance_to(&mut self, us: u64) {
        assert!(us >= self.now, "clock goes back");
        self.now = us;
        self.drain();
    }

    fn drain(&mut self) {
        let mut steps = 0usize;
        loop {
            steps += 1;
            assert!(steps < RUNAWAY_LIMIT, "runaway loop at {}", self.now);
            let mut progress = false;
            let mut actions = Vec::new();
            while let Some(action) = self.session.poll(at(self.now)) {
                progress = true;
                render_action(&mut self.out, self.now, &action);
                actions.push(action);
            }
            while let Some(event) = self.session.next_event() {
                progress = true;
                render_event(&mut self.out, self.now, &event);
            }
            for action in actions {
                if self.apply(action) {
                    progress = true;
                }
            }
            if self.close_after_turn {
                self.close_after_turn = false;
                self.peer_close(None);
                progress = true;
            }
            if !progress {
                break;
            }
        }
    }

    fn apply(&mut self, action: Action) -> bool {
        match action {
            Action::TcpConnect { conn, .. } => {
                if self.fail_next_connect {
                    self.fail_next_connect = false;
                    self.session.on_closed(
                        conn,
                        Some(TransportError::other("connection refused".to_owned())),
                        at(self.now),
                    );
                    return true;
                }
                if self.close_connects {
                    return false;
                }
                self.conn = Some(conn);
                self.connects += 1;
                self.inbound.clear();
                self.session.on_connected(conn, at(self.now));
                true
            }
            Action::Send { conn, bytes } => {
                if self.conn != Some(conn) || self.silent {
                    return false;
                }
                self.inbound.extend_from_slice(&bytes);
                let mut answered = false;
                while let Some(end) = self.inbound.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&self.inbound[..end]).into_owned();
                    self.inbound.drain(..end + 4);
                    if head.starts_with("RTSP/") {
                        continue;
                    }
                    let cseq: u32 = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("cseq") {
                                v.trim().parse().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    self.log.push((self.now, head.clone()));
                    let opens = self.connects;
                    let reply = (self.script)(opens, &head, cseq);
                    answered = true;
                    let now = self.now;
                    if reply.close_before_answer {
                        self.peer_close(None);
                        return true;
                    }
                    if !reply.bytes.is_empty() {
                        if reply.one_byte {
                            for piece in reply.bytes.chunks(1) {
                                self.deliver(piece, now);
                            }
                        } else {
                            self.deliver(&reply.bytes, now);
                        }
                    }
                    if reply.close {
                        self.peer_close(None);
                    }
                    if reply.close_later {
                        self.close_after_turn = true;
                    }
                }
                answered
            }
            Action::Close { conn } => {
                if self.conn == Some(conn) {
                    self.conn = None;
                    return true;
                }
                false
            }
            Action::PauseRead { .. } => {
                self.paused = true;
                true
            }
            Action::ResumeRead { .. } => {
                self.paused = false;
                let held = std::mem::take(&mut self.held);
                if let Some(conn) = self.conn {
                    self.session.on_data(conn, &held, at(self.now));
                }
                true
            }
            _ => false,
        }
    }

    fn deliver(&mut self, bytes: &[u8], now: u64) {
        if self.paused {
            self.held.extend_from_slice(bytes);
            return;
        }
        if let Some(conn) = self.conn {
            self.session.on_data(conn, bytes, at(now));
        }
    }

    fn peer_close(&mut self, error: Option<TransportError>) {
        if let Some(conn) = self.conn.take() {
            self.session.on_closed(conn, error, at(self.now));
        }
    }

    fn give_frames(&mut self, frames: &[Vec<u8>]) {
        for frame in frames {
            let now = self.now;
            self.deliver(frame, now);
            self.drain();
        }
    }

    fn creds(&mut self) {
        self.session
            .set_credentials(Credentials::new(USER, PASSWORD), at(self.now))
            .expect("credentials");
    }
}

fn scenario(
    name: &str,
    url: &str,
    config: Config,
    out: &mut String,
    run: impl FnOnce(&mut Runner),
) {
    let _ = writeln!(out, "## {name}");
    let mut runner = Runner::new(url, config, healthy_script(60));
    run(&mut runner);
    out.push_str(&runner.out);
    let _ = writeln!(out, "## end\n");
}

fn sdp() -> String {
    fixture().sdp.clone()
}

fn scenario_with(
    name: &str,
    url: &str,
    config: Config,
    script: impl FnMut(usize, &str, u32) -> Reply + 'static,
    out: &mut String,
    run: impl FnOnce(&mut Runner),
) {
    let _ = writeln!(out, "## {name}");
    let mut runner = Runner::new(url, config, script);
    run(&mut runner);
    out.push_str(&runner.out);
    let _ = writeln!(out, "## end\n");
}

fn answer(version: &str, code: u16, cseq: u32, headers: &str, body: &str) -> Vec<u8> {
    let reason = match code {
        200 => "OK",
        301 => "Moved Permanently",
        302 => "Found",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        454 => "Session Not Found",
        455 => "Method Not Valid",
        503 => "Service Unavailable",
        505 => "RTSP Version Not Supported",
        _ => "Status",
    };
    let mut out = format!("{version} {code} {reason}\r\nCSeq: {cseq}\r\n{headers}");
    if !body.is_empty() {
        let _ = write!(out, "Content-Length: {}\r\n", body.len());
    }
    out.push_str("\r\n");
    out.push_str(body);
    out.into_bytes()
}

fn header_of<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// A server that answers every request of a 1.0 (or downgraded 2.0) session as the fixture says.
fn healthy_script(timeout: u32) -> impl FnMut(usize, &str, u32) -> Reply + 'static {
    let sdp_text = sdp();
    move |_connects, head, cseq| {
        let is_2_0 = head.lines().next().is_some_and(|l| l.ends_with("RTSP/2.0"));
        let version = if is_2_0 { "RTSP/2.0" } else { "RTSP/1.0" };
        let method = head.split_whitespace().next().unwrap_or_default();
        let answered = match method {
            "OPTIONS" => answer(
                version,
                200,
                cseq,
                "Public: OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN, GET_PARAMETER, SET_PARAMETER\r\n",
                "",
            ),
            "DESCRIBE" => answer(
                version,
                200,
                cseq,
                &format!("Content-Base: {BASE_URL}\r\nContent-Type: application/sdp\r\n"),
                &sdp_text,
            ),
            "SETUP" => {
                let channels = header_of(head, "Transport")
                    .and_then(|t| {
                        t.split(';')
                            .find_map(|p| p.trim_matches('"').strip_prefix("interleaved="))
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| "0-1".to_owned());
                answer(
                    version,
                    200,
                    cseq,
                    &format!(
                        "Transport: RTP/AVP/TCP;unicast;interleaved={channels}\r\nSession: A1B2C3D4;timeout={timeout}\r\nAccept-Ranges: npt\r\nMedia-Properties: No-Seeking, Time-Progressing, Time-Duration=0.0\r\n"
                    ),
                    "",
                )
            }
            "PLAY" => answer(
                version,
                200,
                cseq,
                "Session: A1B2C3D4\r\nRange: npt=0.000-\r\nRTP-Info: url=rtsp://cam.test/live/trackID=1;ssrc=12345678;seq=1;rtptime=0,url=rtsp://cam.test/live/trackID=2;ssrc=12345678;seq=1;rtptime=0\r\n",
                "",
            ),
            "TEARDOWN" => answer(version, 200, cseq, "Session: A1B2C3D4\r\n", ""),
            _ => answer(version, 200, cseq, "Session: A1B2C3D4\r\n", ""),
        };
        answered.into()
    }
}

fn rtsp_play_to_end(out: &mut String) {
    let versions = [
        ("rtsp 1.0", v1()),
        ("rtsp 2.0 preferred", preferred()),
        ("rtsp 2.0 only", only()),
    ];
    for (label, config) in versions {
        scenario(
            &format!(
                "{label}: play to the end; server hangs up in mid-media; reconnect and play again"
            ),
            &format!("{BASE_URL}play-to-end"),
            config,
            out,
            |r| {
                r.advance_to(0);
                r.advance_to(SEC);
                r.give_frames(&frames());
                r.advance_to(2 * SEC);
                r.peer_close(None);
                r.advance_to(3 * SEC);
            },
        );
    }
}

fn rtsp_1_0_server_hangs_up(out: &mut String) {
    scenario(
        "rtsp 1.0: server hangs up after PLAY, in mid-media",
        &format!("{BASE_URL}hangup"),
        v1(),
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
            r.give_frames(&frames()[..4]);
            r.advance_to(SEC + 100_000);
            r.peer_close(None);
            r.advance_to(SEC + 200_000);
            r.advance_to(2 * SEC);
        },
    );
}

fn rtsp_1_0_auth(out: &mut String) {
    let basic = |_connects: usize, head: &str, cseq: u32| {
        if header_of(head, "Authorization").is_some() {
            healthy_script(60)(0, head, cseq)
        } else {
            answer(
                "RTSP/1.0",
                401,
                cseq,
                "WWW-Authenticate: Basic realm=\"cam\"\r\n",
                "",
            )
            .into()
        }
    };
    scenario_with(
        "rtsp 1.0: 401 then success with Basic credentials",
        &format!("{BASE_URL}auth"),
        v1(),
        basic,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
            r.creds();
            r.advance_to(SEC + 100_000);
            r.advance_to(2 * SEC);
            r.give_frames(&frames()[..2]);
        },
    );
    let always = |_connects: usize, _head: &str, cseq: u32| -> Reply {
        answer(
            "RTSP/1.0",
            401,
            cseq,
            "WWW-Authenticate: Basic realm=\"cam\"\r\n",
            "",
        )
        .into()
    };
    scenario_with(
        "rtsp 1.0: 401 twice with credentials, then the session gives up",
        &format!("{BASE_URL}auth-twice"),
        v1(),
        always,
        out,
        |r| {
            r.advance_to(0);
            r.creds();
            r.advance_to(SEC);
            r.advance_to(2 * SEC);
            r.advance_to(3 * SEC);
            r.advance_to(30 * SEC);
            r.advance_to(60 * SEC);
        },
    );
}

fn rtsp_1_0_redirect(out: &mut String) {
    let mut moved = false;
    let script = move |_connects: usize, head: &str, cseq: u32| -> Reply {
        let method = head.split_whitespace().next().unwrap_or_default();
        if method == "DESCRIBE" && head.contains("cam.test") && !moved {
            moved = true;
            return answer(
                "RTSP/1.0",
                302,
                cseq,
                "Location: rtsp://moved.test:8554/live2/\r\n",
                "",
            )
            .into();
        }
        if head.contains("moved.test") {
            let sdp_text = sdp();
            let base = "rtsp://moved.test:8554/live2/";
            let answered = match method {
                "DESCRIBE" => answer(
                    "RTSP/1.0",
                    200,
                    cseq,
                    &format!("Content-Base: {base}\r\nContent-Type: application/sdp\r\n"),
                    &sdp_text,
                ),
                "SETUP" => {
                    let channels = header_of(head, "Transport")
                        .and_then(|t| {
                            t.split(';')
                                .find_map(|p| p.trim_matches('"').strip_prefix("interleaved="))
                                .map(str::to_owned)
                        })
                        .unwrap_or_else(|| "0-1".to_owned());
                    answer(
                        "RTSP/1.0",
                        200,
                        cseq,
                        &format!(
                            "Transport: RTP/AVP/TCP;unicast;interleaved={channels}\r\nSession: A1B2C3D4\r\n"
                        ),
                        "",
                    )
                }
                _ => answer("RTSP/1.0", 200, cseq, "Session: A1B2C3D4\r\n", ""),
            };
            return answered.into();
        }
        healthy_script(60)(0, head, cseq)
    };
    scenario_with(
        "rtsp 1.0: 302 on DESCRIBE redirects to another host and the new server plays",
        &format!("{BASE_URL}redirect-describe"),
        v1(),
        script,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
            r.give_frames(&frames()[..2]);
            r.advance_to(2 * SEC);
        },
    );
    let script = |_connects: usize, head: &str, cseq: u32| -> Reply {
        let method = head.split_whitespace().next().unwrap_or_default();
        if method == "PLAY" && !head.contains("moved.test") {
            return answer(
                "RTSP/1.0",
                302,
                cseq,
                "Location: rtsp://moved.test:8554/live2/\r\n",
                "",
            )
            .into();
        }
        healthy_script(60)(0, head, cseq)
    };
    scenario_with(
        "rtsp 1.0: 302 on PLAY redirects to another host",
        &format!("{BASE_URL}redirect-play"),
        v1(),
        script,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
        },
    );
}

fn rtsp_1_0_no_answer(out: &mut String) {
    let silent = |_connects: usize, _head: &str, _cseq: u32| Reply::silent();
    let config = {
        let mut c = quiet_config();
        c.ts_http.start_timeout = Duration::from_secs(15);
        c
    };
    scenario_with(
        "rtsp 1.0: no answer; start timeout; reconnect",
        &format!("{BASE_URL}silent"),
        config,
        silent,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(15 * SEC);
            r.advance_to(15 * SEC + SEC);
            r.advance_to(15 * SEC + 3 * SEC);
            r.advance_to(15 * SEC + 10 * SEC);
        },
    );
    let hanging = |connects: usize, head: &str, cseq: u32| -> Reply {
        if connects == 1 {
            return Reply::closing_unanswered();
        }
        healthy_script(60)(connects, head, cseq)
    };
    scenario_with(
        "rtsp 1.0: server hangs up before the DESCRIBE answer; reconnect with backoff then plays",
        &format!("{BASE_URL}hangup-before-answer"),
        v1(),
        hanging,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(3 * SEC);
            r.advance_to(10 * SEC);
            r.give_frames(&frames()[..2]);
            r.advance_to(11 * SEC);
        },
    );
}

fn rtsp_1_0_backoff(out: &mut String) {
    let refuse = |connects: usize, head: &str, cseq: u32| -> Reply {
        if connects >= 3 {
            healthy_script(60)(connects, head, cseq)
        } else {
            Reply::closing_unanswered()
        }
    };
    scenario_with(
        "rtsp 1.0: reconnect attempts with backoff, then a server that answers",
        &format!("{BASE_URL}backoff"),
        v1(),
        refuse,
        out,
        |r| {
            r.advance_to(0);
            for step in 1..=8u64 {
                r.advance_to(step * 12 * SEC);
            }
        },
    );
}

fn rtsp_1_0_media_stops(out: &mut String) {
    let config = {
        let mut c = quiet_config();
        c.ts_http.stall_notice = Duration::from_secs(2);
        c.ts_http.stall_reconnect = Duration::from_secs(10);
        c
    };
    scenario(
        "rtsp 1.0: media stops after a few frames (starve, stall notice, reconnect)",
        &format!("{BASE_URL}starve"),
        config,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
            r.give_frames(&frames()[..4]);
            r.advance_to(SEC + 100);
            r.advance_to(SEC + 2 * SEC);
            r.advance_to(SEC + 3 * SEC);
            r.advance_to(SEC + 5 * SEC);
            r.advance_to(SEC + 9 * SEC);
            r.advance_to(SEC + 10 * SEC);
            r.advance_to(SEC + 10 * SEC + 1);
            r.advance_to(SEC + 20 * SEC);
        },
    );
}

fn rtsp_1_0_garbage(out: &mut String) {
    let garbage = |_connects: usize, _head: &str, _cseq: u32| -> Reply { Reply::garbage() };
    scenario_with(
        "rtsp 1.0: garbage after DESCRIBE",
        &format!("{BASE_URL}garbage"),
        v1(),
        garbage,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
            r.advance_to(10 * SEC);
        },
    );
}

fn rtsp_1_0_one_byte(out: &mut String) {
    scenario_with(
        "rtsp 1.0: the server sends every answer one byte at a time",
        &format!("{BASE_URL}one-byte"),
        v1(),
        |connects, head, cseq| {
            let mut reply = healthy_script(60);
            reply(connects, head, cseq).one_byte()
        },
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
            r.give_frames(&frames()[..2]);
            r.advance_to(SEC + SEC);
        },
    );
}

struct RtmpRunner {
    session: Session,
    now: u64,
    out: String,
    conn: Option<ConnId>,
    peer: Option<support::rtmp_host::PlayPeer>,
    connects: usize,
    fail_next_connect: bool,
    silent: bool,
}

impl RtmpRunner {
    fn new(url: &str) -> Self {
        let session = Session::open(
            Url::parse(url).expect("url"),
            support::rtmp_host::rtmp_config(),
            at(0),
        )
        .expect("open");
        Self {
            session,
            now: 0,
            out: String::new(),
            conn: None,
            peer: None,
            connects: 0,
            fail_next_connect: false,
            silent: false,
        }
    }

    fn advance_to(&mut self, us: u64) {
        assert!(us >= self.now);
        self.now = us;
        self.drain();
    }

    fn drain(&mut self) {
        let mut steps = 0usize;
        loop {
            steps += 1;
            assert!(steps < RUNAWAY_LIMIT, "runaway loop at {}", self.now);
            let mut progress = false;
            while let Some(action) = self.session.poll(at(self.now)) {
                progress = true;
                self.render_action(&action);
                self.apply(action);
            }
            while let Some(event) = self.session.next_event() {
                progress = true;
                render_event(&mut self.out, self.now, &event);
            }
            if !progress {
                break;
            }
        }
    }

    fn render_action(&mut self, action: &Action) {
        match action {
            Action::Send { conn, bytes } => {
                let _ = writeln!(
                    self.out,
                    "@{} send {conn:?} len={} head={:02x?}",
                    self.now,
                    bytes.len(),
                    &bytes[..bytes.len().min(16)]
                );
            }
            other => render_action(&mut self.out, self.now, other),
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::TcpConnect { conn, .. } => {
                if self.fail_next_connect {
                    self.fail_next_connect = false;
                    self.session.on_closed(
                        conn,
                        Some(TransportError::other("connection refused".to_owned())),
                        at(self.now),
                    );
                    return;
                }
                self.conn = Some(conn);
                self.connects += 1;
                self.peer = Some(support::rtmp_host::PlayPeer::new(
                    support::rtmp_host::peer_config(),
                ));
                self.session.on_connected(conn, at(self.now));
            }
            Action::Send { conn, bytes } => {
                if self.conn != Some(conn) || self.silent {
                    return;
                }
                let Some(peer) = self.peer.as_mut() else {
                    return;
                };
                if let Ok(reply) = peer.on_bytes(&bytes)
                    && !reply.is_empty()
                {
                    let now = self.now;
                    self.deliver(&reply, now);
                }
            }
            Action::Close { conn } if self.conn == Some(conn) => {
                self.conn = None;
                self.peer = None;
            }
            _ => {}
        }
    }

    fn deliver(&mut self, bytes: &[u8], now: u64) {
        if let Some(conn) = self.conn {
            self.session.on_data(conn, bytes, at(now));
        }
    }

    fn send_tags(&mut self, count: usize) {
        let tags = support::rtmp_host::fixture_tags();
        for (kind, ts, body) in tags.iter().take(count) {
            let bytes = self
                .peer
                .as_mut()
                .expect("a peer")
                .media((*kind).into(), *ts, body)
                .expect("media");
            let now = self.now;
            self.deliver(&bytes, now);
            self.drain();
        }
    }

    fn send_user_control(&mut self, ts: u32) {
        let bytes = self.peer.as_mut().expect("a peer").ping(ts).expect("ping");
        let now = self.now;
        self.deliver(&bytes, now);
        self.drain();
    }

    fn peer_close(&mut self, error: Option<&str>) {
        if let Some(conn) = self.conn.take() {
            self.peer = None;
            self.session.on_closed(
                conn,
                error.map(|e| TransportError::other(e.to_owned())),
                at(self.now),
            );
        }
    }

    fn send_user_control_bytes(&mut self, bytes: &[u8]) {
        let now = self.now;
        self.deliver(bytes, now);
        self.drain();
    }
}

const RTMP_URL: &str = "rtmp://origin.test/live/cam1";

fn rtmp_play_to_end(out: &mut String) {
    let _ = writeln!(
        out,
        "## rtmp: connect, play to the end, server hangs up in mid-media"
    );
    let mut r = RtmpRunner::new(RTMP_URL);
    r.advance_to(0);
    r.send_tags(12);
    r.advance_to(SEC);
    r.peer_close(None);
    r.advance_to(2 * SEC);
    out.push_str(&r.out);
    let _ = writeln!(out, "## end\n");
}

fn rtmp_ping(out: &mut String) {
    let _ = writeln!(out, "## rtmp: a server ping while playing is answered");
    let mut r = RtmpRunner::new(RTMP_URL);
    r.advance_to(0);
    r.send_tags(4);
    r.send_user_control(12345);
    r.advance_to(SEC);
    out.push_str(&r.out);
    let _ = writeln!(out, "## end\n");
}

fn rtmp_reconnect(out: &mut String) {
    let _ = writeln!(
        out,
        "## rtmp: server hangs up before answering, reconnect with backoff"
    );
    let mut r = RtmpRunner::new(RTMP_URL);
    r.silent = true;
    r.advance_to(0);
    r.fail_next_connect = true;
    r.peer_close(Some("reset"));
    r.silent = false;
    r.peer_close(Some("reset"));
    for step in 1..=5u64 {
        r.advance_to(step * 5 * SEC);
    }
    out.push_str(&r.out);
    let _ = writeln!(out, "## end\n");
}

fn rtmp_garbage(out: &mut String) {
    let _ = writeln!(out, "## rtmp: garbage bytes after the handshake");
    let mut r = RtmpRunner::new(RTMP_URL);
    r.advance_to(0);
    if let Some(conn) = r.conn {
        r.session.on_data(
            conn,
            b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff",
            at(SEC),
        );
    }
    r.advance_to(SEC + 1);
    r.advance_to(10 * SEC);
    out.push_str(&r.out);
    let _ = writeln!(out, "## end\n");
}

fn rtmp_media_stops(out: &mut String) {
    let _ = writeln!(
        out,
        "## rtmp: media stops after some tags (starve, stall notice, reconnect)"
    );
    let mut r = RtmpRunner::new(RTMP_URL);
    r.advance_to(0);
    r.send_tags(12);
    for step in [5u64, 6, 8, 12, 30, 31, 60] {
        r.advance_to(step * SEC);
    }
    out.push_str(&r.out);
    let _ = writeln!(out, "## end\n");
}
fn rtmp_error_status_then_close(out: &mut String) {
    for later in [false, true] {
        let which = if later {
            "close one call later"
        } else {
            "answer and close in one read"
        };
        let _ = writeln!(out, "## rtmp: error status then close, {which}");
        let mut r = RtmpRunner::new(RTMP_URL);
        r.advance_to(0);
        r.send_tags(4);
        let bytes = r
            .peer
            .as_mut()
            .expect("a peer")
            .on_status("error", "NetStream.Play.Failed")
            .expect("status");
        r.send_user_control_bytes(&bytes);
        if later {
            r.advance_to(r.now + 1);
        }
        r.peer_close(None);
        r.advance_to(r.now + SEC);
        r.advance_to(r.now + 10 * SEC);
        out.push_str(&r.out);
        let _ = writeln!(out, "## end\n");
    }
}

fn rtsp2_probe_hangup(out: &mut String) {
    let script = |connects: usize, head: &str, cseq: u32| -> Reply {
        if connects == 1 {
            return Reply::closing_unanswered();
        }
        healthy_script(60)(connects, head, cseq)
    };
    scenario_with(
        "rtsp 2.0 preferred: probe hangs up, reconnect, plays in 2.0",
        &format!("{BASE_URL}probe-hangup"),
        preferred(),
        script,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(3 * SEC);
            r.advance_to(10 * SEC);
            r.give_frames(&frames()[..2]);
            r.advance_to(11 * SEC);
        },
    );
}
fn rtsp2_auth_then_success(out: &mut String) {
    let script = |_connects: usize, head: &str, cseq: u32| -> Reply {
        if head.contains("Authorization:") {
            healthy_script(60)(0, head, cseq)
        } else {
            answer(
                "RTSP/2.0",
                401,
                cseq,
                "WWW-Authenticate: Digest realm=\"cam\", nonce=\"n1\", qop=\"auth\"\r\n",
                "",
            )
            .into()
        }
    };
    scenario_with(
        "rtsp 2.0 only: 401 Digest on DESCRIBE, then success with credentials",
        &format!("{BASE_URL}auth2"),
        only(),
        script,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
            r.creds();
            r.advance_to(SEC + 100_000);
            r.give_frames(&frames()[..2]);
            r.advance_to(2 * SEC);
        },
    );
    let always = |_connects: usize, _head: &str, cseq: u32| -> Reply {
        answer(
            "RTSP/2.0",
            401,
            cseq,
            "WWW-Authenticate: Digest realm=\"cam\", nonce=\"n1\", qop=\"auth\"\r\n",
            "",
        )
        .into()
    };
    scenario_with(
        "rtsp 2.0 only: 401 twice with credentials, then the session gives up",
        &format!("{BASE_URL}auth2-twice"),
        only(),
        always,
        out,
        |r| {
            r.advance_to(0);
            r.creds();
            r.advance_to(SEC);
            r.advance_to(2 * SEC);
            r.advance_to(30 * SEC);
        },
    );
}
fn rtsp2_redirect(out: &mut String) {
    let script = |_connects: usize, head: &str, cseq: u32| -> Reply {
        let method = head.split_whitespace().next().unwrap_or_default();
        if method == "DESCRIBE" && head.contains("cam.test") {
            return answer(
                "RTSP/2.0",
                302,
                cseq,
                "Location: rtsp://moved.test:8554/live2/\r\n",
                "",
            )
            .into();
        }
        healthy_script(60)(0, head, cseq)
    };
    scenario_with(
        "rtsp 2.0 only: 302 Location on DESCRIBE",
        &format!("{BASE_URL}redirect2"),
        only(),
        script,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
            r.advance_to(2 * SEC);
        },
    );
}
fn rtsp2_no_answer(out: &mut String) {
    let silent = |_connects: usize, _head: &str, _cseq: u32| Reply::silent();
    scenario_with(
        "rtsp 2.0 only: no answer to the probe; probe timeout; retry",
        &format!("{BASE_URL}silent2"),
        only(),
        silent,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(10 * SEC);
            r.advance_to(11 * SEC);
            r.advance_to(13 * SEC);
            r.advance_to(20 * SEC);
            r.advance_to(30 * SEC);
        },
    );
    let hanging = |connects: usize, head: &str, cseq: u32| -> Reply {
        if connects == 1 {
            return Reply::closing_unanswered();
        }
        healthy_script(60)(connects, head, cseq)
    };
    scenario_with(
        "rtsp 2.0 only: server hangs up before answering the probe; reconnect with backoff",
        &format!("{BASE_URL}hangup2"),
        only(),
        hanging,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(3 * SEC);
            r.advance_to(10 * SEC);
        },
    );
}
fn rtsp2_media_stops(out: &mut String) {
    let config = {
        let mut c = quiet_config();
        c.ts_http.stall_notice = Duration::from_secs(2);
        c.ts_http.stall_reconnect = Duration::from_secs(10);
        c.with_rtsp_version(RtspVersionPolicy::Rtsp2Only(settings()))
    };
    scenario(
        "rtsp 2.0 only: media stops after a few frames (starve, stall notice, reconnect)",
        &format!("{BASE_URL}starve2"),
        config,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
            r.give_frames(&frames()[..4]);
            r.advance_to(SEC + 100);
            r.advance_to(SEC + 2 * SEC);
            r.advance_to(SEC + 3 * SEC);
            r.advance_to(SEC + 5 * SEC);
            r.advance_to(SEC + 9 * SEC);
            r.advance_to(SEC + 10 * SEC);
            r.advance_to(SEC + 10 * SEC + 1);
            r.advance_to(SEC + 20 * SEC);
        },
    );
}
fn rtsp2_garbage(out: &mut String) {
    let garbage = |_connects: usize, _head: &str, _cseq: u32| -> Reply { Reply::garbage() };
    scenario_with(
        "rtsp 2.0 only: garbage in answer to the probe",
        &format!("{BASE_URL}garbage2"),
        only(),
        garbage,
        out,
        |r| {
            r.advance_to(0);
            r.advance_to(SEC);
            r.advance_to(10 * SEC);
        },
    );
}
fn rtsp2_one_byte(out: &mut String) {
    scenario_with(
        "rtsp 2.0 only: the server sends every answer one byte at a time",
        &format!("{BASE_URL}one-byte2"),
        only(),
        |connects, head, cseq| {
            let mut reply = healthy_script(60);
            reply(connects, head, cseq).one_byte()
        },
        out,
        |r| {
            r.advance_to(0);
            r.give_frames(&frames()[..2]);
            r.advance_to(SEC);
        },
    );
}

/// A scripted server whose answer to one request is `answer_for` and that then closes the
/// connection: the answer and the close in the same read (`later == false`) or the close
/// reported by the host in a call of its own after it (`later == true`).
fn close_after(
    answer_for: impl Fn(&str, u32, bool) -> Option<Vec<u8>> + 'static,
    later: bool,
) -> impl FnMut(usize, &str, u32) -> Reply + 'static {
    move |connects, head, cseq| {
        let is_2_0 = head.lines().next().is_some_and(|l| l.ends_with("RTSP/2.0"));
        if let Some(bytes) = answer_for(head, cseq, is_2_0) {
            let reply = Reply::from(bytes);
            return if later {
                reply.then_close_later()
            } else {
                reply.then_close()
            };
        }
        healthy_script(60)(connects, head, cseq)
    }
}

fn close_after_answer(out: &mut String) {
    let basic = "WWW-Authenticate: Basic realm=\"cam\"\r\n";
    for later in [false, true] {
        let which = if later {
            "close one call later"
        } else {
            "answer and close in one read"
        };
        for (label, config) in [("rtsp 1.0", v1()), ("rtsp 2.0 only", only())] {
            for (case, creds, reply) in close_after_cases(basic) {
                let config = config.clone();
                let mut creds = creds;
                let name = format!("{label}: {case}, {which}");
                scenario_with(
                    &name,
                    &format!("{BASE_URL}close"),
                    config,
                    close_after(reply, later),
                    out,
                    move |r| {
                        if let Some(c) = creds.take() {
                            r.session.set_credentials(c, at(0)).expect("credentials");
                        }
                        r.advance_to(0);
                        r.advance_to(SEC);
                        r.advance_to(2 * SEC);
                        r.advance_to(10 * SEC);
                        r.advance_to(20 * SEC);
                    },
                );
            }
        }
    }
}

type AnswerFor = Box<dyn Fn(&str, u32, bool) -> Option<Vec<u8>>>;

fn close_after_cases(basic: &'static str) -> Vec<(&'static str, Option<Credentials>, AnswerFor)> {
    let status = |code: u16, headers: &'static str| -> AnswerFor {
        Box::new(move |_h, cseq, two| {
            let v = if two { "RTSP/2.0" } else { "RTSP/1.0" };
            Some(answer(v, code, cseq, headers, ""))
        })
    };
    let on_describe = |code: u16, headers: &'static str| -> AnswerFor {
        Box::new(move |h, cseq, two| {
            h.starts_with("DESCRIBE").then(|| {
                let v = if two { "RTSP/2.0" } else { "RTSP/1.0" };
                answer(v, code, cseq, headers, "")
            })
        })
    };
    let on_setup: AnswerFor = Box::new(move |h, cseq, two| {
        h.starts_with("SETUP").then(|| {
            let v = if two { "RTSP/2.0" } else { "RTSP/1.0" };
            let ch = header_of(h, "Transport")
                .and_then(|t| {
                    t.split(';')
                        .find_map(|p| p.trim_matches('"').strip_prefix("interleaved="))
                })
                .unwrap_or("0-1");
            answer(
                v,
                200,
                cseq,
                &format!(
                    "Transport: RTP/AVP/TCP;unicast;interleaved={ch}\r\nSession: A1B2C3D4;timeout=60\r\n"
                ),
                "",
            )
        })
    });
    let on_play: AnswerFor = Box::new(move |h, cseq, two| {
        h.starts_with("PLAY").then(|| {
            let v = if two { "RTSP/2.0" } else { "RTSP/1.0" };
            answer(
                v,
                200,
                cseq,
                "Session: A1B2C3D4\r\nRange: npt=0.000-\r\n",
                "",
            )
        })
    });
    let short_body: AnswerFor = Box::new(move |h, cseq, two| {
        h.starts_with("DESCRIBE").then(|| {
            let v = if two { "RTSP/2.0" } else { "RTSP/1.0" };
            format!(
                "{v} 200 OK\r\nCSeq: {cseq}\r\nContent-Base: {BASE_URL}\r\nContent-Type: application/sdp\r\nContent-Length: 100000\r\n\r\ncut short"
            )
            .into_bytes()
        })
    });
    let redirect = "Location: rtsp://moved.test:8554/live2/\r\n";
    vec![
        (
            "401 Basic, credentials set, then close",
            Some(Credentials::new("admin", "s3cret")),
            status(401, basic),
        ),
        (
            "401 Basic, credentials set but wrong, then close",
            Some(Credentials::new("admin", "wrong")),
            status(401, basic),
        ),
        (
            "401 Basic, no credentials, then close",
            None,
            status(401, basic),
        ),
        ("404 on DESCRIBE, then close", None, on_describe(404, "")),
        (
            "302 on DESCRIBE, then close",
            None,
            on_describe(302, redirect),
        ),
        (
            "200 to DESCRIBE with a short body, then close",
            None,
            short_body,
        ),
        ("200 to SETUP, then close", None, on_setup),
        ("200 to PLAY, then close", None, on_play),
    ]
}

fn transcript() -> String {
    let mut out = String::new();
    rtsp_play_to_end(&mut out);
    rtsp_1_0_server_hangs_up(&mut out);
    rtsp_1_0_auth(&mut out);
    rtsp_1_0_redirect(&mut out);
    rtsp_1_0_no_answer(&mut out);
    rtsp_1_0_backoff(&mut out);
    rtsp_1_0_media_stops(&mut out);
    rtsp_1_0_garbage(&mut out);
    rtsp_1_0_one_byte(&mut out);
    rtsp2_probe_hangup(&mut out);
    rtsp2_auth_then_success(&mut out);
    rtsp2_redirect(&mut out);
    rtsp2_no_answer(&mut out);
    rtsp2_media_stops(&mut out);
    rtsp2_garbage(&mut out);
    rtsp2_one_byte(&mut out);
    rtmp_play_to_end(&mut out);
    rtmp_ping(&mut out);
    rtmp_reconnect(&mut out);
    rtmp_garbage(&mut out);
    rtmp_media_stops(&mut out);
    rtmp_error_status_then_close(&mut out);
    close_after_answer(&mut out);
    out
}

#[test]
fn recorded() {
    let rendered = transcript();
    let path = test_fixtures::path(GOLDEN);
    if std::env::var(REGENERATE_ENV).ok().as_deref() == Some("1") {
        assert!(
            std::env::var("CI").is_err(),
            "refuse to regenerate a recording in CI"
        );
        std::fs::write(&path, &rendered).expect("write the recording");
        return;
    }
    let expected = std::fs::read_to_string(&path).expect("read the recording");
    assert_eq!(rendered, expected, "{GOLDEN} differs");
}

#[test]
fn the_default_config_asks_the_version_first_and_keeps_1_0_as_the_callers_choice() {
    let config = Config::for_profile(
        broadcast_core::Profile::Device,
        broadcast_client::SourceKind::Auto,
    );
    assert_eq!(
        config.rtsp_version,
        RtspVersionPolicy::Rtsp2Preferred(Rtsp2Settings::preset(broadcast_core::Profile::Device)),
        "the preset chooses the version: 2.0 when the server speaks it, else 1.0"
    );
    let mut session = Session::open(
        Url::parse("rtsp://cam.test/live/").expect("url"),
        config,
        at(0),
    )
    .expect("open");
    let mut sent = Vec::new();
    let mut conn = None;
    while let Some(action) = session.poll(at(0)) {
        match action {
            Action::TcpConnect { conn: c, .. } => {
                conn = Some(c);
                session.on_connected(c, at(0));
            }
            Action::Send { bytes, .. } => sent.push(bytes),
            _ => {}
        }
    }
    assert!(conn.is_some());
    let first = sent.first().expect("the first request goes out");
    assert!(
        first.starts_with(b"OPTIONS rtsp://cam.test/live/ RTSP/2.0\r\n"),
        "{}",
        String::from_utf8_lossy(first)
    );
    let explicit = Config::for_profile(
        broadcast_core::Profile::Device,
        broadcast_client::SourceKind::Auto,
    )
    .with_rtsp_version(RtspVersionPolicy::Rtsp1Only);
    let mut session = Session::open(
        Url::parse("rtsp://cam.test/live/").expect("url"),
        explicit,
        at(0),
    )
    .expect("open");
    let mut sent = Vec::new();
    while let Some(action) = session.poll(at(0)) {
        match action {
            Action::TcpConnect { conn: c, .. } => session.on_connected(c, at(0)),
            Action::Send { bytes, .. } => sent.push(bytes),
            _ => {}
        }
    }
    let first = sent.first().expect("the first request goes out");
    assert!(
        first.starts_with(b"DESCRIBE rtsp://cam.test/live/ RTSP/1.0\r\n"),
        "{}",
        String::from_utf8_lossy(first)
    );
}
