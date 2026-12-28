//! `v2::Client` against a server made for this test alone, over random requests, failures and
//! reconnections: whenever every answer is in, both sides agree on the sessions, their states and
//! their streams, and the server has no session the client does not know.
//!
//! The server follows RFC 7826 §12, §13, §18.33 and App. B and shares no code with the client.

use std::collections::{BTreeMap, VecDeque};

use rtsp_runtime::v2::{Action, Event, PlayRequest, Security, SessionKey, SessionState, Startup};

use super::host::{Host, SERVER, Sent, answer, interleaved, track, uri};

const RUNS: u64 = 3_000;
const STEPS: usize = 80;
const MAX_SESSIONS: usize = 3;
const STREAMS: u8 = 3;
const CHANNELS_PER_SESSION: u8 = 20;

pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % limit as u64).unwrap()
    }

    pub fn one_in(&mut self, limit: usize) -> bool {
        self.below(limit) == 0
    }
}

#[derive(Debug, Default)]
pub struct ServerSession {
    pub plays: bool,
    pub streams: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Server {
    pub sessions: BTreeMap<String, ServerSession>,
    /// The bindings of `Pipelined-Requests` on this connection.
    pub pipelines: BTreeMap<String, String>,
    created: usize,
}

impl Server {
    pub fn handle(&mut self, request: &Sent, random: &mut Random) -> Vec<u8> {
        let cseq = request.cseq();
        let pipeline = request.header("Pipelined-Requests").map(str::to_owned);
        let named = request.header("Session").map(str::to_owned);
        let bound = pipeline.as_ref().and_then(|p| self.pipelines.get(p));
        let id = named.clone().or_else(|| bound.cloned());
        let fails = random.one_in(6);
        let transport = request
            .header("Transport")
            .map(|transport| format!("Transport: {transport}\n"))
            .unwrap_or_default();
        let facts = "Range: npt=0-\nSeek-Style: RAP\nAccept-Ranges: npt\n\
                     Media-Properties: Immutable\nAllow: PLAY";

        let session = id.as_ref().and_then(|id| self.sessions.get_mut(id));
        let (Some(id), Some(session)) = (id, session) else {
            if request.method != "SETUP" || named.is_some() {
                return answer(cseq, 454, "");
            }
            if fails {
                return answer(cseq, 461, "");
            }
            self.created += 1;
            let id = format!("session{:03}", self.created);
            let session = ServerSession {
                plays: false,
                streams: vec![request.uri.clone()],
            };
            self.sessions.insert(id.clone(), session);
            self.pipelines
                .extend(pipeline.map(|pipeline| (pipeline, id.clone())));
            return answer(cseq, 200, &format!("Session: {id}\n{transport}{facts}"));
        };

        let is_known = session.streams.contains(&request.uri);
        let is_one_of_several = is_known && session.streams.len() > 1;
        let status = match request.method.as_str() {
            _ if fails => 500,
            "SETUP" if is_known && session.plays && random.one_in(2) => 455,
            "SETUP" if is_known => 200,
            "SETUP" if session.plays => 455,
            "SETUP" => {
                session.streams.push(request.uri.clone());
                200
            }
            "PLAY" | "PAUSE" if is_one_of_several => 460,
            "PLAY" | "PAUSE" => {
                session.plays = request.method == "PLAY";
                200
            }
            "TEARDOWN" if is_one_of_several && session.plays => 455,
            "TEARDOWN" if is_one_of_several => {
                session.streams.retain(|stream| *stream != request.uri);
                200
            }
            "TEARDOWN" => {
                self.sessions.remove(&id);
                self.pipelines.retain(|_, bound| *bound != id);
                return answer(cseq, 200, "");
            }
            _ => 200,
        };
        answer(cseq, status, &format!("Session: {id}\n{transport}{facts}"))
    }
}

struct World {
    host: Host,
    server: Server,
    random: Random,
    unread: VecDeque<Vec<u8>>,
    keys: Vec<SessionKey>,
    names: BTreeMap<SessionKey, String>,
    log: Vec<String>,
    /// The last event read was `Disconnected` and no `on_connected` came since.
    ended: bool,
}

impl World {
    fn new(seed: u64) -> Self {
        Self {
            host: Host::connected(),
            server: Server::default(),
            random: Random::new(seed),
            unread: VecDeque::new(),
            keys: Vec::new(),
            names: BTreeMap::new(),
            log: Vec::new(),
            ended: false,
        }
    }

