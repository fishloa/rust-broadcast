//! `v2::Client` and `v2::Server` at the two ends of connections that delay, cross, cut and lose what
//! they carry, with both sides asking at random, legally and not.
//!
//! A [`Referee`] reads what is delivered and says what each side has to believe after every step. It is
//! written from RFC 7826 (§10.2, §10.4, §10.5, §13, App. B) and knows neither engine: the server's half
//! is the [`Model`] of [`super::server_model`], which also says how each request has to be answered.

use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use rtsp_runtime::v2::{
    Action, Client, ConnectionEnd, ConnectionRedirect, Event, ParameterRequest, PlayRequest,
    Security, ServerAction, ServerError, ServerEvent, SessionKey, SessionState, Startup,
    TerminateReason, UtcTime,
};

use super::bench::{Bench, Got, MOVIE, conn, read_all, ticket, track, uri};
use super::client_model::Random;
use super::host::{self, Sent};
use super::server_asks::{at_once, elsewhere, ended, slower, updated};
use super::server_model::{
    FORMATS, Fault, Media, Model, Mood, Naming, Request, State, Stream, TRACKS, Uri, host_answer,
    runs, small_config,
};

const STEPS: usize = 250;
const NOON: &str = "2026-12-24T12:00:00Z";
/// §10.4, for either side.
const RESPONSE_TIMEOUT: u64 = 10;
/// The design: how long an answer may take in all, whatever the client does.
const RESPONSE_LIMIT: u64 = 60;
/// The caps of [`small_config`] on requests that wait and on the bytes of a connection.
const MAX_WAITING: usize = 3;
const MAX_BYTES: usize = 700;
/// The requests of the test itself, which the client does not know of, and those that the server does
/// not know of.
const FOREIGN: u32 = 500_000;

// --- What has to be ---------------------------------------------------------

/// A request of the server that waits for its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Notice,
    /// The session, if it is to end with the answer.
    Redirect(Option<usize>),
    RedirectAll {
        is_immediate: bool,
    },
    Teardown,
    TeardownAll,
}

/// Such a request, and what decides how long it waits.
#[derive(Debug, Clone, Copy)]
struct Open {
    what: Asked,
    /// The session it is about.
    session: Option<usize>,
    /// Since when its time counts, and since when there is no way around it.
    since: u64,
    sent: u64,
}

/// One connection as the server has it.
#[derive(Debug, Default)]
struct Line {
    is_up: bool,
    stopped_at: Option<u64>,
    /// The host has a question about the first request.
    is_at_host: bool,
    /// After `TEARDOWN *` nothing the client asks is looked at.
    is_leaving: bool,
    /// Requests that were delivered and not answered.
    waiting: VecDeque<(u32, Request, usize)>,
    asked: BTreeMap<u32, Open>,
    /// How many requests went out.
    sent: u32,
    /// How the server has to close it.
    closes: Option<ConnectionEnd>,
}

/// What the client has to believe of one session.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Belief {
    id: Option<String>,
    plays: bool,
    streams: Vec<String>,
    /// The server has heard of it on this connection.
    is_managed: bool,
    redirect: Option<u64>,
}

#[derive(Debug, Default)]
struct Referee {
    model: Model,
    /// The identifiers of the sessions of the model.
    ids: Vec<String>,
    lines: BTreeMap<u64, Line>,
    beliefs: BTreeMap<SessionKey, Belief>,
    /// A REDIRECT of the client's connection for later.
    redirect: Option<u64>,
}

impl Referee {
    fn number(&self, id: &str) -> Option<usize> {
        self.ids.iter().position(|known| known == id)
    }

    /// §13.7.2, §13.10: "all sessions [...] being managed via the connection", also those that a request
    /// names which came over it and waits.
    fn end_all_on(&mut self, connection: u64) {
        let line = self.lines.get_mut(&connection).unwrap();
        let waiting = core::mem::take(&mut line.waiting);
        let mut over: BTreeSet<_> = waiting
            .iter()
            .filter_map(|(_, request, _)| self.model.named(connection, request))
            .collect();
        let sessions = self.model.sessions.iter();
        over.extend(
            sessions
                .filter(|(_, session)| session.connection == Some(connection))
                .map(|(number, _)| *number),
        );
        over.into_iter().for_each(|number| self.model.end(number));
    }

    /// An outcome that is as good as a yes: a 2xx, or none in time (§13.10).
    fn agreed(&mut self, connection: u64, asked: Asked) {
        let closes = match asked {
            Asked::Redirect(Some(session)) => return self.model.end(session),
            Asked::RedirectAll { is_immediate: true } => {
                self.end_all_on(connection);
                ConnectionEnd::Redirected
            }
            Asked::TeardownAll => ConnectionEnd::Terminated,
            _ => return,
        };
        self.lines.get_mut(&connection).unwrap().closes = Some(closes);
    }

    /// Time passes. The sessions whose clients were silent for too long, which nobody tells them.
    fn tick(&mut self, seconds: u64) -> Vec<String> {
        let now = self.model.clock + seconds;
        let before: Vec<_> = self.model.sessions.keys().copied().collect();
        self.model.wait(seconds);
        let over = before.into_iter();
        let over = over.filter(|number| !self.model.sessions.contains_key(number));
        let over = over.map(|number| self.ids[number].clone()).collect();
        let late: Vec<_> = self
            .lines
            .iter_mut()
            .flat_map(|(connection, line)| {
                let is_read = line.stopped_at.is_none();
                let is_late = move |_: &u32, open: &mut Open| {
                    is_read && now - open.since >= RESPONSE_TIMEOUT
                        || now - open.sent >= RESPONSE_LIMIT
                };
                let late = line.asked.extract_if(.., is_late);
                late.map(|(_, open)| (*connection, open.what))
            })
            .collect();
        for (connection, asked) in late {
            if let Asked::Redirect(Some(session)) = asked {
                // Not one that the client uses over another connection by now.
                let session = self.model.sessions.get(&session);
                if session.is_none_or(|session| session.connection != Some(connection)) {
                    continue;
                }
            }
            self.agreed(connection, asked);
        }
        over
    }

    /// What the caps of [`small_config`] do to each connection. The server looks at nothing behind a full
    /// queue, and reads nothing while it holds as many bytes as it may. No answer can come then, and that
    /// time does not count.
    fn measure(&mut self) {
        let clock = self.model.clock;
        for (connection, line) in &mut self.lines {
            let bytes: usize = line.waiting.iter().map(|(_, _, bytes)| bytes).sum();
            let has_enough = bytes >= MAX_BYTES;
            let is_behind = line.waiting.len() >= MAX_WAITING || has_enough;
            self.model.is_behind(*connection, is_behind);
            if has_enough {
                line.stopped_at.get_or_insert(clock);
            } else if let Some(since) = line.stopped_at.take() {
                let asked = line.asked.values_mut();
                asked.for_each(|open| open.since += clock - since.max(open.since));
            }
        }
    }

