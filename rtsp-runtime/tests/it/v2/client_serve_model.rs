//! `v2::Client` against the server of [`super::client_model`], which here also asks: PLAY_NOTIFY,
//! REDIRECT now and later, TEARDOWN, for one session and for the connection, and what a client does not
//! have. The requests of both sides cross, over a connection that breaks and a clock that jumps, and
//! after every round, with nothing left on the way, both sides agree on every session.
//!
//! What the server does with the answers is taken from RFC 7826 §10.4, §13.7.2, §13.10 and App. B.

use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{Event, PlayRequest, Security, SessionKey, SessionState, Startup};

use super::client_model::{Random, Server};
use super::host::{Host, Reply, SERVER, Sent, Written, interleaved, request, track, uri};

/// `RTSP_MODEL_SEEDS` runs more.
const SEEDS: u64 = 400;
const ROUNDS: usize = 40;
const MAX_SESSIONS: usize = 3;
const JUMPS: [u64; 5] = [0, 400, 3_000, 20_000, 100_000];
/// `Date` has whole seconds, so a client may think it has up to one more.
const GRACE: Duration = Duration::from_secs(1);

/// What a request of the server does once it is answered, or not.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    Nothing { status: u16 },
    Notify { id: String },
    RedirectNow { ids: Vec<String> },
    RedirectAt { id: Option<String>, at: Instant },
    Ended,
}

struct World {
    host: Host,
    server: Server,
    random: Random,
    up: VecDeque<Written>,
    down: VecDeque<Vec<u8>>,
    asked: BTreeMap<u32, Asked>,
    next_cseq: u32,
    /// The sessions the server has heard of on this connection.
    managed: BTreeSet<String>,
    ends: BTreeMap<String, Instant>,
    /// The earlier time, for a session whose later one may not have arrived.
    may_end: BTreeMap<String, Instant>,
    connection_ends: Option<Instant>,
    /// Sessions of which the server refused a TEARDOWN: nobody else ends one it was asked to end.
    refused: BTreeSet<String>,
    /// The server sent `TEARDOWN *` and takes nothing any more.
    is_over: bool,
    keys: Vec<SessionKey>,
    names: BTreeMap<SessionKey, String>,
    notified: usize,
    told: usize,
    log: Vec<String>,
    counts: BTreeMap<&'static str, usize>,
}

impl World {
    fn new(seed: u64) -> Self {
        Self {
            host: Host::connected(),
            server: Server::default(),
            random: Random::new(seed),
            up: VecDeque::new(),
            down: VecDeque::new(),
            asked: BTreeMap::new(),
            next_cseq: 0,
            managed: BTreeSet::new(),
            ends: BTreeMap::new(),
            may_end: BTreeMap::new(),
            connection_ends: None,
            refused: BTreeSet::new(),
            is_over: false,
            keys: Vec::new(),
            names: BTreeMap::new(),
            notified: 0,
            told: 0,
            log: Vec::new(),
            counts: BTreeMap::new(),
        }
    }

    fn say(&mut self, what: impl Into<String>) {
        self.log.push(what.into());
    }

    fn count(&mut self, what: &'static str) {
        *self.counts.entry(what).or_default() += 1;
    }

    // --- The server ------------------------------------------------------------------------------

    fn drop_session(&mut self, id: &str) {
        self.server.sessions.remove(id);
        self.server.pipelines.retain(|_, bound| bound != id);
        self.managed.remove(id);
        self.ends.remove(id);
    }

    fn end_of(&self, id: &str) -> Option<Instant> {
        let shared = self.connection_ends.filter(|_| self.managed.contains(id));
        self.ends.get(id).copied().or(shared)
    }

