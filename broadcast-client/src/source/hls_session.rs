//! HLS session core: the main playlist adapter plus an optional second adapter for a separate
//! audio rendition, sharing one connection-id allocator, one [`AuthState`] and one event stream.

use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use http::{HeaderMap, StatusCode};

use broadcast_hls::MediaType;
use hls_runtime::client::{MasterSelection, RenditionInfo};
use transmux::TrackSpec;
use url::Url;

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action, Config, Event, Status};
use crate::playout::Source;
use crate::source::fetch::conn::ConnAlloc;
use crate::source::hls::{HlsSource, Role};
use broadcast_auth::AuthState;
use broadcast_net::mono_utc::MonoUtc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioMode {
    Auto,
    Manual(Option<usize>),
}

#[derive(Debug, Clone, Copy)]
struct DiscontinuitySeen {
    at_us: u64,
    from_main: bool,
    from_audio: bool,
}

struct Audio {
    source: HlsSource,
    url: String,
    ended: bool,
}

pub(crate) struct HlsSession {
    config: Config,
    /// The session's jitter seed: every source it builds (the main playlist and each audio
    /// rendition) derives a fresh one from it, so an audio rendition never shares the main
    /// playlist's retry sequence.
    seed: u64,
    alloc: ConnAlloc,
    main: HlsSource,
    audio: Option<Audio>,
    master: Option<MasterSelection>,
    mode: AudioMode,
    active: Option<(usize, RenditionInfo)>,
    main_tracks: Vec<TrackSpec>,
    audio_tracks: Vec<TrackSpec>,
    main_ended: bool,
    ended_sent: bool,
    establishing_sent: bool,
    live_sent: bool,
    session_fatal: bool,
    discontinuity_seen: Option<DiscontinuitySeen>,
    actions: VecDeque<Action>,
    events: VecDeque<Event>,
}