    /// How many first SETUPs the host has, each of which keeps the place of a session.
    fn pending_sessions(&self) -> usize {
        let is_pending = |(connection, line): &(&u64, &Line)| {
            let front = line.waiting.front().filter(|_| line.is_at_host);
            front.is_some_and(|(_, request, _)| {
                request.method == "SETUP" && self.model.named(**connection, request).is_none()
            })
        };
        self.lines.iter().filter(is_pending).count()
    }

    fn close(&mut self, connection: u64) {
        let line = self.lines.get_mut(&connection).unwrap();
        *line = Line::default();
        self.model.close(connection);
    }

    // --- The client ---------------------------------------------------------

    fn belief(&mut self, id: &str) -> Option<SessionKey> {
        let mut all = self.beliefs.iter();
        all.find(|(_, belief)| belief.id.as_deref() == Some(id))
            .map(|(key, _)| *key)
    }

    /// The answer to a request of the session `key` has arrived.
    fn on_answer(&mut self, key: SessionKey, request: &Sent, got: &Got) {
        let Some(belief) = self.beliefs.get_mut(&key) else {
            return;
        };
        let was_named = request.header("Session").is_some();
        let is_success = (200..300).contains(&got.status);
        if got.status == 454 && was_named && request.header("Session") == belief.id.as_deref() {
            self.beliefs.remove(&key);
            return;
        }
        if is_success && belief.id.is_none() {
            belief.id = got.session().map(str::to_owned);
            belief.is_managed = belief.id.is_some();
        }
        // App. B.4: "A response code of 3rr will result in that the session being ended".
        if got.status == 302 && belief.id.is_some() {
            self.beliefs.remove(&key);
            return;
        }
        // An answer about a session that the server has made instead (§18.33) says nothing of this one.
        let is_ours = got.session().is_none() || got.session() == belief.id.as_deref();
        if !is_success || !is_ours {
            return;
        }
        let of_stream = belief.streams.contains(&request.uri);
        match &*request.method {
            "SETUP" if !of_stream => belief.streams.push(request.uri.clone()),
            "PLAY" => belief.plays = true,
            "PAUSE" => belief.plays = false,
            // §13.7.1: the `Session` header says that there is still one.
            // A stream whose SETUP was not answered is none to the client, which takes the URI for that of
            // the session (the design, section 3, "End of session").
            "TEARDOWN" if got.session().is_some() && of_stream => {
                belief.streams.retain(|stream| *stream != request.uri);
            }
            "TEARDOWN" => drop(self.beliefs.remove(&key)),
            _ => {}
        }
    }

    /// A request of the server has arrived, and the client has answered it. Whether the client leaves
    /// the connection.
    fn on_asked(&mut self, asked: &Sent, status: u16) -> bool {
        let id = asked.header("Session").map(str::to_owned);
        let key = id.as_deref().map(|id| self.belief(id));
        let wanted = match (&*asked.method, key) {
            ("SET_PARAMETER", _) => 501,
            (_, Some(None)) => 454,
            ("PLAY_NOTIFY", None) => 454,
            ("PLAY_NOTIFY", _) if asked.header("Notify-Reason") == Some("x-other") => 465,
            ("TEARDOWN", Some(Some(key))) if self.is_one_of_several(key, &asked.uri) => 460,
            _ => 200,
        };
        assert_eq!(status, wanted, "{asked:?}");
        if status != 200 || asked.method == "PLAY_NOTIFY" {
            return false;
        }
        let time = asked.header("Terminate-Reason").unwrap();
        let due = time
            .contains("time=")
            .then(|| self.model.clock + seconds_left(asked));
        let is_later = asked.method == "REDIRECT" && due.is_some();
        match key.flatten() {
            Some(key) if is_later => self.beliefs.get_mut(&key).unwrap().redirect = due,
            Some(key) => drop(self.beliefs.remove(&key)),
            None if is_later => {
                self.redirect = due;
                let managed = self.beliefs.values_mut().filter(|b| b.is_managed);
                managed.for_each(|belief| belief.redirect = None);
            }
            None => {
                self.beliefs.retain(|_, belief| !belief.is_managed);
                return true;
            }
        }
        false
    }

    fn is_one_of_several(&self, key: SessionKey, uri: &str) -> bool {
        let streams = &self.beliefs[&key].streams;
        streams.len() > 1 && streams.iter().any(|stream| stream == uri)
    }

    /// App. B: "RedP reached".
    fn leave_redirected(&mut self) -> Vec<String> {
        let (now, shared) = (self.model.clock, self.redirect);
        let is_over = |_: &SessionKey, belief: &mut Belief| {
            let shared = shared.filter(|_| belief.is_managed);
            belief.redirect.or(shared).is_some_and(|due| due <= now)
        };
        let over = self.beliefs.extract_if(.., is_over);
        over.filter_map(|(_, belief)| belief.id).collect()
    }

    /// The client has no connection any more.
    fn lose(&mut self) {
        let shared = self.redirect.take();
        for belief in self.beliefs.values_mut() {
            if belief.is_managed {
                belief.redirect = belief.redirect.or(shared);
            }
            if belief.id.is_none() {
                *belief = Belief::default();
            }
            belief.is_managed = false;
        }
    }
}

/// The `time` of a REDIRECT less its `Date` (§13.10).
fn seconds_left(asked: &Sent) -> u64 {
    use super::server_appendix::typed;
    use rtsp_runtime::v2::{Date, Reading};
    let reason = typed!(TerminateReason, asked.header("Terminate-Reason").unwrap());
    let date = typed!(Date, asked.header("Date").unwrap());
    let time = reason.time().unwrap().timestamp().unwrap();
    let left = time.duration_since(date.timestamp().unwrap());
    u64::try_from(left.as_secs()).unwrap()
}

// --- The world --------------------------------------------------------------

/// The bytes on their way between the two ends of one connection, message by message.
#[derive(Debug, Default)]
struct Pipe {
    up: VecDeque<Vec<u8>>,
    down: VecDeque<Vec<u8>>,
    /// The client has closed it, which the server learns after everything before.
    is_closed: bool,
}

struct World {
    bench: Bench,
    client: Client,
    media: Media,
    referee: Referee,
    pipes: BTreeMap<u64, Pipe>,
    /// The connection of the client.
    current: Option<u64>,
    connections: u64,
    questions: VecDeque<ServerEvent>,
    /// Requests of the client by connection and number, with the session they are about.
    sent: BTreeMap<(u64, u32), (Option<SessionKey>, Sent)>,
    foreign: u32,
    /// The host in the mood for the question it answers now.
    mood: Mood,
    /// Sessions of which one side did something that the other cannot know.
    uncertain: BTreeSet<String>,
    random: Random,
    log: Vec<String>,
    counts: BTreeMap<&'static str, usize>,
}