    /// Every event read since the last call. After `Event::Disconnected` nothing more comes until
    /// `on_connected` (docs/ENGINES.md rule 4, #5315): `Disconnected` is the last event of its
    /// connection. A session that ended is forgotten.
    fn drain(&mut self) -> Vec<Event> {
        let events = self.host.events();
        if self.ended {
            for event in &events {
                assert!(
                    matches!(event, Event::SessionEnded { .. }),
                    "an event came after Disconnected and before on_connected: {events:#?}\n{:#?}",
                    self.log
                );
            }
        }
        let ended = events
            .iter()
            .position(|event| matches!(event, Event::Disconnected(_)));
        if let Some(at) = ended {
            assert_eq!(
                at,
                events.len() - 1,
                "Disconnected is the last event of its connection: {events:#?}"
            );
            self.ended = true;
        }
        for event in &events {
            if let Event::SessionEnded { session, .. } = event {
                self.keys.retain(|key| key != session);
            }
        }
        events
    }

    /// `on_connected` for a new connection: the host has seen the end of the old one first.
    fn connect(&mut self) {
        self.drain();
        self.ended = false;
        self.host.connect(Security::Plain);
    }

    fn session(&mut self) -> SessionKey {
        if self.keys.is_empty() || (self.keys.len() < MAX_SESSIONS && self.random.one_in(6)) {
            let startup = [Startup::Pipelined, Startup::Sequential][self.random.below(2)];
            let key = self.host.client.open(startup).unwrap();
            self.keys.push(key);
            return key;
        }
        self.keys[self.random.below(self.keys.len())]
    }

    fn request(&mut self) {
        let key = self.session();
        let stream = u8::try_from(self.random.below(usize::from(STREAMS))).unwrap();
        let target = if self.random.one_in(2) {
            uri(SERVER)
        } else {
            track(stream)
        };
        let block = u8::try_from(key.get() % 10).unwrap() * CHANNELS_PER_SESSION;
        let now = self.host.now;
        let client = &mut self.host.client;
        let operation = self.random.below(9);
        let made = match operation {
            0 | 1 => client.setup(key, &track(stream), interleaved(block + 2 * stream), now),
            2 | 3 => client.play(key, &target, PlayRequest::new(), now),
            4 => client.pause(key, &target, now),
            5 => client.teardown(key, &target, now),
            _ => return,
        };
        self.log.push(format!(
            "{key}: {operation} {} {}",
            target.path(),
            if made.is_ok() { "sent" } else { "refused" }
        ));
    }

    fn serve(&mut self) {
        for request in self.host.sent() {
            let answer = self.server.handle(&request, &mut self.random);
            self.unread.push_back(answer);
        }
    }

    fn read_answers(&mut self, in_order: bool) {
        let count = if self.random.one_in(3) {
            self.random.below(self.unread.len() + 1)
        } else {
            self.unread.len()
        };
        for _ in 0..count {
            let place = if in_order {
                0
            } else {
                self.random.below(self.unread.len())
            };
            let answer = self.unread.remove(place).unwrap();
            self.host.receive(answer);
        }
    }

    /// Only with every answer read: what the server did for a lost request the client cannot know.
    fn reconnect(&mut self) {
        let now = self.host.now;
        self.host.client.on_closed(now);
        self.server.pipelines.clear();
        self.connect();
        self.serve();
        self.log.push("reconnected".to_owned());
        self.read_answers(true);
    }