impl HlsSession {
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] when the configured retry schedule is not one a
    /// [`crate::source::fetch::retry::RetrySchedule`] can run with; reported, never repaired.
    pub(crate) fn new(url: &Url, config: &Config, seed: u64) -> Result<Self, Error> {
        let alloc = ConnAlloc::new();
        let main = HlsSource::new(url, config, alloc.clone(), Role::Main, seed)?;
        let mode = if config.auto_select_audio {
            AudioMode::Auto
        } else {
            AudioMode::Manual(None)
        };
        Ok(Self {
            config: config.clone(),
            seed,
            alloc,
            main,
            audio: None,
            master: None,
            mode,
            active: None,
            main_tracks: Vec::new(),
            audio_tracks: Vec::new(),
            main_ended: false,
            ended_sent: false,
            establishing_sent: false,
            live_sent: false,
            session_fatal: false,
            discontinuity_seen: None,
            actions: VecDeque::new(),
            events: VecDeque::new(),
        })
    }

    pub(crate) fn playout_source(&self) -> Source {
        if self.main.endlist_seen() {
            Source::Vod
        } else {
            Source::Live {
                target_duration_secs: self.main.target_duration_secs(),
            }
        }
    }

    pub(crate) fn take_actions(&mut self) -> VecDeque<Action> {
        core::mem::take(&mut self.actions)
    }

    pub(crate) fn take_events(&mut self) -> VecDeque<Event> {
        core::mem::take(&mut self.events)
    }

    pub(crate) fn conns(&self) -> Vec<ConnId> {
        let mut conns = self.main.conns();
        if let Some(a) = &self.audio {
            conns.extend(a.source.conns());
        }
        conns
    }

    pub(crate) fn poll(&mut self, now: u64, auth: &mut AuthState) {
        self.main.poll(now, auth);
        if let Some(a) = self.audio.as_mut() {
            a.source.poll(now, auth);
        }
        self.collect(now, auth);
    }

    pub(crate) fn on_response(
        &mut self,
        conn: ConnId,
        status: StatusCode,
        headers: &HeaderMap,
        now: u64,
        wall: Option<&MonoUtc>,
        auth: &mut AuthState,
    ) {
        match self.audio.as_mut().filter(|a| a.source.owns(conn)) {
            Some(a) => a.source.on_response(conn, status, headers, now, wall, auth),
            None => self
                .main
                .on_response(conn, status, headers, now, wall, auth),
        }
        self.collect(now, auth);
    }

    pub(crate) fn on_data(&mut self, conn: ConnId, bytes: &[u8], now: u64, auth: &mut AuthState) {
        match self.audio.as_mut().filter(|a| a.source.owns(conn)) {
            Some(a) => a.source.on_data(conn, bytes, now, auth),
            None => self.main.on_data(conn, bytes, now, auth),
        }
        self.collect(now, auth);
    }

    pub(crate) fn on_closed(
        &mut self,
        conn: ConnId,
        error: Option<&TransportError>,
        now: u64,
        auth: &mut AuthState,
    ) {
        match self.audio.as_mut().filter(|a| a.source.owns(conn)) {
            Some(a) => a.source.on_closed(conn, error, now, auth),
            None => self.main.on_closed(conn, error, now, auth),
        }
        self.collect(now, auth);
    }

    pub(crate) fn resume(&mut self, now: u64, auth: &mut AuthState) {
        self.main.resume(now, auth);
        if let Some(a) = self.audio.as_mut() {
            a.source.resume(now, auth);
        }
        self.collect(now, auth);
    }

    pub(crate) fn is_ended(&self) -> bool {
        self.ended_sent
    }

    pub(crate) fn reconnect(&mut self, now: u64, auth: &mut AuthState) {
        if self.ended_sent {
            return;
        }
        self.main.reconnect(now, auth);
        if let Some(a) = self.audio.as_mut() {
            a.source.reconnect(now, auth);
        }
        self.collect(now, auth);
    }

    /// Hold or release new segment fetches for the read-ahead gate, in every playlist adapter this
    /// session pulls from.
    pub(crate) fn set_read_paused(&mut self, paused: bool) {
        self.main.set_read_paused(paused);
        if let Some(a) = self.audio.as_mut() {
            a.source.set_read_paused(paused);
        }
    }

    pub(crate) fn delivers_payload(&self, conn: ConnId) -> bool {
        self.main.delivers_payload(conn)
            || self
                .audio
                .as_ref()
                .is_some_and(|a| a.source.delivers_payload(conn))
    }

    pub(crate) fn control_body_open(&self) -> bool {
        self.main.control_body_open()
            || self
                .audio
                .as_ref()
                .is_some_and(|a| a.source.control_body_open())
    }

    pub(crate) fn media_bytes_in_flight(&self) -> u64 {
        let audio = self
            .audio
            .as_ref()
            .map_or(0, |a| a.source.media_bytes_in_flight());
        self.main.media_bytes_in_flight().saturating_add(audio)
    }

    pub(crate) fn select_variant(
        &mut self,
        index: usize,
        now: u64,
        auth: &mut AuthState,
    ) -> Result<(), Error> {
        if self.ended_sent {
            let known = self
                .master
                .as_ref()
                .is_some_and(|m| index < m.variants.len());
            return if known {
                Ok(())
            } else {
                Err(Error::NoSuchVariant(index))
            };
        }
        self.main.select_variant(index, now, auth)?;
        if let Some(m) = self.master.as_mut() {
            m.chosen = index;
        }
        self.reevaluate_after_variant_change(now, auth);
        self.collect(now, auth);
        Ok(())
    }

    pub(crate) fn select_audio(
        &mut self,
        choice: Option<usize>,
        now: u64,
        auth: &mut AuthState,
    ) -> Result<(), Error> {
        let candidates = self.candidates();
        if self.master.is_none() || choice.is_some_and(|i| i >= candidates.len()) {
            return Err(Error::NoSuchRendition);
        }
        if self.ended_sent {
            return Ok(());
        }
        self.mode = AudioMode::Manual(choice);
        self.apply_audio(choice, now, auth);
        self.collect(now, auth);
        Ok(())
    }

    fn candidates(&self) -> Vec<RenditionInfo> {
        let Some(master) = &self.master else {
            return Vec::new();
        };
        let Some(group) = master
            .variants
            .get(master.chosen)
            .and_then(|v| v.audio_group.as_deref())
        else {
            return Vec::new();
        };
        master
            .renditions
            .iter()
            .filter(|r| r.media_type == MediaType::Audio && r.group_id == group)
            .cloned()
            .collect()
    }

    fn auto_pick(&self, candidates: &[RenditionInfo]) -> Option<usize> {
        if let Some(pref) = self.config.preferred_audio_language.as_deref()
            && let Some(i) = candidates.iter().position(|r| {
                (r.autoselect || r.default)
                    && r.language
                        .as_deref()
                        .is_some_and(|l| broadcast_common::lang::language_matches(pref, l))
            })
        {
            return Some(i);
        }
        candidates
            .iter()
            .position(|r| r.default)
            .or_else(|| candidates.iter().position(|r| r.url.is_some()))
    }

    fn reevaluate_after_variant_change(&mut self, now: u64, auth: &mut AuthState) {
        let candidates = self.candidates();
        let target = match self.mode {
            AudioMode::Manual(None) => None,
            AudioMode::Manual(Some(_)) => self
                .active
                .as_ref()
                .and_then(|(_, old)| {
                    candidates
                        .iter()
                        .position(|r| r.name == old.name && r.language == old.language)
                })
                .or_else(|| {
                    self.config
                        .auto_select_audio
                        .then(|| self.auto_pick(&candidates))
                        .flatten()
                }),
            AudioMode::Auto => self.auto_pick(&candidates),
        };
        self.apply_audio(target, now, auth);
    }

    fn apply_audio(&mut self, target: Option<usize>, now: u64, auth: &mut AuthState) {
        if self.session_fatal {
            return;
        }
        let candidates = self.candidates();
        let rendition = target.and_then(|i| candidates.get(i).cloned().map(|r| (i, r)));
        let main_url = self
            .master
            .as_ref()
            .and_then(|m| m.variants.get(m.chosen))
            .and_then(|v| v.uri.as_ref());
        let want_url = rendition
            .as_ref()
            .and_then(|(_, r)| r.url.clone())
            .filter(|u| Some(u.as_str()) != main_url.map(Url::as_str));
        if self.audio.as_ref().map(|a| &a.url) != want_url.as_ref() {
            self.stop_audio();
            if let Some(url) = want_url.as_deref().and_then(|u| Url::parse(u).ok()) {
                // The main playlist was built from this same schedule, so a
                // rendition cannot fail here.
                let Ok(source) = HlsSource::new(
                    &url,
                    &self.config,
                    self.alloc.clone(),
                    Role::Audio,
                    broadcast_net::backoff::mix_seed(self.seed),
                ) else {
                    return;
                };
                self.audio = Some(Audio {
                    source,
                    url: url.to_string(),
                    ended: false,
                });
            }
        }
        if rendition != self.active {
            self.active = rendition.clone();
            self.events.push_back(Event::AudioRendition {
                index: rendition.as_ref().map(|(i, _)| *i),
                name: rendition.as_ref().map(|(_, r)| r.name.clone()),
                language: rendition.as_ref().and_then(|(_, r)| r.language.clone()),
            });
        }
        if let Some(a) = self.audio.as_mut() {
            a.source.poll(now, auth);
        }
        self.maybe_end();
    }

    fn stop_audio(&mut self) {
        if let Some(mut a) = self.audio.take() {
            a.source.halt();
            self.actions.extend(a.source.take_actions());
        }
        if !self.audio_tracks.is_empty() {
            self.audio_tracks.clear();
            self.events
                .push_back(Event::Tracks(self.main_tracks.clone()));
        }
    }

    fn maybe_end(&mut self) {
        let audio_done = self.audio.as_ref().is_none_or(|a| a.ended);
        if self.main_ended && audio_done && !self.ended_sent {
            self.ended_sent = true;
            self.events.push_back(Event::Status(Status::Ended));
        }
    }

    fn merged_tracks(&self) -> Vec<TrackSpec> {
        let mut all = self.main_tracks.clone();
        all.extend(self.audio_tracks.iter().cloned());
        all
    }

    fn collect(&mut self, now: u64, auth: &mut AuthState) {
        loop {
            let mut progressed = false;
            self.actions.extend(self.main.take_actions());
            let main_events = self.main.take_events();
            progressed |= !main_events.is_empty();
            for e in main_events {
                if self.session_fatal {
                    break;
                }
                let fatal = is_fatal_error(&e);
                if matches!(e, Event::Discontinuity) && !self.first_report_of(now, Role::Main) {
                    continue;
                }
                self.handle_main(e, now, auth);
                if fatal {
                    self.propagate_fatal();
                }
            }
            if let Some(a) = self.audio.as_mut() {
                self.actions.extend(a.source.take_actions());
                let audio_events = a.source.take_events();
                progressed |= !audio_events.is_empty();
                for e in audio_events {
                    if self.session_fatal {
                        break;
                    }
                    let fatal = is_fatal_error(&e);
                    if matches!(e, Event::Discontinuity) && !self.first_report_of(now, Role::Audio)
                    {
                        continue;
                    }
                    self.handle_audio(e);
                    if fatal {
                        self.propagate_fatal();
                    }
                }
            }
            self.propagate_fatal();
            if !progressed {
                break;
            }
        }
        self.actions.extend(self.main.take_actions());
        if let Some(a) = self.audio.as_mut() {
            self.actions.extend(a.source.take_actions());
        }
    }

    /// Both adapters report the one logical discontinuity of a stream (a stitched ad break, an
    /// origin restart) at the same instant. The first report goes through; the other
    /// adapter's report at that instant is dropped, so the playout gate resets and the host
    /// re-syncs once. A second report from the same adapter at that instant is a distinct
    /// discontinuity and goes through.
    fn first_report_of(&mut self, now: u64, source: Role) -> bool {
        let mut seen = match self.discontinuity_seen {
            Some(seen) if seen.at_us == now => seen,
            _ => DiscontinuitySeen {
                at_us: now,
                from_main: false,
                from_audio: false,
            },
        };
        let (own, other) = match source {
            Role::Main => (&mut seen.from_main, seen.from_audio),
            Role::Audio => (&mut seen.from_audio, seen.from_main),
        };
        let forward = *own || !other;
        *own = true;
        self.discontinuity_seen = Some(seen);
        forward
    }

    fn propagate_fatal(&mut self) {
        if self.session_fatal {
            return;
        }
        let audio_fatal = self.audio.as_ref().is_some_and(|a| a.source.is_fatal());
        if self.main.is_fatal() || audio_fatal {
            self.session_fatal = true;
            self.main.halt();
            if let Some(a) = self.audio.as_mut() {
                a.source.halt();
            }
        }
    }

    fn handle_main(&mut self, event: Event, now: u64, auth: &mut AuthState) {
        match event {
            Event::Variants(selection) => {
                self.master = Some(selection.clone());
                self.events.push_back(Event::Variants(selection));
                self.reevaluate_after_variant_change(now, auth);
            }
            Event::Tracks(specs) => {
                self.main_tracks = specs;
                self.events.push_back(Event::Tracks(self.merged_tracks()));
            }
            Event::Status(Status::Ended) => {
                self.main_ended = true;
                self.maybe_end();
            }
            other => self.forward_common(other),
        }
    }

    fn handle_audio(&mut self, event: Event) {
        match event {
            Event::Variants(_) => {}
            Event::Tracks(specs) => {
                self.audio_tracks = specs;
                self.events.push_back(Event::Tracks(self.merged_tracks()));
            }
            Event::Status(Status::Ended) => {
                if let Some(a) = self.audio.as_mut() {
                    a.ended = true;
                }
                self.maybe_end();
            }
            other => self.forward_common(other),
        }
    }

    fn forward_common(&mut self, event: Event) {
        match event {
            Event::Status(Status::Establishing) => {
                if !self.establishing_sent {
                    self.establishing_sent = true;
                    self.events.push_back(event);
                }
            }
            Event::Status(Status::Live) => {
                if !self.live_sent {
                    self.live_sent = true;
                    self.events.push_back(event);
                }
            }
            other => self.events.push_back(other),
        }
    }
}