impl Drop for World {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{:#?}", self.log);
        }
    }
}

impl World {
    fn new(seed: u64) -> Self {
        let mut world = Self {
            bench: Bench::new(small_config()),
            client: Client::new(host::config(MOVIE)),
            media: Media::new(),
            referee: Referee::default(),
            pipes: BTreeMap::new(),
            current: None,
            connections: 0,
            questions: VecDeque::new(),
            sent: BTreeMap::new(),
            foreign: FOREIGN,
            mood: Mood::Willing,
            uncertain: BTreeSet::new(),
            random: Random::new(seed),
            log: Vec::new(),
            counts: BTreeMap::new(),
        };
        let noon = NOON.parse().unwrap();
        world.bench.server.set_wall_clock(noon, world.bench.now);
        world.connect();
        world
    }

    fn say(&mut self, what: impl Into<String>) {
        self.log.push(what.into());
    }

    fn count(&mut self, what: &'static str) {
        *self.counts.entry(what).or_default() += 1;
    }

    // --- Connections --------------------------------------------------------

    fn connect(&mut self) {
        if self.current.is_some() {
            return;
        }
        self.connections += 1;
        let number = self.connections;
        self.bench.accept(number);
        self.pipes.insert(number, Pipe::default());
        let line = Line {
            is_up: true,
            ..Line::default()
        };
        self.referee.lines.insert(number, line);
        self.say(format!("connection {number}"));
        self.current = Some(number);
        let untold = self.referee.leave_redirected();
        self.uncertain.extend(untold);
        let now = self.bench.now;
        self.client.on_connected(Security::Plain, now).unwrap();
        self.collect(None);
    }

    /// The client is gone from its connection, by itself or because it was cut off.
    fn client_closed(&mut self) {
        let number = self.current.take().unwrap();
        self.say(format!("the client leaves {number}"));
        // What was asked and not answered: the client cannot know what became of it.
        for ((connection, _), (key, sent)) in &self.sent {
            let id = sent.header("Session").map(str::to_owned);
            let of_key = key.and_then(|key| self.referee.beliefs.get(&key)?.id.clone());
            if *connection == number {
                self.uncertain.extend(id.or(of_key));
            }
        }
        self.sent.retain(|(connection, _), _| *connection != number);
        self.referee.lose();
        let is_cut = self.random.one_in(2);
        let pipe = self.pipes.get_mut(&number).unwrap();
        // The server may have ended sessions the client will never hear of.
        let lost: Vec<_> = pipe.down.drain(..).collect();
        lost.iter().for_each(|lost| self.never_arrives(lost));
        let pipe = self.pipes.get_mut(&number).unwrap();
        pipe.is_closed = true;
        if is_cut {
            let lost: Vec<_> = pipe.up.drain(..).collect();
            self.uncertain
                .extend(lost.iter().filter_map(|lost| id_in(lost)));
            // An answer about the whole connection may be among them.
            let sessions = self.referee.model.sessions.iter();
            let on_it = sessions.filter(|(_, session)| session.connection == Some(number));
            let on_it = on_it.filter(|_| !lost.is_empty());
            self.uncertain
                .extend(on_it.map(|(at, _)| self.referee.ids[*at].clone()));
        }
    }

    fn cut(&mut self) {
        if self.current.is_some() {
            self.client.on_closed().unwrap();
            self.count("cut");
            self.client_closed();
            self.collect(None);
        }
    }

    /// The server learns that a connection has ended.
    fn server_closed(&mut self, number: u64) {
        self.say(format!("the server hears that {number} is over"));
        self.pipes.remove(&number);
        if self.referee.lines[&number].is_up {
            let now = self.bench.now;
            self.bench.server.on_closed(conn(number), now).unwrap();
            self.referee.close(number);
        }
        self.collect(None);
    }

    // --- What the engines say -----------------------------------------------

    /// Takes everything both engines have to say. `about` is the session of the request the test has just
    /// made of the client.
    fn collect(&mut self, about: Option<SessionKey>) {
        self.collect_server();
        while let Some(action) = self.client.poll() {
            let Action::Write(bytes) = action else {
                panic!("{action:?}")
            };
            self.client_writes(&bytes, about);
        }
        while let Some(event) = self.client.next_event() {
            if !matches!(event, Event::Media { .. } | Event::Damage(_)) {
                self.say(format!("client: {event:?}"));
            }
        }
        if let Some(action) = self.client.poll() {
            assert_eq!(action, Action::Close);
            self.count("client closes");
            self.client_closed();
        }
    }

    fn client_writes(&mut self, bytes: &[u8], about: Option<SessionKey>) {
        let number = self.current.expect("a connection to write to");
        if !bytes.starts_with(b"RTSP/") {
            let sent = Sent::read(bytes);
            let id = sent.header("Session").map(str::to_owned);
            let key = match &id {
                Some(id) => self.referee.belief(id),
                None => about,
            };
            if let Some(belief) = key.and_then(|key| self.referee.beliefs.get_mut(&key)) {
                belief.is_managed = belief.id.is_some();
            }
            self.sent.insert((number, sent.cseq()), (key, sent));
        }
        self.pipes
            .get_mut(&number)
            .unwrap()
            .up
            .push_back(bytes.to_vec());
    }

    fn collect_server(&mut self) {
        self.hear_server();
        self.referee.measure();
        let stopped = self.referee.lines.iter();
        let stopped = stopped.filter(|(_, line)| line.stopped_at.is_some());
        let stopped: BTreeSet<_> = stopped.map(|(number, _)| conn(*number)).collect();
        assert_eq!(self.bench.stopped, stopped, "who is not read");
    }

    fn hear_server(&mut self) {
        // A question is about the first request without an answer, so the answers come first.
        while let Some(action) = self.bench.server.poll(self.bench.now) {
            match action {
                ServerAction::Write {
                    connection, bytes, ..
                } => self.server_writes(connection.get(), &bytes),
                ServerAction::Close(connection) => self.server_closes(connection.get()),
                ServerAction::StopReading(connection) => {
                    self.bench.stopped.insert(connection);
                    self.say(format!("the server stops reading {connection}"));
                }
                ServerAction::ResumeReading(connection) => {
                    self.bench.stopped.remove(&connection);
                    self.say(format!("the server reads {connection} again"));
                }
                other => panic!("{other:?}"),
            }
        }
        while let Some(event) = self.bench.server.next_event() {
            match &event {
                ServerEvent::Cancelled(gone) => {
                    self.questions.retain(|open| ticket(open) != Some(*gone));
                }
                ServerEvent::Damage { .. } => panic!("{event:?}"),
                _ if ticket(&event).is_some() => {
                    self.is_asked(&event);
                    self.questions.push_back(event.clone());
                }
                _ => {}
            }
            self.say(format!("server: {event:?}"));
        }
    }