    /// The server asks for something, about one of its sessions, all of them, or none it has.
    fn ask(&mut self) {
        if self.is_over || !self.host.client.is_connected() {
            return;
        }
        let ids: Vec<_> = self.managed.iter().cloned().collect();
        let id = match ids.len() {
            0 => None,
            count => Some(ids[self.random.below(count)].clone()),
        };
        // Its own series, which often has the numbers of the client.
        let cseq = self.next_cseq;
        self.next_cseq += 1;
        let session = |id: &str| format!("CSeq: {cseq}\nSession: {id}\n");
        let seconds = u64::try_from(self.random.below(90)).unwrap();
        let (time, at) = self.time_in(seconds);
        let admin = "Terminate-Reason: Server-Admin";
        let (wire, asked) = match (self.random.below(14), id) {
            (0..=2, Some(id)) => {
                let reason = ["end-of-stream", "scale-change"][self.random.below(2)];
                let headers = format!("{}Notify-Reason: {reason}", session(&id));
                (
                    request("PLAY_NOTIFY", SERVER, &headers),
                    Asked::Notify { id },
                )
            }
            (3, Some(id)) => {
                let headers = format!("{}{admin}\nLocation: rtsp://b/", session(&id));
                let ids = vec![id];
                (
                    request("REDIRECT", SERVER, &headers),
                    Asked::RedirectNow { ids },
                )
            }
            (4 | 5, Some(id)) => {
                let headers = format!("{}{admin};{time}", session(&id));
                let id = Some(id);
                (
                    request("REDIRECT", SERVER, &headers),
                    Asked::RedirectAt { id, at },
                )
            }
            (6, Some(id)) => {
                self.drop_session(&id);
                let headers = format!("{}{admin}", session(&id));
                (request("TEARDOWN", SERVER, &headers), Asked::Ended)
            }
            (7, _) if self.random.one_in(3) => {
                let headers = format!("CSeq: {cseq}\n{admin}");
                (
                    request("REDIRECT", "*", &headers),
                    Asked::RedirectNow { ids },
                )
            }
            (8, _) if self.random.one_in(2) => {
                let headers = format!("CSeq: {cseq}\n{admin};{time}");
                (
                    request("REDIRECT", "*", &headers),
                    Asked::RedirectAt { id: None, at },
                )
            }
            (9, _) if self.random.one_in(3) => {
                ids.iter().for_each(|id| self.drop_session(id));
                self.is_over = true;
                let headers = format!("CSeq: {cseq}\n{admin}");
                (request("TEARDOWN", "*", &headers), Asked::Ended)
            }
            (10, _) => {
                let nobody = session("nobody") + admin;
                let method =
                    ["TEARDOWN", "REDIRECT", "PLAY_NOTIFY", "OPTIONS"][self.random.below(4)];
                (
                    request(method, SERVER, &nobody),
                    Asked::Nothing { status: 454 },
                )
            }
            (11, Some(id)) => {
                let headers = format!("{}{admin}\nRequire: x", session(&id));
                let method =
                    ["TEARDOWN", "REDIRECT", "PLAY_NOTIFY", "OPTIONS"][self.random.below(4)];
                (
                    request(method, SERVER, &headers),
                    Asked::Nothing { status: 551 },
                )
            }
            (12, _) => {
                let headers = format!("CSeq: {cseq}");
                (
                    request("SET_PARAMETER", "*", &headers),
                    Asked::Nothing { status: 501 },
                )
            }
            _ => {
                let headers = format!("CSeq: {cseq}");
                (
                    request("OPTIONS", "*", &headers),
                    Asked::Nothing { status: 200 },
                )
            }
        };
        self.say(format!("server {cseq}: {asked:?}"));
        self.asked.insert(cseq, asked);
        self.down.push_back(wire);
    }

    /// `Date` and `time` for `seconds` from now by the clock of the server, and that time on ours.
    fn time_in(&self, seconds: u64) -> (String, Instant) {
        let start: jiff::Timestamp = "2026-12-24T23:58:00.75Z".parse().unwrap();
        let now = start + self.host.now.since_epoch();
        let then = now + Duration::from_secs(seconds);
        let time = then.strftime("time=%Y%m%dT%H%M%S%.fZ");
        let date = now.strftime("Date: %a, %d %b %Y %H:%M:%S GMT");
        let at = self
            .host
            .now
            .checked_add(Duration::from_secs(seconds))
            .unwrap();
        (format!("{time}\n{date}"), at)
    }