    fn check(&mut self) {
        self.drain();
        for key in &self.keys {
            if let Some(id) = self.host.client.session_id(*key) {
                self.names.insert(*key, id.to_string());
            }
        }
        if !self.unread.is_empty() {
            return;
        }
        for key in &self.keys {
            let client = &self.host.client;
            let believed = (client.state(*key).unwrap(), client.streams(*key).len());
            let session = self
                .names
                .get(key)
                .and_then(|id| self.server.sessions.get(id));
            let real = match session {
                None => (SessionState::Init, 0),
                Some(session) if session.plays => (SessionState::Play, session.streams.len()),
                Some(session) => (SessionState::Ready, session.streams.len()),
            };
            assert_eq!(believed, real, "session {key}: {:#?}", self.log);
        }
        for id in self.server.sessions.keys() {
            let owner = self.keys.iter().find(|key| self.names.get(key) == Some(id));
            assert!(owner.is_some(), "nobody knows {id}: {:#?}", self.log);
        }
    }
}

fn agree(in_order: bool) {
    for seed in 1..=RUNS {
        let mut world = World::new(seed);
        for _ in 0..STEPS {
            world.request();
            world.serve();
            if world.random.one_in(3) {
                world.read_answers(in_order);
                if world.unread.is_empty() && world.random.one_in(8) {
                    world.reconnect();
                }
                world.check();
            }
        }
    }
}

#[test]
fn client_and_server_agree_after_every_exchange() {
    agree(true);
}

/// §12 has the server answer in order. A client that is wrong about a session because a proxy did not
/// keep to it would be no better off.
#[test]
fn they_agree_when_the_answers_come_in_any_order() {
    agree(false);
}

const JUMPS: [u64; 4] = [0, 400, 20_000, 700_000];

impl World {
    /// What the host does with the client: write, and on `Close` start over on a new connection.
    fn serve_whatever_comes(&mut self) {
        for action in self.host.actions() {
            match action {
                Action::Send(bytes) => {
                    let answer = self.server.handle(&Sent::read(&bytes), &mut self.random);
                    self.unread.push_back(answer);
                }
                Action::Close => {
                    self.unread.clear();
                    self.server.pipelines.clear();
                    self.host.client.on_closed(self.host.now);
                    self.connect();
                }
                other => panic!("{other:?}"),
            }
        }
        self.drain();
    }

    fn assert_settled(&self, what: &str) {
        let now = self.host.now;
        let after = self.host.client.next_deadline();
        assert!(
            after.is_none_or(|after| after > now),
            "still due at {after:?} after {what}({now:?}): {:#?}",
            self.log
        );
    }

    /// The host's loop, over a clock that stands still or jumps: whatever `on_deadline` did or
    /// failed to do, nothing is due when it returns.
    fn tick(&mut self) {
        let jump = JUMPS[self.random.below(JUMPS.len())];
        self.host.wait(core::time::Duration::from_millis(jump));
        let now = self.host.now;
        for _ in 0..8 {
            if self.host.client.next_deadline().is_none_or(|due| due > now) {
                break;
            }
            self.host.client.on_deadline(now);
            self.assert_settled("on_deadline");
            self.serve_whatever_comes();
        }
        self.host.client.on_deadline(now);
        self.assert_settled("an unneeded on_deadline");
        self.serve_whatever_comes();
    }
}

/// After `on_deadline(now)`, `next_deadline` is `None` or later than `now`, in every state, whether
/// the clock stands still or jumps past every timeout; a host looping on it would never leave else.
#[test]
fn no_deadline_is_left_due_after_on_deadline() {
    for seed in 1..=RUNS {
        let mut world = World::new(seed);
        for _ in 0..STEPS {
            world.request();
            world.serve_whatever_comes();
            if world.random.one_in(2) {
                world.tick();
            }
            if world.random.one_in(3) {
                world.read_answers(true);
                world.serve_whatever_comes();
            }
        }
    }
}