    /// The host has the first request of a connection that is not answered, and it is about the session
    /// that the request is led to (§12, §18.33). From now on that is controlled from here (§10.2).
    fn is_asked(&mut self, event: &ServerEvent) {
        let (method, session) = match event {
            ServerEvent::Setup { session, .. } => ("SETUP", Some(*session)),
            ServerEvent::Play { session, .. } | ServerEvent::PlayRefused { session, .. } => {
                ("PLAY", Some(*session))
            }
            ServerEvent::Pause { session, .. } => ("PAUSE", Some(*session)),
            ServerEvent::SetParameter { session, .. } => ("SET_PARAMETER", *session),
            // The engine answers one in a session by itself.
            ServerEvent::Options { .. } => ("OPTIONS", None),
            other => panic!("{other:?}"),
        };
        let session = session.and_then(|session| self.bench.server.session_id(session));
        let session = session.map(|id| self.referee.number(id.as_str()).unwrap());
        let connection = ticket(event).unwrap().connection().get();
        let line = self.referee.lines.get_mut(&connection).unwrap();
        assert!(!line.is_at_host, "one at a time");
        line.is_at_host = true;
        let (_, request, _) = &mut line.waiting[0];
        assert_eq!(request.method, method);
        let named = self.referee.model.named(connection, request);
        assert_eq!(session, named, "{request:?}");
        if let Some(number) = named {
            let session = self.referee.model.sessions.get_mut(&number).unwrap();
            assert!(!session.is_busy, "one request of a session at a time");
            session.connection = Some(connection);
            session.is_busy = true;
            // Whatever becomes of the binding of a pipeline meanwhile, the request is about this one.
            request.naming = Naming::Session(number);
            request.was_ready = matches!(event, ServerEvent::Play { .. });
        }
    }

    /// Every request that is not answered is at the host, or waits for one in the same session that is.
    fn nobody_is_forgotten(&self) {
        for (number, line) in &self.referee.lines {
            let Some((_, request, _)) = line.waiting.front().filter(|_| !line.is_at_host) else {
                continue;
            };
            let session = self.referee.model.named(*number, request);
            let session = session.map(|session| &self.referee.model.sessions[&session]);
            assert!(
                session.is_some_and(|session| session.is_busy),
                "{number}: {request:?}"
            );
        }
    }

    fn server_writes(&mut self, number: u64, bytes: &[u8]) {
        if bytes.starts_with(b"RTSP/") {
            let got = read_all(bytes).0.remove(0);
            if got.status != 100 {
                self.judge(number, &got);
            }
            if got.cseq() >= FOREIGN {
                return;
            }
        }
        if let Some(pipe) = self.pipes.get_mut(&number)
            && !pipe.is_closed
        {
            pipe.down.push_back(bytes.to_vec());
        } else {
            self.never_arrives(bytes);
        }
    }

    /// The client will not know what the server has said here.
    fn never_arrives(&mut self, bytes: &[u8]) {
        match id_in(bytes) {
            _ if bytes.starts_with(b"$") => {}
            Some(id) => drop(self.uncertain.insert(id)),
            None if bytes.starts_with(b"RTSP/") => {}
            None => {
                let beliefs = self.referee.beliefs.values();
                self.uncertain.extend(beliefs.filter_map(|b| b.id.clone()));
            }
        }
    }

    /// The server's answer is the one that the RFC has for this request in this state.
    fn judge(&mut self, number: u64, got: &Got) {
        let line = self.referee.lines.get_mut(&number).unwrap();
        if line.closes.is_some() && line.waiting.is_empty() {
            // Two REDIRECTs without an answer in the same moment: the session goes, and with it the request
            // at the host, and then the connection, of which the referee has taken everything already.
            assert_eq!(got.status, 454, "{got:#?}");
            return;
        }
        let (cseq, mut request, _) = line.waiting.pop_front().expect("a request to answer");
        assert_eq!(got.cseq(), cseq, "in the order of the requests (§12)");
        request.mood = self.mood;
        // The session ended while the host had the question, and nothing else is wrong any more.
        let was_at_host = core::mem::take(&mut line.is_at_host);
        if was_at_host && self.referee.model.named(number, &request).is_none() {
            request.fault = Fault::None;
        }
        // The host had it, and is done with it.
        if let Some(session) = self.referee.model.named(number, &request) {
            let session = self.referee.model.sessions.get_mut(&session).unwrap();
            session.is_busy = false;
        }
        // A redirection of the test's own request ends a session behind the back of the client.
        if let (302, Naming::Session(at), true) = (got.status, &request.naming, cseq >= FOREIGN) {
            self.uncertain.insert(self.referee.ids[*at].clone());
        }
        self.referee.model.reserved = self.referee.pending_sessions();
        let wanted = self.referee.model.handle(number, &request);
        assert_eq!(got.status, wanted.status, "{request:?} {got:#?}");
        self.count(match got.status {
            200 => "200",
            302 => "302",
            454 => "454",
            464 => "464",
            503 => "503",
            _ => "other status",
        });
        match (wanted.session, got.session()) {
            (Some(at), Some(id)) if at == self.referee.ids.len() => {
                self.referee.ids.push(id.to_owned());
            }
            (Some(at), id) => assert_eq!(id, Some(&*self.referee.ids[at])),
            (None, id) => assert_eq!(id, None),
        }
    }

    fn server_closes(&mut self, number: u64) {
        self.say(format!("the server closes {number}"));
        let line = &self.referee.lines[&number];
        if line.closes.is_none() {
            // §10.3: only one that has nothing on it.
            let owns = self.referee.model.sessions.values();
            let mut owns = owns.filter(|session| session.connection == Some(number));
            assert!(owns.next().is_none(), "{number} has a session");
            assert!(line.asked.is_empty() && line.waiting.is_empty());
        }
        self.count("server closes");
        self.referee.close(number);
        // Nobody reads it any more, whether the server had asked for that or not.
        self.bench.stopped.remove(&conn(number));
        self.questions
            .retain(|open| ticket(open).unwrap().connection() != conn(number));
        if self.pipes.get(&number).is_some_and(|pipe| pipe.is_closed) {
            self.pipes.remove(&number);
        }
    }

    // --- Steps --------------------------------------------------------------