    fn on_reply(&mut self, reply: &Reply) {
        let cseq = reply.header("CSeq").unwrap().parse().unwrap();
        let asked = self
            .asked
            .remove(&cseq)
            .expect("one answer for each request");
        self.say(format!("client answers {cseq}: {}", reply.status));
        if let Asked::Nothing { status } = asked {
            assert_eq!(reply.status, status, "{:#?}", self.log);
            return;
        }
        if reply.status == 454 {
            self.count("454");
            // Never for a session the client still has.
            let id = match asked {
                Asked::Notify { id } | Asked::RedirectAt { id: Some(id), .. } => vec![id],
                Asked::RedirectNow { ids } => ids,
                _ => return,
            };
            for id in id {
                let client = &self.host.client;
                let mut held = self.keys.iter().filter_map(|key| client.session_id(*key));
                assert!(
                    held.all(|held| held.as_str() != id),
                    "{id}: {:#?}",
                    self.log
                );
            }
            return;
        }
        assert_eq!(reply.status, 200, "{:#?}", self.log);
        match asked {
            Asked::Notify { .. } => {
                self.count("notified");
                self.notified += 1;
            }
            Asked::RedirectNow { ids } => {
                self.count("redirected now");
                let everything = reply.header("Session").is_none();
                if everything {
                    self.managed
                        .clone()
                        .iter()
                        .for_each(|id| self.drop_session(id));
                }
                ids.iter().for_each(|id| self.drop_session(id));
            }
            Asked::RedirectAt { id: Some(id), at } => {
                self.count("redirected later");
                self.ends.insert(id, at);
            }
            Asked::RedirectAt { id: None, at } => {
                self.count("connection redirected later");
                let managed = &self.managed;
                self.ends.retain(|id, _| !managed.contains(id));
                self.connection_ends = Some(at);
            }
            Asked::Ended => self.count("torn down"),
            Asked::Nothing { .. } => {}
        }
    }

    fn on_client_message(&mut self, message: &Written) {
        match message {
            Written::Reply(reply) => self.on_reply(reply),
            Written::Request(_) if self.is_over => {}
            Written::Request(sent) => self.on_client_request(sent),
            Written::Close => unreachable!("not on the wire"),
        }
    }

    fn on_client_request(&mut self, sent: &Sent) {
        let answer = self.server.handle(sent, &mut self.random);
        self.say(format!(
            "client {}: {} {:?}: {}",
            sent.cseq(),
            sent.method,
            sent.header("Session"),
            String::from_utf8_lossy(&answer[..12])
        ));
        self.managed
            .extend(sent.header("Session").map(str::to_owned));
        if sent.method == "TEARDOWN" && !answer.starts_with(b"RTSP/2.0 200") {
            self.refused
                .extend(sent.header("Session").map(str::to_owned));
        }
        let sessions = &self.server.sessions;
        self.managed.retain(|id| sessions.contains_key(id));
        self.ends.retain(|id, _| sessions.contains_key(id));
        if let Written::Reply(reply) = Written::read(&answer) {
            let named = reply.header("Session").map(str::to_owned);
            self.managed
                .extend(named.filter(|id| sessions.contains_key(id)));
        }
        self.down.push_back(answer);
    }

    /// The connection is gone. A server may end what it asked the client to leave when it hears
    /// nothing (§13.10). Of two times it named, without knowing that the second arrived, it keeps to
    /// the later, and it enforces none that the client may not have heard of.
    fn server_loses_connection(&mut self) {
        let managed: Vec<_> = self.managed.iter().cloned().collect();
        for id in &managed {
            if let Some(at) = self.end_of(id) {
                self.ends.insert(id.clone(), at);
            }
        }
        self.managed.clear();
        for (_, asked) in core::mem::take(&mut self.asked) {
            match asked {
                Asked::RedirectNow { ids } => ids.iter().for_each(|id| self.drop_session(id)),
                Asked::RedirectAt { id, at } => {
                    for id in id.as_ref().map_or(&managed[..], core::slice::from_ref) {
                        if let Some(end) = self.ends.get_mut(id) {
                            let may_end = self.may_end.entry(id.clone()).or_insert(*end);
                            *may_end = at.min(*end).min(*may_end);
                            *end = at.max(*end);
                        }
                    }
                }
                _ => {}
            }
        }
        self.connection_ends = None;
        self.server.pipelines.clear();
        self.is_over = false;
        self.next_cseq = 0;
        self.down.clear();
    }

