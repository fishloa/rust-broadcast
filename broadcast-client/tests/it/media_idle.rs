//! What [`Session::payload_bytes`] and [`Session::media_idle`] count of a segment pull (#5193):
//! a manifest that is refreshed for ever without yielding media does not look alive, and a long
//! segment, a closed read-ahead gate or a slow first manifest does not look dead.

use core::time::Duration;

use broadcast_client::{Action, Config, ConnId, ReadAhead, Session, SourceKind};
use broadcast_core::stage::Instant;
use url::Url;

use crate::support::dash_common::synth::{Addressing, MPD_URL, Synth};
use crate::support::dash_common::world::{HttpReq, Method, Origin, Outcome};
use crate::support::hls_host::{cmaf_init, cmaf_segment, live_playlist_text};
use crate::support::rtsp_host::{BASE_URL, Host, MediaFixture, Server, quiet_config};

const SEC: u64 = 1_000_000;
const TICK: u64 = 100_000;
const HLS_URL: &str = "http://origin.test/live.m3u8";
const SMOOTH_URL: &str = "http://origin.test/Manifest";
const AST_US: i64 = 1_700_000_000 * 1_000_000;

/// An answer: its body and how long that body takes to arrive.
struct Answer {
    status: u16,
    body: Vec<u8>,
    spread_us: u64,
}

fn ok(body: Vec<u8>) -> Answer {
    Answer {
        status: 200,
        body,
        spread_us: 0,
    }
}

fn missing() -> Answer {
    Answer {
        status: 404,
        body: b"not here".to_vec(),
        spread_us: 0,
    }
}

struct Transfer {
    conn: ConnId,
    body: Vec<u8>,
    sent: usize,
    start_us: u64,
    spread_us: u64,
}

struct Wire {
    session: Session,
    now_us: u64,
    serve: Box<dyn FnMut(&str, u64) -> Answer>,
    transfers: Vec<Transfer>,
    media_bytes: u64,
    longest_idle: Duration,
}

impl Wire {
    fn open(url: &str, config: Config, serve: impl FnMut(&str, u64) -> Answer + 'static) -> Self {
        let url = Url::parse(url).expect("a URL");
        Self {
            session: Session::open(url, config, Instant::ZERO).expect("a session"),
            now_us: 0,
            serve: Box::new(serve),
            transfers: Vec::new(),
            media_bytes: 0,
            longest_idle: Duration::ZERO,
        }
    }

    fn now(&self) -> Instant {
        Instant::from_micros(self.now_us)
    }

    fn idle(&self) -> Duration {
        self.session.media_idle(self.now()).expect("a segment pull")
    }

    fn collect(&mut self) {
        while let Some(action) = self.session.poll(self.now()) {
            if let Action::HttpRequest { conn, url, .. } = action {
                let answer = (self.serve)(url.as_str(), self.now_us);
                let status = http::StatusCode::from_u16(answer.status).expect("a status");
                self.session
                    .on_response(conn, status, &http::HeaderMap::new(), self.now());
                if is_media(url.as_str()) && status.is_success() {
                    self.media_bytes += answer.body.len() as u64;
                }
                self.transfers.push(Transfer {
                    conn,
                    body: answer.body,
                    sent: 0,
                    start_us: self.now_us,
                    spread_us: answer.spread_us,
                });
            }
        }
        while self.session.next_event().is_some() {}
    }

    fn deliver(&mut self) {
        let now = self.now();
        for mut transfer in std::mem::take(&mut self.transfers) {
            let elapsed = self.now_us - transfer.start_us;
            let due = if elapsed >= transfer.spread_us {
                transfer.body.len()
            } else {
                transfer.body.len() * elapsed as usize / transfer.spread_us as usize
            };
            if due > transfer.sent {
                let bytes = &transfer.body[transfer.sent..due];
                self.session.on_data(transfer.conn, bytes, now);
                transfer.sent = due;
            }
            if elapsed >= transfer.spread_us {
                self.session.on_closed(transfer.conn, None, now);
            } else {
                self.transfers.push(transfer);
            }
        }
    }

    fn run_for(&mut self, secs: u64) {
        let end = self.now_us + secs * SEC;
        while self.now_us < end {
            self.collect();
            self.now_us += TICK;
            self.deliver();
            self.longest_idle = self.longest_idle.max(self.idle());
        }
        self.collect();
    }
}

fn is_media(url: &str) -> bool {
    (url.contains("Fragments(") || url.contains("seg") || url.ends_with(".m4s"))
        && !url.contains("init")
}

fn config(kind: SourceKind) -> Config {
    let mut config = test_harness::client::config();
    config.kind = kind;
    config
}