    /// One message gets to the server, in two pieces.
    fn deliver_up(&mut self, number: u64) {
        if self.bench.stopped.contains(&conn(number)) {
            return;
        }
        let pipe = self.pipes.get_mut(&number).unwrap();
        let Some(bytes) = pipe.up.pop_front() else {
            if pipe.is_closed {
                self.server_closed(number);
            }
            return;
        };
        if !self.referee.lines[&number].is_up {
            return;
        }
        self.say(format!("to the server: {}", first_line(&bytes)));
        if bytes.starts_with(b"RTSP/") {
            let got = read_all(&bytes).0.remove(0);
            let line = self.referee.lines.get_mut(&number).unwrap();
            if let Some(Open { what: asked, .. }) = line.asked.remove(&got.cseq()) {
                match asked {
                    Asked::TeardownAll => self.referee.agreed(number, asked),
                    _ if got.status == 200 => self.referee.agreed(number, asked),
                    _ => {}
                }
            } else {
                // It came too late, and is told as damage.
                self.feed(number, &bytes);
                let event = self.bench.server.next_event();
                assert!(
                    matches!(event, Some(ServerEvent::Damage { .. })),
                    "{event:?}"
                );
                self.count("late answer");
                return self.collect(None);
            }
        } else {
            let sent = Sent::read(&bytes);
            let request = self.request_of(&sent);
            // What comes behind a full queue is looked at later.
            let is_seen = !self.referee.model.behind.contains(&number);
            let named = self.referee.model.named(number, &request);
            if self.referee.lines[&number].is_leaving {
                // The client ends it when the TEARDOWN arrives.
                named
                    .into_iter()
                    .for_each(|named| self.referee.model.end(named));
            } else if let Some(named) = named.filter(|_| is_seen) {
                let clock = self.referee.model.clock;
                let session = self.referee.model.sessions.get_mut(&named).unwrap();
                session.is_heard(clock);
            }
            let line = self.referee.lines.get_mut(&number).unwrap();
            if !line.is_leaving {
                line.waiting.push_back((sent.cseq(), request, bytes.len()));
            }
        }
        self.feed(number, &bytes);
        self.collect(None);
    }

    fn feed(&mut self, number: u64, bytes: &[u8]) {
        let cut = self.random.below(bytes.len() + 1);
        for piece in [&bytes[..cut], &bytes[cut..]] {
            // The first piece never ends a connection: it is no whole message.
            let now = self.bench.now;
            self.bench.server.on_data(conn(number), piece, now).unwrap();
        }
    }

    /// What the test has to know of a request to say what comes of it.
    fn request_of(&self, sent: &Sent) -> Request {
        const METHODS: [&str; 9] = [
            "SETUP",
            "PLAY",
            "PAUSE",
            "TEARDOWN",
            "OPTIONS",
            "DESCRIBE",
            "SET_PARAMETER",
            "GET_PARAMETER",
            "RECORD",
        ];
        let uri = match sent.uri.strip_prefix(&format!("{MOVIE}track")) {
            Some(number) => Uri::Track(number.parse().unwrap()),
            None if sent.uri == "*" => Uri::Server,
            None => Uri::Aggregate,
        };
        let naming = match (sent.header("Session"), sent.header("Pipelined-Requests")) {
            (Some(id), _) => self
                .referee
                .number(id)
                .map_or(Naming::Unknown, Naming::Session),
            (None, Some(number)) => Naming::Pipeline(number.parse().unwrap()),
            (None, None) => Naming::Nothing,
        };
        let method = METHODS.into_iter().find(|method| *method == sent.method);
        let fault = match (&*sent.method, sent.header("Require"), sent.header("Range")) {
            ("RECORD", _, _) => Fault::Method,
            (_, Some(_), _) => Fault::Feature,
            (_, _, Some("clock=20261224T110000Z-")) => Fault::RangeFormat,
            ("SETUP", _, _) if sent.header("Transport").is_none() => Fault::NoTransport,
            _ if sent.body == b"nothing: 1\r\n" => Fault::Unknown,
            _ => Fault::None,
        };
        Request {
            method: method.expect("a method"),
            uri,
            naming,
            fault,
            udp: false,
            mood: Mood::Willing,
            user: 0,
            reads: FORMATS[0],
            media: FORMATS[0],
            is_live: false,
            range: None,
            was_ready: false,
        }
    }

    /// One message gets to the client.
    fn deliver_down(&mut self) {
        let Some(number) = self.current else {
            return;
        };
        let pipe = self.pipes.get_mut(&number).unwrap();
        let Some(bytes) = pipe.down.pop_front() else {
            if !self.referee.lines[&number].is_up {
                self.client.on_closed().unwrap();
                self.client_closed();
                self.collect(None);
            }
            return;
        };
        if bytes.starts_with(b"REDIRECT") && self.random.one_in(4) {
            return self.refuse_for_the_client(number, &bytes);
        }
        let now = self.bench.now;
        self.client.on_data(&bytes, now).unwrap();
        if bytes.starts_with(b"$") {
            self.say("media to the client");
            return self.collect(None);
        }
        self.say(format!("to the client: {}", first_line(&bytes)));
        if bytes.starts_with(b"RTSP/") {
            let got = read_all(&bytes).0.remove(0);
            if got.status != 100 {
                let (key, sent) = self.sent.remove(&(number, got.cseq())).expect("a request");
                if let Some(key) = key {
                    let known = self.referee.beliefs.get(&key).and_then(|b| b.id.clone());
                    // The server has forgotten the session, and the rest of the pipeline has begun
                    // another (§18.33), which the client reports and nobody uses.
                    let other = got
                        .session()
                        .filter(|id| known.is_some_and(|known| known != *id));
                    self.uncertain.extend(other.map(str::to_owned));
                    self.referee.on_answer(key, &sent, &got);
                    let is_kept = got.session().filter(|_| sent.method == "TEARDOWN");
                    if !self.referee.beliefs.contains_key(&key) {
                        self.uncertain.extend(is_kept.map(str::to_owned));
                    }
                } else if let Some(id) = got.session() {
                    // Nobody has this session any more.
                    self.uncertain.insert(id.to_owned());
                }
            }
        } else {
            self.client_is_asked(number, &Sent::read(&bytes));
        }
        self.collect(None);
    }

    /// Another client than ours may refuse to go, and then stays where it is (§13.10).
    fn refuse_for_the_client(&mut self, number: u64, asked: &[u8]) {
        let cseq = Sent::read(asked).cseq();
        self.say(format!("the REDIRECT {cseq} is refused"));
        if cseq < FOREIGN {
            self.count("redirect refused");
            let refusal = format!("RTSP/2.0 403 Forbidden\r\nCSeq: {cseq}\r\n\r\n");
            let pipe = self.pipes.get_mut(&number).unwrap();
            pipe.up.push_back(refusal.into_bytes());
        }
    }