    /// Stops the service that is over.
    fn stop_service(&mut self) {
        let now = self.host.now;
        let is_past = |at: Instant| at.checked_add(GRACE).unwrap() < now;
        let ids: Vec<_> = self.server.sessions.keys().cloned().collect();
        for id in ids {
            if self.end_of(&id).is_some_and(is_past) {
                self.drop_session(&id);
            }
        }
    }

    // --- The client ------------------------------------------------------------------------------

    fn operate(&mut self) {
        if !self.host.client.is_connected() {
            return;
        }
        let may_open = self.keys.len() < MAX_SESSIONS;
        let key = if self.keys.is_empty() || may_open && self.random.one_in(5) {
            let startup = [Startup::Pipelined, Startup::Sequential][self.random.below(2)];
            let key = self.host.client.open(startup).unwrap();
            self.keys.push(key);
            key
        } else {
            self.keys[self.random.below(self.keys.len())]
        };
        let number = u8::try_from(self.random.below(3)).unwrap();
        let target = if self.random.one_in(3) {
            track(number)
        } else {
            uri(SERVER)
        };
        let block = u8::try_from(key.get() % 10).unwrap() * 20;
        let now = self.host.now;
        let client = &mut self.host.client;
        let _ = match self.random.below(9) {
            0..=3 => client.setup(key, &track(number), interleaved(block + 2 * number), now),
            4 | 5 => client.play(key, &target, PlayRequest::new(), now),
            6 => client.pause(key, &target, now),
            7 => client.options(Some(key), &uri(SERVER), now),
            _ => client.teardown(key, &target, now),
        };
        self.pump();
    }

    /// Takes what the client wrote and what it says. On `Close` the server still reads what was
    /// written before.
    fn pump(&mut self) {
        let mut closes = false;
        loop {
            for written in self.host.written() {
                match written {
                    Written::Close => closes = true,
                    other => self.up.push_back(other),
                }
            }
            let events = self.host.events();
            if events.is_empty() {
                break;
            }
            for event in events {
                self.on_event(&event);
            }
        }
        for key in &self.keys {
            if let Some(id) = self.host.client.session_id(*key) {
                self.names.insert(*key, id.to_string());
            }
        }
        if closes {
            self.say("client closes");
            self.count("closed");
            while let Some(message) = self.up.pop_front() {
                self.on_client_message(&message);
            }
            self.server_loses_connection();
        }
    }

    fn on_event(&mut self, event: &Event) {
        match event {
            Event::SessionEnded {
                session, reason, ..
            } => {
                self.say(format!("session {session} ended: {reason}"));
                let known = self.keys.len();
                self.keys.retain(|key| key != session);
                assert_eq!(self.keys.len() + 1, known, "ended twice: {:#?}", self.log);
            }
            Event::Notified { session, .. } => {
                assert!(self.keys.contains(session), "{:#?}", self.log);
                self.told += 1;
            }
            _ => {}
        }
    }

    // --- Both ------------------------------------------------------------------------------------

    /// Delivers one message at a time, from either side, until there is none. `more` requests of each
    /// side are made while others are on the way.
    fn deliver(&mut self, mut more: usize) {
        self.pump();
        while !(self.up.is_empty() && self.down.is_empty() && more == 0) {
            match self.random.below(4) {
                0 if more > 0 => {
                    more -= 1;
                    self.ask();
                }
                1 if more > 0 => {
                    more -= 1;
                    self.operate();
                }
                2 => {
                    if let Some(message) = self.up.pop_front() {
                        self.on_client_message(&message);
                    }
                }
                _ => {
                    if let Some(message) = self.down.pop_front() {
                        self.host.receive(message);
                        self.pump();
                    }
                }
            }
        }
    }