/// A live CMAF playlist of `segment_secs` segments, a new one every `segment_secs`, that stops
/// growing at `frozen_at_us`.
fn live_hls(segment_secs: u64, frozen_at_us: u64) -> impl FnMut(&str, u64) -> Answer {
    move |url, now_us| {
        if url == HLS_URL {
            let newest = 10 + now_us.min(frozen_at_us) / (segment_secs * SEC);
            let mut text = format!(
                "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{segment_secs}\n\
                 #EXT-X-MEDIA-SEQUENCE:{}\n#EXT-X-MAP:URI=\"init.mp4\"\n",
                newest - 3
            );
            for msn in newest - 3..newest {
                text.push_str(&format!("#EXTINF:{segment_secs},\nseg{msn}.m4s\n"));
            }
            return ok(text.into_bytes());
        }
        if url.ends_with("init.mp4") {
            return ok(cmaf_init());
        }
        ok(cmaf_segment(0))
    }
}

/// The committed Smooth manifest, live, its lists ending at the chunk `last_chunk` names.
fn smooth_manifest(last_chunk: u64) -> Vec<u8> {
    let text = String::from_utf8(test_fixtures::read("smooth/av/Manifest"))
        .expect("utf8")
        .replace("Duration=\"30415941\"", "Duration=\"0\" IsLive=\"TRUE\"");
    let start = (last_chunk - 2) * SMOOTH_CHUNK;
    let list = format!(
        "<c t=\"{start}\" d=\"{SMOOTH_CHUNK}\"/><c d=\"{SMOOTH_CHUNK}\"/><c d=\"{SMOOTH_CHUNK}\"/>"
    );
    let mut out = String::new();
    for part in text.split_inclusive("</StreamIndex>") {
        match part.find("<c n") {
            Some(chunks) => out.push_str(&format!("{}{list}</StreamIndex>", &part[..chunks])),
            None => out.push_str(part),
        }
    }
    out.into_bytes()
}

const SMOOTH_CHUNK: u64 = 400_000_000;
const SMOOTH_CHUNK_SECS: u64 = 40;

fn live_smooth(frozen_at_us: u64) -> impl FnMut(&str, u64) -> Answer {
    move |url, now_us| {
        if url == SMOOTH_URL {
            let last = 10 + now_us.min(frozen_at_us) / (SMOOTH_CHUNK_SECS * SEC);
            return ok(smooth_manifest(last));
        }
        let name = if url.contains("video=") {
            "smooth/av/QualityLevels(64528)/Fragments(video=0)"
        } else {
            "smooth/av/QualityLevels(98429)/Fragments(audio=0)"
        };
        ok(test_fixtures::read(name))
    }
}

/// A live DASH origin whose media segments are missing from `missing_from_us` on.
fn live_dash(segment_secs: i64, missing_from_us: u64) -> impl FnMut(&str, u64) -> Answer {
    let mut synth = Synth::new(AST_US, Addressing::Number);
    synth.seg_us = segment_secs * SEC as i64;
    synth.tsb_us = Some(20 * synth.seg_us);
    synth.spd_us = None;
    let start = AST_US + 30 * synth.seg_us;
    move |url, now_us| {
        let request = HttpReq {
            method: Method::Get,
            url: url.to_owned(),
            if_none_match: None,
        };
        if now_us >= missing_from_us && is_media(url) && !url.ends_with(".mpd") {
            return missing();
        }
        match synth.serve(start + now_us as i64, &request) {
            Outcome::Resp(r) => Answer {
                status: r.status,
                body: r.body,
                spread_us: 0,
            },
            _ => missing(),
        }
    }
}

fn open_dash(serve: impl FnMut(&str, u64) -> Answer + 'static, segment_secs: i64) -> Wire {
    let mut wire = Wire::open(MPD_URL, config(SourceKind::Dash), serve);
    let start = AST_US + 30 * segment_secs * SEC as i64;
    let wall = jiff::Timestamp::from_microsecond(start).expect("a timestamp");
    wire.session.set_wall_clock(wall, Instant::ZERO);
    wire
}

#[test]
fn a_manifest_refreshed_without_new_media_is_idle_and_adds_no_payload() {
    let stop = 60 * SEC;
    let wires = [
        (
            "HLS",
            Wire::open(HLS_URL, config(SourceKind::Hls), live_hls(6, stop)),
            6,
        ),
        ("DASH", open_dash(live_dash(2, stop), 2), 2),
        (
            "Smooth",
            Wire::open(SMOOTH_URL, config(SourceKind::Smooth), live_smooth(stop)),
            SMOOTH_CHUNK_SECS,
        ),
    ];
    for (name, mut wire, segment_secs) in wires {
        wire.run_for(60);
        assert!(wire.session.payload_bytes() > 0, "{name}");
        assert_eq!(wire.session.payload_bytes(), wire.media_bytes, "{name}");
        assert!(
            wire.longest_idle < Duration::from_secs(5),
            "{name}: {:?}",
            wire.longest_idle
        );
        wire.run_for(2 * segment_secs);
        let payload = wire.session.payload_bytes();
        wire.run_for(60);
        assert_eq!(wire.session.payload_bytes(), payload, "{name}");
        assert!(
            wire.idle() >= Duration::from_secs(50),
            "{name}: {:?}",
            wire.idle()
        );
    }
}