    fn client_is_asked(&mut self, number: u64, asked: &Sent) {
        let Some(Action::Write(reply)) = self.client.poll() else {
            panic!("no answer to {asked:?}")
        };
        let got = read_all(&reply).0.remove(0);
        assert_eq!(got.cseq(), asked.cseq());
        self.referee.on_asked(asked, got.status);
        self.count(match (&*asked.method, got.status) {
            ("PLAY_NOTIFY", 200) => "notified",
            ("REDIRECT", 200) => "redirected",
            ("TEARDOWN", 200) => "torn down by the server",
            _ => "refused by the client",
        });
        if asked.cseq() < FOREIGN {
            let pipe = self.pipes.get_mut(&number).unwrap();
            pipe.up.push_back(reply.to_vec());
        }
    }

    fn answer_a_question(&mut self, mood: Mood) {
        let Some(event) = self.questions.pop_front() else {
            return;
        };
        let request = Request {
            method: "",
            uri: Uri::Server,
            naming: Naming::Nothing,
            fault: Fault::None,
            udp: false,
            mood,
            user: 0,
            reads: FORMATS[0],
            media: FORMATS[0],
            is_live: false,
            range: None,
            was_ready: false,
        };
        let answer = host_answer(&self.bench, &mut self.media, &event, Some(&request));
        self.say(format!("the host is {mood:?}"));
        self.mood = mood;
        let now = self.bench.now;
        let ticket = ticket(&event).unwrap();
        self.bench
            .server
            .respond(ticket, answer.unwrap(), now)
            .unwrap();
        // The next requests are answered by the engine, or are the next question.
        let front = self.bench.server.poll(self.bench.now);
        if let Some(ServerAction::Write {
            connection, bytes, ..
        }) = front
        {
            self.server_writes(connection.get(), &bytes);
        }
        self.mood = Mood::Willing;
        self.collect(None);
    }

    /// The client's host asks for something, which its engine may refuse.
    fn client_acts(&mut self) {
        let now = self.bench.now;
        let keys: Vec<_> = self.referee.beliefs.keys().copied().collect();
        if keys.is_empty() || keys.len() < 3 && self.random.one_in(6) {
            let startup = [Startup::Pipelined, Startup::Sequential][self.random.below(2)];
            let key = self.client.open(startup).unwrap();
            self.referee.beliefs.insert(key, Belief::default());
            return;
        }
        let key = keys[self.random.below(keys.len())];
        let number = u8::try_from(self.random.below(TRACKS)).unwrap();
        let stream = uri(&track(number));
        let all = uri(MOVIE);
        let target = if self.random.one_in(4) { &stream } else { &all };
        let client = &mut self.client;
        let which = self.random.below(12);
        let made = match which {
            0..=3 => client.setup(key, &stream, host::interleaved(2 * number), now),
            4..=6 => client.play(key, target, PlayRequest::new(), now),
            7 => client.pause(key, target, now),
            8 => client.teardown(key, target, now),
            9 => client.options(Some(key), &all, now),
            10 => client.get_parameter(Some(key), &all, ParameterRequest::new(), now),
            _ => client.set_parameter(Some(key), &all, ParameterRequest::new(), now),
        };
        if made.is_ok() {
            self.say(format!("the client asks {which} in {key}"));
            self.collect(Some(key));
        }
    }

    /// A request that the engine of the client would never send, over its connection. The answers do not
    /// go to it.
    fn client_errs(&mut self) {
        let Some(number) = self.current else {
            return;
        };
        let known = self.referee.beliefs.values().filter_map(|b| b.id.clone());
        let known: Vec<_> = known.collect();
        let id = match known.len() {
            0 => "nobody".to_owned(),
            count => known[self.random.below(count)].clone(),
        };
        let own = track(0);
        let wrong = [
            format!("PLAY {MOVIE} RTSP/2.0\nSession: nobody"),
            format!("PAUSE {own}9 RTSP/2.0\nSession: {id}"),
            format!("RECORD {MOVIE} RTSP/2.0\nSession: {id}"),
            format!("PLAY {MOVIE} RTSP/2.0\nSession: {id}\nRequire: x.y"),
            format!("PLAY {MOVIE} RTSP/2.0\nSession: {id}\nRange: clock=20261224T110000Z-"),
            format!("SETUP {own} RTSP/2.0\nSession: {id}\nAccept-Ranges: npt"),
            format!("TEARDOWN {MOVIE} RTSP/2.0\nX: y"),
            format!(
                "SET_PARAMETER {MOVIE} RTSP/2.0\nSession: {id}\nContent-Type: text/parameters\n\
                 Content-Length: 12\n\nnothing: 1"
            ),
        ];
        let text = &wrong[self.random.below(wrong.len())];
        self.foreign += 1;
        let text = text.replacen('\n', &format!("\nCSeq: {}\n", self.foreign), 1);
        let mut bytes = text.replace('\n', "\r\n");
        bytes.push_str("\r\n");
        if !bytes.contains("Content-Length") {
            bytes.push_str("\r\n");
        }
        self.say(format!("a wrong request: {text}"));
        self.count("wrong request");
        let pipe = self.pipes.get_mut(&number).unwrap();
        pipe.up.push_back(bytes.into_bytes());
    }

    /// A request that the server would never send.
    fn server_errs(&mut self) {
        let Some(number) = self.current else {
            return;
        };
        let mut known = self.referee.beliefs.values().rev();
        let id = known.find_map(|belief| belief.id.clone());
        let id = id.unwrap_or_else(|| "nobody".to_owned());
        let wrong = [
            format!("PLAY_NOTIFY {MOVIE} RTSP/2.0\nNotify-Reason: end-of-stream"),
            format!("PLAY_NOTIFY {MOVIE} RTSP/2.0\nSession: {id}\nNotify-Reason: x-other"),
            format!("REDIRECT {MOVIE} RTSP/2.0\nSession: nobody\nTerminate-Reason: Server-Admin"),
            format!("SET_PARAMETER {MOVIE} RTSP/2.0\nSession: {id}"),
        ];
        let text = &wrong[self.random.below(wrong.len())];
        self.foreign += 1;
        let text = text.replacen('\n', &format!("\nCSeq: {}\n", self.foreign), 1);
        self.count("wrong request of the server");
        let pipe = self.pipes.get_mut(&number).unwrap();
        pipe.down.push_back(super::bench::wire(&text).into_bytes());
    }