    /// Breaks the connection with requests of the server on the way in either direction, and makes
    /// another.
    fn reconnect(&mut self) {
        for _ in 0..self.random.below(4) {
            self.ask();
        }
        for _ in 0..self.random.below(4) {
            if let Some(message) = self.down.pop_front() {
                self.host.receive(message);
                self.pump();
            }
        }
        for _ in 0..self.random.below(3) {
            if let Some(message) = self.up.pop_front() {
                self.on_client_message(&message);
            }
        }
        // What the client asked by itself meanwhile, a TEARDOWN of what nobody wants, is lost too.
        self.up.clear();
        self.say("broken");
        self.count("broken");
        if self.host.client.is_connected() {
            let now = self.host.now;
            self.host.client.on_closed(now);
            self.server_loses_connection();
        }
        self.told = 0;
        self.notified = 0;
        self.pump();
        self.told = 0;
        self.connect();
    }

    fn connect(&mut self) {
        self.host.connect(Security::Plain);
        self.say("connected");
        self.deliver(0);
    }

    /// Time passes, and each deadline of the client is met when it is due.
    fn pass(&mut self) {
        let time = Duration::from_millis(JUMPS[self.random.below(JUMPS.len())]);
        let until = self.host.now.checked_add(time).unwrap();
        while let Some(due) = self.host.client.next_deadline().filter(|due| *due <= until) {
            self.host.now = self.host.now.max(due);
            self.stop_service();
            self.host.client.on_deadline(self.host.now);
            let next = self.host.client.next_deadline();
            assert!(
                next.is_none_or(|next| next > self.host.now),
                "{next:?} at {:?}: {:#?}",
                self.host.now,
                self.log
            );
            self.say(format!("deadline {:?}", self.host.now));
            self.deliver(0);
        }
        self.host.now = until;
        self.stop_service();
    }

    fn agree(&self, seed: u64) {
        let log = &self.log[self.log.len().saturating_sub(60)..];
        let client = &self.host.client;
        assert_eq!(self.told, self.notified, "seed {seed}: {log:#?}");
        assert!(self.asked.is_empty() || !client.is_connected());
        for key in &self.keys {
            let believed = (client.state(*key).unwrap(), client.streams(*key).len());
            let session = client.session_id(*key).map(ToString::to_string);
            let session = session.and_then(|id| self.server.sessions.get(&id));
            let real = match session {
                None => (SessionState::Init, 0),
                Some(session) if session.plays => (SessionState::Play, session.streams.len()),
                Some(session) => (SessionState::Ready, session.streams.len()),
            };
            assert_eq!(believed, real, "seed {seed}, session {key}: {log:#?}");
        }
        for id in self.server.sessions.keys() {
            let ends = self.may_end.get(id).copied().or_else(|| self.end_of(id));
            let is_leaving =
                self.refused.contains(id) || ends.is_some_and(|at| at <= self.host.now);
            let owner = self.keys.iter().find(|key| self.names.get(key) == Some(id));
            assert!(
                owner.is_some() || is_leaving,
                "seed {seed}: nobody knows {id}: {log:#?}"
            );
        }
    }
}

fn seeds() -> u64 {
    let more = std::env::var("RTSP_MODEL_SEEDS").ok();
    more.map_or(SEEDS, |seeds| seeds.parse().expect("a number"))
}

#[test]
fn both_sides_agree_after_every_round_whoever_asks() {
    let mut counts = BTreeMap::<_, usize>::new();
    for seed in 1..=seeds() {
        let mut world = World::new(seed);
        for _ in 0..ROUNDS {
            if !world.host.client.is_connected() {
                world.connect();
            } else if world.random.one_in(10) {
                world.reconnect();
            }
            world.agree(seed);
            let more = world.random.below(8);
            world.deliver(more);
            world.agree(seed);
            if world.random.one_in(3) {
                world.pass();
                world.agree(seed);
            }
        }
        for (what, count) in world.counts {
            *counts.entry(what).or_default() += count;
        }
    }
    println!("{counts:#?}");
    for what in [
        "454",
        "notified",
        "redirected now",
        "redirected later",
        "connection redirected later",
        "torn down",
        "closed",
        "broken",
    ] {
        assert!(
            counts.get(what).is_some_and(|count| *count > 50),
            "{what}: {counts:?}"
        );
    }
}