#[test]
fn segments_longer_than_a_stall_timeout_are_not_idle() {
    let never = u64::MAX;
    let wires = [
        (
            "HLS",
            Wire::open(HLS_URL, config(SourceKind::Hls), live_hls(60, never)),
        ),
        ("DASH", open_dash(live_dash(60, never), 60)),
        (
            "Smooth",
            Wire::open(SMOOTH_URL, config(SourceKind::Smooth), live_smooth(never)),
        ),
    ];
    for (name, mut wire) in wires {
        wire.run_for(600);
        assert!(wire.media_bytes > 0, "{name}");
        assert!(
            wire.longest_idle < Duration::from_secs(10),
            "{name}: {:?}",
            wire.longest_idle
        );
    }
}

#[test]
fn a_first_manifest_that_takes_minutes_is_not_idle() {
    let slow = |mut serve: Box<dyn FnMut(&str, u64) -> Answer>, manifest: &'static str| {
        move |url: &str, now_us: u64| {
            let mut answer = serve(url, now_us);
            if url == manifest && now_us < SEC {
                answer.spread_us = 120 * SEC;
            }
            answer
        }
    };
    let smooth = |url: &str, _| {
        if url == SMOOTH_URL {
            return ok(test_fixtures::read("smooth/av/Manifest"));
        }
        let path = url.rsplit_once("QualityLevels").expect("a fragment").1;
        let path = path.replace("%28", "(").replace("%29", ")");
        ok(test_fixtures::read(&format!(
            "smooth/av/QualityLevels{path}"
        )))
    };
    let hls = |url: &str, _| {
        if url == HLS_URL {
            let text = live_playlist_text(0, &["seg0.m4s", "seg1.m4s"]).replacen(
                "#EXTINF",
                "#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF",
                1,
            );
            return ok(format!("{text}#EXT-X-ENDLIST\n").into_bytes());
        }
        if url.ends_with("init.mp4") {
            return ok(cmaf_init());
        }
        ok(cmaf_segment(usize::from(url.contains("seg1"))))
    };
    let mut hls_config = config(SourceKind::Hls);
    hls_config.request_timeout = Duration::from_secs(600);
    let wires = [
        (
            "Smooth",
            Wire::open(
                SMOOTH_URL,
                config(SourceKind::Smooth),
                slow(Box::new(smooth), SMOOTH_URL),
            ),
        ),
        (
            "HLS",
            Wire::open(HLS_URL, hls_config, slow(Box::new(hls), HLS_URL)),
        ),
    ];
    for (name, mut wire) in wires {
        wire.run_for(119);
        assert_eq!(wire.session.payload_bytes(), 0, "{name}");
        wire.run_for(60);
        assert!(wire.session.payload_bytes() > 0, "{name}");
        assert!(
            wire.longest_idle < Duration::from_secs(5),
            "{name}: {:?}",
            wire.longest_idle
        );
    }
}

#[test]
fn a_closed_read_ahead_gate_is_not_idle() {
    let mut config = config(SourceKind::Hls);
    config.ts_http = config
        .ts_http
        .with_read_ahead(ReadAhead::time(Duration::from_secs(1)));
    let serve = |url: &str, _| {
        if url == HLS_URL {
            let mut text = String::from(
                "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n#EXT-X-MAP:URI=\"init.mp4\"\n",
            );
            for n in 0..200 {
                text.push_str(&format!("#EXTINF:2,\nseg{n}.m4s\n"));
            }
            return ok(format!("{text}#EXT-X-ENDLIST\n").into_bytes());
        }
        if url.ends_with("init.mp4") {
            return ok(cmaf_init());
        }
        ok(cmaf_segment(0))
    };
    let mut wire = Wire::open(HLS_URL, config, serve);
    wire.run_for(5);
    let fetched = wire.session.payload_bytes();
    assert!(fetched > 0);
    wire.run_for(300);
    assert_eq!(wire.session.payload_bytes(), fetched, "the gate is closed");
    assert!(
        wire.longest_idle < Duration::from_secs(5),
        "{:?}",
        wire.longest_idle
    );
}

#[test]
fn a_single_connection_source_has_no_segment_clock() {
    let session = Session::open(
        Url::parse("http://origin.test/live.ts").expect("a URL"),
        test_harness::client::config(),
        Instant::ZERO,
    )
    .expect("a session");
    assert_eq!(session.media_idle(Instant::from_micros(SEC)), None);
}

#[test]
fn an_rtsp_connection_counts_its_rtp_packets_and_no_answer() {
    const FRAME_HEADER: usize = 4;
    let fixture = MediaFixture::load();
    let mut host = Host::new(BASE_URL, quiet_config(), Server::new(&fixture.sdp));
    host.connect();
    host.advance_to(host.now + 120 * SEC);
    assert_eq!(host.session.payload_bytes(), 0, "answers and keep-alives");
    let mut media = 0;
    for frame in fixture.frames().iter().take(200) {
        host.deliver(frame);
        media += frame.len() - FRAME_HEADER;
    }
    assert_eq!(host.session.payload_bytes(), media as u64);
}