    /// The server's host asks for something. Whether it can is known beforehand.
    fn server_acts(&mut self) {
        let now = self.bench.now;
        let live: Vec<_> = self.bench.server.sessions().collect();
        // Two in three are notices, or little would live long.
        let which = match self.random.below(3) {
            0 => 3 + self.random.below(7),
            _ => self.random.below(3),
        };
        let later = |world: &Self, seconds: u64| {
            let noon: jiff::Timestamp = NOON.parse().unwrap();
            let passed = Duration::from_secs(world.referee.model.clock + seconds);
            let time = UtcTime::new(noon.checked_add(passed).unwrap()).unwrap();
            at_once().with_time(time)
        };
        let seconds = 1 + self.random.below(20) as u64;
        let soon = later(self, seconds);
        if which >= 8 || live.is_empty() {
            if !self.random.one_in(3) {
                return;
            }
            let open: Vec<_> = self.referee.lines.keys().copied().collect();
            let number = open[self.random.below(open.len())];
            let (is_immediate, reason) = match self.random.one_in(2) {
                true => (true, at_once()),
                false => (false, soon),
            };
            let server = &mut self.bench.server;
            let (asked, made) = if which == 8 {
                let redirect = ConnectionRedirect::new(reason);
                let made = server.redirect_connection(conn(number), &redirect, now);
                (Asked::RedirectAll { is_immediate }, made)
            } else {
                let made = server.terminate_connection(conn(number), &at_once(), now);
                (Asked::TeardownAll, made)
            };
            self.say(format!("the host asks {asked:?} on {number}: {made:?}"));
            let line = &self.referee.lines[&number];
            assert_eq!(made.is_ok(), line.is_up && !line.is_leaving, "{made:?}");
            if made.is_ok() {
                self.asked(number, asked, None);
                if asked == Asked::TeardownAll {
                    self.referee.end_all_on(number);
                    self.referee.lines.get_mut(&number).unwrap().is_leaving = true;
                }
            }
            return self.collect(None);
        }
        let session = live[self.random.below(live.len())];
        let id = self.bench.server.session_id(session).unwrap().to_string();
        let at = self.referee.number(&id).unwrap();
        let model = &self.referee.model.sessions[&at];
        let tracks: Vec<_> = model
            .streams
            .iter()
            .map(|stream| u8::try_from(stream.track).unwrap())
            .collect();
        let connection = model
            .connection
            .filter(|number| !self.referee.lines[number].is_leaving);
        let plays = model.state == State::Play;
        let server = &mut self.bench.server;
        let (asked, made) = match which {
            0 => (Asked::Notice, server.notify(session, &ended(&tracks), now)),
            1 => (Asked::Notice, server.notify(session, &updated(), now)),
            2 => (Asked::Notice, server.notify(session, &slower(&tracks), now)),
            3 => {
                let made = server.redirect(session, &elsewhere(at_once()), now);
                (Asked::Redirect(Some(at)), made)
            }
            4 | 5 => {
                let made = server.redirect(session, &elsewhere(soon), now);
                (Asked::Redirect(None), made)
            }
            6 => (Asked::Teardown, server.terminate(session, &at_once(), now)),
            _ => {
                server.forget(session, now).unwrap();
                self.say(format!("the host forgets {id}"));
                self.uncertain.insert(id);
                self.referee.model.end(at);
                return self.collect(None);
            }
        };
        self.say(format!("the host asks {asked:?} of {id}: {made:?}"));
        let is_possible = connection.is_some() && (asked != Asked::Notice || plays);
        match &made {
            Err(ServerError::NoConnection(_)) => assert_eq!(connection, None),
            Err(ServerError::SessionNotPlaying(_)) => assert!(!plays),
            // §10.2: ten for a session.
            Err(ServerError::Limit(_)) => {
                let line = &self.referee.lines[&connection.unwrap()];
                let own = line.asked.values().filter(|open| open.session == Some(at));
                assert_eq!(own.count(), 10);
            }
            Err(other) => panic!("{other:?}"),
            Ok(_) => assert!(is_possible),
        }
        self.count(match made {
            Ok(_) => "asked",
            Err(_) => "refused to ask",
        });
        if made.is_ok() {
            self.asked(connection.unwrap(), asked, Some(at));
            if asked == Asked::Teardown {
                self.referee.model.end(at);
            }
            let clock = self.referee.model.clock;
            if let Some(session) = self.referee.model.sessions.get_mut(&at)
                && which == 0
            {
                session.credit_media(clock);
            }
        }
        self.collect(None);
    }

    fn asked(&mut self, number: u64, asked: Asked, session: Option<usize>) {
        let clock = self.referee.model.clock;
        let line = self.referee.lines.get_mut(&number).unwrap();
        // The numbers of a connection count from 0 (§18.20).
        let cseq = line.next_cseq();
        let open = Open {
            what: asked,
            session,
            since: clock,
            sent: clock,
        };
        // The design: the oldest TEARDOWN makes room for one more than ten.
        let teardowns = line.asked.iter();
        let teardowns = teardowns.filter(|(_, open)| open.what == Asked::Teardown);
        let teardowns: Vec<_> = teardowns.map(|(cseq, _)| *cseq).collect();
        if matches!(asked, Asked::Teardown | Asked::TeardownAll) && teardowns.len() >= 10 {
            line.asked.remove(&teardowns[0]);
        }
        line.asked.insert(cseq, open);
    }

    /// The host sends a packet of every stream that plays, which the client only counts.
    fn send_media(&mut self) {
        for session in self.bench.server.sessions().collect::<Vec<_>>() {
            let id = self.bench.server.session_id(session).unwrap().to_string();
            let at = self.referee.number(&id).unwrap();
            for (stream, _) in self.bench.server.streams(session) {
                let sent = self.bench.server.send_rtp(stream, b"media").is_ok();
                let session = self.referee.model.sessions.get_mut(&at).unwrap();
                let is_there = session.streams.iter().any(Stream::is_carried);
                assert!(!sent || session.state == State::Play && is_there);
                session.has_media |= sent;
            }
        }
        self.count("media");
        self.collect(None);
    }

    /// Time passes, in whole seconds, and each side is woken when it wants to be and not before.
    fn pass(&mut self, seconds: u64) {
        let until = self
            .bench
            .now
            .checked_add(Duration::from_secs(seconds))
            .unwrap();
        loop {
            let of_server = self.bench.server.next_deadline();
            let dues = of_server.into_iter().chain(self.client.next_deadline());
            let next = dues.min().filter(|due| *due <= until).unwrap_or(until);
            let step = next.saturating_duration_since(self.bench.now);
            assert_eq!(step.subsec_nanos(), 0, "nothing here has a fraction");
            self.bench.now = self.bench.now.max(next);
            let expired = self.referee.tick(step.as_secs());
            *self.counts.entry("expired").or_default() += expired.len();
            self.uncertain.extend(expired);
            let over = self.referee.leave_redirected();
            if self.current.is_none() {
                self.uncertain.extend(over);
            }
            let now = self.bench.now;
            self.bench.server.on_deadline(now);
            assert!(
                self.bench
                    .server
                    .next_deadline()
                    .is_none_or(|due| due > now)
            );
            self.client.on_deadline(now).unwrap();
            assert!(self.client.next_deadline().is_none_or(|due| due > now));
            self.collect(None);
            self.check();
            if next == until {
                break;
            }
        }
        self.say(format!("{} s", self.referee.model.clock));
    }