fn is_fatal_error(event: &Event) -> bool {
    matches!(event, Event::Error { fatal: true, .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &[u8] = b"#EXTM3U\n\
        #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"a.m3u8\"\n\
        #EXT-X-STREAM-INF:BANDWIDTH=1000,AUDIO=\"a\"\nv.m3u8\n";
    const MEDIA: &[u8] = b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\ns0.ts\n#EXTINF:4,\n\
        s1.ts\n#EXT-X-ENDLIST\n";

    /// The segment requests of both playlists, each answered and still arriving.
    fn segments_in_flight() -> (HlsSession, AuthState, Vec<(String, ConnId)>) {
        let url = Url::parse("http://o.test/master.m3u8").expect("URL");
        let mut config = crate::test_support::config();
        config.auto_select_audio = true;
        let mut auth = AuthState::new(url.clone(), Vec::new(), config.auth_limits);
        let mut session = HlsSession::new(&url, &config, 0).expect("session");
        session.poll(0, &mut auth);
        let mut segments = Vec::new();
        loop {
            let actions = session.take_actions();
            if actions.is_empty() {
                return (session, auth, segments);
            }
            for action in actions {
                let Action::HttpRequest { conn, url, .. } = action else {
                    continue;
                };
                session.on_response(conn, StatusCode::OK, &HeaderMap::new(), 0, None, &mut auth);
                match url.path() {
                    "/master.m3u8" => session.on_data(conn, MASTER, 0, &mut auth),
                    path if path.ends_with(".m3u8") => session.on_data(conn, MEDIA, 0, &mut auth),
                    path => {
                        segments.push((path.to_string(), conn));
                        continue;
                    }
                }
                session.on_closed(conn, None, 0, &mut auth);
                session.poll(0, &mut auth);
            }
        }
    }

    #[test]
    fn the_media_of_both_playlists_counts_as_in_flight_and_nothing_else_does() {
        let (mut session, mut auth, requested) = segments_in_flight();
        assert_eq!(requested.len(), 4, "two segments of each playlist");
        assert_eq!(session.media_bytes_in_flight(), 0, "playlists count");
        for (_, conn) in &requested {
            session.on_data(*conn, &[0; 100], 0, &mut auth);
        }
        assert_eq!(session.media_bytes_in_flight(), 400);
        let later = requested
            .iter()
            .filter(|(path, _)| path == "/s1.ts")
            .map(|(_, conn)| *conn);
        for conn in later {
            session.on_closed(conn, None, 0, &mut auth);
        }
        assert_eq!(
            session.media_bytes_in_flight(),
            400,
            "a finished segment waits for the one before it"
        );
    }
}