    /// Each side is where the RFC has it.
    fn check(&mut self) {
        let server = &self.bench.server;
        let mut real = BTreeMap::new();
        for session in server.sessions() {
            let id = server.session_id(session).unwrap().to_string();
            let streams = server.streams(session).into_iter();
            let streams: Vec<_> = streams.map(|(_, uri)| uri.to_string()).collect();
            let plays = server.state(session).unwrap() == SessionState::Play;
            let connection = server.connection(session).map(|id| id.get());
            real.insert(id, (plays, streams, connection));
        }
        let mut wanted = BTreeMap::new();
        for (number, session) in &self.referee.model.sessions {
            let streams = session.streams.iter();
            let streams = streams.map(|stream| track(u8::try_from(stream.track).unwrap()));
            let entry = (
                session.state == State::Play,
                streams.collect::<Vec<_>>(),
                session.connection,
            );
            wanted.insert(self.referee.ids[*number].clone(), entry);
        }
        assert_eq!(real, wanted, "the server");
        self.nobody_is_forgotten();
        for (number, line) in &self.referee.lines {
            let is_up = server.connections().any(|id| id == conn(*number));
            assert_eq!(is_up, line.is_up, "connection {number}");
        }

        let mut real = BTreeMap::new();
        for key in self.client.sessions() {
            let id = self.client.session_id(key).map(ToString::to_string);
            let streams = self.client.streams(key).into_iter();
            let streams: Vec<_> = streams.map(|uri| uri.to_string()).collect();
            real.insert(key, (id, self.client.state(key).unwrap(), streams));
        }
        let mut wanted = BTreeMap::new();
        for (key, belief) in &self.referee.beliefs {
            let state = match (belief.streams.is_empty(), belief.plays) {
                (true, _) => SessionState::Init,
                (_, true) => SessionState::Play,
                (_, false) => SessionState::Ready,
            };
            wanted.insert(*key, (belief.id.clone(), state, belief.streams.clone()));
        }
        assert_eq!(real, wanted, "the client");
    }

    /// Everything arrives and is answered. Then both sides have the same sessions, but for those of which
    /// one of them cannot know.
    fn settle(&mut self) {
        loop {
            let numbers: Vec<_> = self.pipes.keys().copied().collect();
            let before = self.log.len();
            for number in numbers {
                if self.pipes.contains_key(&number) {
                    self.deliver_up(number);
                    self.check();
                }
            }
            self.deliver_down();
            self.check();
            self.answer_a_question(Mood::Willing);
            self.check();
            if self.log.len() == before {
                break;
            }
        }
        let told = |id: &String| !self.uncertain.contains(id);
        let of_client: BTreeMap<_, _> = self
            .referee
            .beliefs
            .values()
            .filter_map(|b| Some((b.id.clone()?, (b.plays, b.streams.clone()))))
            .filter(|(id, _)| told(id))
            .collect();
        let of_server: BTreeMap<_, _> = self
            .referee
            .model
            .sessions
            .iter()
            .map(|(number, session)| {
                let streams = session.streams.iter();
                let streams = streams.map(|stream| track(u8::try_from(stream.track).unwrap()));
                let plays = session.state == State::Play;
                let id = self.referee.ids[*number].clone();
                (id, (plays, streams.collect::<Vec<_>>()))
            })
            .filter(|(id, _)| told(id))
            .collect();
        assert_eq!(of_client, of_server, "both sides");
        let agreed = of_client.len();
        *self.counts.entry("agreed").or_default() += agreed;
    }

    fn step(&mut self) {
        match self.random.below(100) {
            0..=24 => self.client_acts(),
            25..=33 => self.server_acts(),
            34 => self.client_errs(),
            35 => self.server_errs(),
            36..=60 => {
                let numbers: Vec<_> = self.pipes.keys().copied().collect();
                if !numbers.is_empty() {
                    let number = numbers[self.random.below(numbers.len())];
                    self.deliver_up(number);
                }
            }
            61..=80 => self.deliver_down(),
            81..=90 => {
                let mood = match self.random.below(12) {
                    0 => Mood::Refuses,
                    1 => Mood::Redirects,
                    _ => Mood::Willing,
                };
                self.answer_a_question(mood);
            }
            91..=93 => {
                let seconds = [0, 0, 1, 1, 3, 4, 9, 61][self.random.below(8)];
                self.pass(seconds);
            }
            94 if self.random.one_in(4) => self.cut(),
            94 => self.send_media(),
            95..=96 => self.connect(),
            97 => self.settle(),
            _ => {}
        }
        self.check();
    }

    /// Nobody is there any more: everything the server has goes by itself.
    fn finish(&mut self) {
        self.cut();
        while !self.pipes.is_empty() {
            for number in self.pipes.keys().copied().collect::<Vec<_>>() {
                self.pipes.get_mut(&number).unwrap().up.clear();
                self.bench.stopped.remove(&conn(number));
                self.deliver_up(number);
            }
        }
        self.check();
        self.pass(60);
        assert_eq!(self.bench.server.sessions().count(), 0);
        assert_eq!(self.bench.server.next_deadline(), None);
        assert_eq!(self.bench.server.connections().count(), 0);
    }
}

impl Line {
    fn next_cseq(&mut self) -> u32 {
        let next = self.sent;
        self.sent += 1;
        next
    }
}

fn first_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let cseq = text.lines().find(|line| line.starts_with("CSeq"));
    format!("{} {}", text.lines().next().unwrap(), cseq.unwrap())
}

fn id_in(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix("Session: "))?;
    Some(line.split(';').next().unwrap().to_owned())
}

#[test]
fn both_engines_are_where_the_rfc_has_them_after_every_step() {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    let seeds = std::env::var("RTSP_PAIR_SEED").ok();
    let seeds = seeds.map(|seed| seed.parse().unwrap());
    let range = seeds.map_or(1..=runs(600), |seed| seed..=seed);
    for seed in range {
        let mut world = World::new(seed);
        world.say(format!("seed {seed}"));
        for _ in 0..STEPS {
            world.step();
        }
        world.finish();
        for (what, count) in &world.counts {
            *counts.entry(what).or_default() += count;
        }
    }
    println!("{counts:#?}");
    let least = [
        ("agreed", 500),
        ("asked", 700),
        ("refused to ask", 1_000),
        ("notified", 200),
        ("redirected", 300),
        ("redirect refused", 100),
        ("torn down by the server", 300),
        ("refused by the client", 300),
        ("expired", 300),
        ("late answer", 3),
        ("wrong request", 500),
        ("200", 3_000),
        ("302", 50),
        ("454", 500),
        ("464", 20),
        ("503", 5),
        ("cut", 300),
        ("client closes", 100),
        ("server closes", 100),
    ];
    for (what, least) in least {
        let count = counts.get(what).copied().unwrap_or_default();
        assert!(seeds.is_some() || count >= least, "{what}: {count}");
    }
}
